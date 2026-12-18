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
use super::super::wire::ArchiveReader;
use super::*;
use std::io::{self, BufReader, Read, Seek, SeekFrom};

pub(super) struct StagedArchive {
    inventory: ArchiveInventory,
    batch: maka_event_log::content::PreparedStreamBatch,
    frame_count: u64,
}
struct DigestReader<R> {
    input: R,
    hash: Sha256,
}
impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.input.read(bytes)?;
        self.hash.update(&bytes[..count]);
        Ok(count)
    }
}
/// Verify archive framing, object SHA-256 digests, and compress all frames
/// completely outside SQLite transactions using bounded memory and at most one
/// temporary spool file.
pub(super) fn stage(
    expected: &maka_event_log::checkpoints::HistorySnapshot,
    file: &File,
) -> Result<StagedArchive, StoreError> {
    let mut file = file;
    file.seek(SeekFrom::Start(0))?;
    let mut input = ArchiveReader::new(
        expected,
        DigestReader {
            input: BufReader::new(file),
            hash: Sha256::new(),
        },
    )?;
    let inventory = input.inventory.clone();
    let mut batch = maka_event_log::content::PreparedStreamBatch::new();
    while let Some(reference) = input.next_frame()? {
        let mut frame = input.by_ref().take(reference.bytes);
        batch.push(&reference.digest, reference.bytes, &mut frame)?;
    }
    if hex::encode(input.finish()?.hash.finalize()) != expected.object.digest {
        return Err(invalid(
            "snapshot archive does not match its original object digest",
        ));
    }
    let frame_count = inventory.objects;
    Ok(StagedArchive {
        inventory,
        batch,
        frame_count,
    })
}

/// Insert pre-verified, pre-compressed frames inside a short SQLite write transaction.
pub(super) fn install(
    c: &Connection,
    ingest: &str,
    staged: &mut StagedArchive,
) -> Result<ArchiveInventory, StoreError> {
    for ordinal in 0..staged.frame_count {
        let index = usize::try_from(ordinal)
            .map_err(|_| invalid("snapshot frame ordinal exceeds addressable memory"))?;
        let content = staged.batch.insert(c, index)?;
        let duplicate: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_history_snapshot_ingest_frames WHERE ingest=? AND content_id=?)",
            params![ingest, content],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(invalid(
                "snapshot archive repeats an immutable object frame",
            ));
        }
        c.execute(
            "INSERT INTO agent_history_snapshot_ingest_frames VALUES(?,?,?)",
            params![ingest, bind_u64(ordinal)?, content],
        )?;
    }
    Ok(staged.inventory.clone())
}
