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

fn cleanup_retired_archive(c: &Connection, ns: i64) -> Result<(), StoreError> {
    c.prepare_cached("DELETE FROM agent_session_archives WHERE namespace_id=?1")?
        .execute([ns])?;
    c.prepare_cached("DELETE FROM agent_archive_generations WHERE namespace_id=?1")?
        .execute([ns])?;
    Ok(())
}

pub(crate) fn migrate_v131(c: &Connection) -> Result<(), StoreError> {
    let mut last = i64::MIN;
    let mut archives = c.prepare_cached(
        "SELECT namespace_id,format_version,owner,session,tail_sequence,tail_prefix_digest,fact_count,recall_slimmed
         FROM agent_session_archives WHERE namespace_id>?1 ORDER BY namespace_id LIMIT 1")?;
    let mut retired_stmt = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM session_retirements WHERE session_id=?1 AND remove_session=1)",
    )?;
    let mut run_spec_stmt = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM agent_run_specs WHERE owner=?1 AND session=?2 AND run=?3)",
    )?;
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
                    r.get::<_, bool>(7)?,
                ))
            })
            .optional()?;
        let Some((ns, version, owner, session, tail, digest, count, recall_slimmed)) = row else {
            break;
        };
        if version != 1 {
            return Err(invalid("unexpected legacy archive version"));
        }
        // Only clean up an archive remnant when durable deletion proof exists
        // (session_retirements.remove_session = 1); never silently discard history
        // for a non-retired session with missing RunSpecs.
        let retired_for_removal: bool = retired_stmt.query_row([&session], |r| r.get(0))?;
        if retired_for_removal {
            cleanup_retired_archive(c, ns)?;
            last = ns;
            continue;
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
        for run in &m.runs {
            let exists: bool =
                run_spec_stmt.query_row(params![&owner, &session, run], |r| r.get(0))?;
            if !exists {
                return Err(invalid(
                    "legacy archive references missing agent_run_specs without retirement",
                ));
            }
        }
        struct RepairedRunHeader {
            view: crate::fold::RunView,
            admission_sequence: u64,
            utterance_count: usize,
        }
        c.execute_batch("SAVEPOINT archive_projection")?;
        let encode_result =
            (|| -> Result<(format::EncodeOutcome, Vec<RepairedRunHeader>), StoreError> {
                restore_rows(c, ns, &m, &ids)?;
                let mut repaired_headers = Vec::new();
                for run in &m.runs {
                    let run_id: maka_agent_facts::durable::RunId =
                        serde_json::from_value(serde_json::Value::String(run.clone()))?;
                    let (view, replayed_utterances) =
                        format::load_or_replay_run_view_status(c, run_id)?;
                    if let Some(utterance_count) = replayed_utterances {
                        let admission_sequence = m
                            .facts
                            .iter()
                            .find(|f| f.run == *run && f.revision == 1)
                            .and_then(|f| u64::try_from(f.sequence).ok())
                            .ok_or_else(|| invalid("legacy archive missing run admission fact"))?;
                        repaired_headers.push(RepairedRunHeader {
                            view,
                            admission_sequence,
                            utterance_count,
                        });
                    }
                }
                let outcome = format::encode(c, &m, &ids, 1)?;
                Ok((outcome, repaired_headers))
            })();
        let (outcome, repaired_headers) = match encode_result {
            Ok(result) => result,
            Err(error) => {
                c.execute_batch("ROLLBACK TO archive_projection; RELEASE archive_projection")?;
                return Err(error);
            }
        };
        let finalize_lossless_thaw = |c: &Connection| -> Result<(), StoreError> {
            for header in &repaired_headers {
                crate::sql::ensure_run_header_from_view(
                    c,
                    &header.view,
                    header.admission_sequence,
                    header.utterance_count,
                )?;
            }
            cleanup_retired_archive(c, ns)?;
            if recall_slimmed {
                crate::recall::index::rebuild_deferred_session(c, ns, &owner, &session, false)?;
            }
            crate::session_catalog::refresh_activity_at(c, &owner, &session)?;
            Ok(())
        };
        match outcome {
            format::EncodeOutcome::Encoded(encoded) => {
                c.execute_batch("ROLLBACK TO archive_projection; RELEASE archive_projection")?;
                c.execute_batch("SAVEPOINT archive_v2_publish")?;
                let publish_res = (|| -> Result<(), StoreError> {
                    c.execute(
                        "UPDATE agent_session_archives SET format_version=2,compressed_bytes=?2,
                         uncompressed_bytes=?3,payload=zeroblob(?2) WHERE namespace_id=?1",
                        params![ns, encoded.compressed_bytes, encoded.uncompressed_bytes],
                    )?;
                    encoded.publish(c, ns)?;
                    Ok(())
                })();
                match publish_res {
                    Ok(()) => {
                        c.execute_batch("RELEASE archive_v2_publish")?;
                        for header in &repaired_headers {
                            crate::sql::ensure_run_header_from_view(
                                c,
                                &header.view,
                                header.admission_sequence,
                                header.utterance_count,
                            )?;
                        }
                    }
                    Err(error) if is_sqlite_too_big(&error) => {
                        // Whole-row SQLite record hit SQLITE_LIMIT_LENGTH on UPDATE; fall back
                        // to lossless thaw so valid legacy v1 archives never block Root upgrade.
                        c.execute_batch(
                            "ROLLBACK TO archive_v2_publish; RELEASE archive_v2_publish",
                        )?;
                        restore_rows(c, ns, &m, &ids)?;
                        finalize_lossless_thaw(c)?;
                    }
                    Err(error) => {
                        c.execute_batch(
                            "ROLLBACK TO archive_v2_publish; RELEASE archive_v2_publish",
                        )?;
                        return Err(error);
                    }
                }
                for cid in ids {
                    queue.execute([cid])?;
                    release.execute([cid])?;
                }
            }
            format::EncodeOutcome::ExceedsCapacity { .. } => {
                // Valid legacy v1 archive exceeds an MKSA v2 limit (e.g. >2 MiB projection frame
                // or SQLITE_LIMIT_LENGTH). Keep the restored hot tables (lossless thaw) so Root
                // upgrade never deadlocks and zero history is lost.
                c.execute_batch("RELEASE archive_projection")?;
                finalize_lossless_thaw(c)?;
                for cid in ids {
                    queue.execute([cid])?;
                    release.execute([cid])?;
                }
            }
        }
        last = ns;
    }
    Ok(())
}
