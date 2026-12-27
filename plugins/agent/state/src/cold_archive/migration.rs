/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */
use super::*;
use std::io::Read;

pub(super) fn legacy(
    c: &Connection,
    ns: i64,
    restore: bool,
) -> Result<(SessionArchiveMeta, Vec<i64>), StoreError> {
    let mut blob = c.blob_open("main", "agent_session_archives", "payload", ns, true)?;
    let mut header = [0; 17];
    blob.read_exact(&mut header)?;
    let len = u64::from_le_bytes(header[9..].try_into().unwrap());
    if &header[..8] != b"MKSA\x01\0\0\0" || len > 512 << 20 {
        return Err(invalid("invalid MKSA v1 header"));
    }
    let input: Box<dyn Read + '_> = match i64::from(header[8]) {
        content::ENCODING_RAW => Box::new(blob),
        content::ENCODING_ZSTD => {
            let mut decoder = zstd::stream::read::Decoder::new(blob)?;
            decoder.window_log_max(25)?;
            Box::new(decoder)
        }
        _ => return Err(invalid("unknown MKSA v1 codec")),
    };
    let mut r = input.take(len + 1);
    fn number(r: &mut impl Read) -> Result<u32, StoreError> {
        let mut buf = [0; 4];
        r.read_exact(&mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }
    let n = number(&mut r)?;
    let mut data = r.by_ref().take(n.into());
    let meta: SessionArchiveMeta = serde_json::from_reader(&mut data)?;
    if data.limit() != 0 {
        return Err(invalid("short legacy metadata"));
    }
    let count = number(&mut r)?;
    if count > 2_000_000 {
        return Err(invalid("legacy blob count exceeds limit"));
    }
    let mut ids = Vec::new();
    for _ in 0..count {
        let mut size = [0; 2];
        r.read_exact(&mut size)?;
        if u16::from_le_bytes(size) != 71 {
            return Err(invalid("invalid legacy content digest"));
        }
        let mut hash = [0; 71];
        r.read_exact(&mut hash)?;
        let sha = std::str::from_utf8(&hash).map_err(|_| invalid("invalid legacy digest"))?;
        let len = u64::from(number(&mut r)?);
        if len >= r.limit() {
            return Err(invalid("truncated MKSA v1 content"));
        }
        let mut source = r.by_ref().take(len);
        if restore {
            let mut stream = content::prepare_stream(sha, len, &mut source)?;
            ids.push(content::put_prepared_stream(c, &mut stream)?);
        } else {
            std::io::copy(&mut source, &mut std::io::sink())?;
        }
        if source.limit() != 0 {
            return Err(invalid("truncated legacy archive"));
        }
    }
    if r.read(&mut [0])? != 0 || r.limit() != 1 {
        return Err(invalid("legacy archive length mismatch"));
    }
    Ok((meta, ids))
}

pub(crate) fn migrate_v131(c: &Connection) -> Result<(), StoreError> {
    let mut last = i64::MIN;
    let mut archives = c.prepare_cached(
        "SELECT namespace_id,format_version,owner,session,tail_sequence,tail_prefix_digest,fact_count
         FROM agent_session_archives WHERE namespace_id>?1 ORDER BY namespace_id LIMIT 1")?;
    let mut queue =
        c.prepare_cached("INSERT OR IGNORE INTO pending_content_releases(content_id) VALUES(?)")?;
    let mut release =
        c.prepare_cached("DELETE FROM pending_content_releases WHERE content_id=?")?;
    loop {
        let row = archives
            .query_row([last], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    decode_prefix_digest(r.get_ref(5)?)?,
                    r.get::<_, usize>(6)?,
                ))
            })
            .optional()?;
        let Some((ns, version, owner, session, tail, digest, count)) = row else {
            break;
        };
        if version != 1 {
            return Err(invalid("unexpected legacy archive version"));
        }
        let (m, ids) = legacy(c, ns, true)?;
        if m.owner != owner
            || m.session != session
            || m.history.len() != count
            || !m
                .history
                .last()
                .is_some_and(|h| h.sequence == tail && h.prefix_digest == digest)
            || crate::namespace::find_id(c, &owner, &session)?.map(|id| id.as_i64()) != Some(ns)
        {
            return Err(invalid("legacy archive scope or tail mismatch"));
        }
        c.execute_batch("SAVEPOINT archive_projection")?;
        restore_rows(c, ns, &m, &ids)?;
        let encoded = format::encode(c, &m, &ids, 1)?;
        c.execute_batch("ROLLBACK TO archive_projection; RELEASE archive_projection")?;
        c.execute(
            "UPDATE agent_session_archives SET format_version=2,compressed_bytes=?2,
             uncompressed_bytes=?3,payload=zeroblob(?2) WHERE namespace_id=?1",
            params![ns, encoded.compressed_bytes, encoded.uncompressed_bytes],
        )?;
        encoded.publish(c, ns)?;
        for cid in ids {
            queue.execute([cid])?;
            release.execute([cid])?;
        }
        last = ns;
    }
    Ok(())
}
