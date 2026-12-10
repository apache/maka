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

use super::{fold, invalid, terms};
use maka_event_log::{StoreError, content};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) const BLOCK_MAX_MESSAGES: usize = 128;
pub(crate) const BLOCK_TARGET_RAW_BYTES: usize = 512 * 1024;
const BLOCK_ZSTD_LEVEL: i32 = 9;
const CACHE_MAX_BLOCKS: usize = 4;
const CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct BlockSlot {
    pub(crate) body: String,
    pub(crate) fields_json: String,
    pub(crate) references_json: String,
}

struct DecodedBlock {
    slots: Vec<BlockSlot>,
    approx_bytes: usize,
}

struct CachedEntry {
    key: (i64, u32),
    block: Arc<DecodedBlock>,
}

struct BlockCache {
    entries: VecDeque<CachedEntry>,
    total_bytes: usize,
}

impl BlockCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(CACHE_MAX_BLOCKS),
            total_bytes: 0,
        }
    }

    fn get(&mut self, key: (i64, u32)) -> Option<Arc<DecodedBlock>> {
        let pos = self.entries.iter().position(|e| e.key == key)?;
        let entry = self.entries.remove(pos)?;
        let block = Arc::clone(&entry.block);
        self.entries.push_back(entry);
        Some(block)
    }

    fn insert(&mut self, key: (i64, u32), block: Arc<DecodedBlock>) {
        if let Some(pos) = self.entries.iter().position(|e| e.key == key)
            && let Some(old) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(old.block.approx_bytes);
        }
        let len = block.approx_bytes;
        if len > CACHE_MAX_BYTES {
            return;
        }
        while self.entries.len() >= CACHE_MAX_BLOCKS
            || self.total_bytes.saturating_add(len) > CACHE_MAX_BYTES
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.block.approx_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.push_back(CachedEntry { key, block });
    }
}

static BLOCK_CACHE: OnceLock<Mutex<BlockCache>> = OnceLock::new();

fn cache() -> &'static Mutex<BlockCache> {
    BLOCK_CACHE.get_or_init(|| Mutex::new(BlockCache::new()))
}

fn tag_for(compressed: &[u8]) -> u32 {
    let digest = Sha256::digest(compressed);
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
}

pub(crate) fn encode_slots(slots: &[BlockSlot]) -> Result<(i64, Option<i64>, Vec<u8>), StoreError> {
    let mut raw = Vec::new();
    let count =
        u32::try_from(slots.len()).map_err(|_| invalid("recall block slot count exceeds u32"))?;
    raw.extend_from_slice(&count.to_le_bytes());
    for slot in slots {
        for s in [&slot.body, &slot.fields_json, &slot.references_json] {
            let bytes = s.as_bytes();
            let len = u32::try_from(bytes.len())
                .map_err(|_| invalid("recall block field length exceeds u32"))?;
            raw.extend_from_slice(&len.to_le_bytes());
            raw.extend_from_slice(bytes);
        }
    }
    let encoded = content::encode_solid(&raw, BLOCK_ZSTD_LEVEL)?;
    Ok((
        encoded.encoding,
        encoded.logical_bytes,
        encoded.payload.into_owned(),
    ))
}

fn decode_slots(raw: &[u8]) -> Result<DecodedBlock, StoreError> {
    let mut cursor = 0usize;
    let take_u32 = |cursor: &mut usize| -> Result<usize, StoreError> {
        let end = cursor
            .checked_add(4)
            .ok_or_else(|| invalid("recall block integer overflow"))?;
        if end > raw.len() {
            return Err(invalid("truncated recall block header"));
        }
        let val = u32::from_le_bytes(raw[*cursor..end].try_into().unwrap()) as usize;
        *cursor = end;
        Ok(val)
    };
    let take_str = |cursor: &mut usize| -> Result<String, StoreError> {
        let len = take_u32(cursor)?;
        let end = cursor
            .checked_add(len)
            .ok_or_else(|| invalid("recall block string overflow"))?;
        if end > raw.len() {
            return Err(invalid("truncated recall block payload"));
        }
        let s = std::str::from_utf8(&raw[*cursor..end])
            .map_err(|_| invalid("invalid UTF-8 in recall block"))?
            .to_owned();
        *cursor = end;
        Ok(s)
    };
    let count = take_u32(&mut cursor)?;
    let mut slots = Vec::with_capacity(count);
    let mut approx_bytes = 0usize;
    for _ in 0..count {
        let body = take_str(&mut cursor)?;
        let fields_json = take_str(&mut cursor)?;
        let references_json = take_str(&mut cursor)?;
        approx_bytes = approx_bytes
            .saturating_add(body.len())
            .saturating_add(fields_json.len())
            .saturating_add(references_json.len());
        slots.push(BlockSlot {
            body,
            fields_json,
            references_json,
        });
    }
    if cursor != raw.len() {
        return Err(invalid("trailing bytes in recall block"));
    }
    Ok(DecodedBlock {
        slots,
        approx_bytes,
    })
}

pub(crate) fn load_slot(
    c: &Connection,
    block_id: i64,
    slot_idx: i64,
) -> Result<BlockSlot, StoreError> {
    let slot = usize::try_from(slot_idx).map_err(|_| invalid("negative recall block slot"))?;
    let tag: i64 = c
        .prepare_cached("SELECT tag FROM agent_recall_blocks WHERE id = ?1")?
        .query_row([block_id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| invalid("recall block missing"))?;
    let key = (block_id, tag as u32);
    if let Ok(mut guard) = cache().lock()
        && let Some(hit) = guard.get(key)
    {
        return hit
            .slots
            .get(slot)
            .cloned()
            .ok_or_else(|| invalid("recall block slot out of bounds"));
    }
    let (encoding, logical_bytes, payload): (i64, Option<i64>, Vec<u8>) = c
        .prepare_cached(
            "SELECT encoding, logical_bytes, payload FROM agent_recall_blocks WHERE id = ?1",
        )?
        .query_row([block_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?
        .ok_or_else(|| invalid("recall block missing"))?;
    let raw = content::decode(payload, encoding, logical_bytes)?;
    let decoded = Arc::new(decode_slots(&raw)?);
    let out = decoded
        .slots
        .get(slot)
        .cloned()
        .ok_or_else(|| invalid("recall block slot out of bounds"))?;
    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, decoded);
    }
    Ok(out)
}

pub(crate) fn insert_block(
    c: &Connection,
    namespace_id: i64,
    run: &str,
    slots: &[BlockSlot],
    insert_fts: bool,
) -> Result<i64, StoreError> {
    let (encoding, logical_bytes, payload) = encode_slots(slots)?;
    let tag = i64::from(tag_for(&payload));
    c.prepare_cached(
        "INSERT INTO agent_recall_blocks(namespace_id, run, tag, encoding, logical_bytes, payload)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        namespace_id,
        run,
        tag,
        encoding,
        logical_bytes,
        payload.as_slice(),
    ])?;
    let block_id = c.last_insert_rowid();
    if insert_fts {
        let folded_bodies: Vec<String> = slots
            .iter()
            .filter(|s| !s.body.is_empty())
            .map(|s| fold(&s.body))
            .filter(|f| !f.is_empty())
            .collect();
        if !folded_bodies.is_empty() {
            let grams = terms::grams_multi(folded_bodies.iter().map(String::as_str));
            if !grams.is_empty() {
                c.prepare_cached("INSERT INTO agent_recall_terms(rowid, grams) VALUES(?1, ?2)")?
                    .execute(params![block_id, grams])?;
            }
        }
    }
    Ok(block_id)
}

pub(crate) fn write_block(
    c: &Connection,
    namespace_id: i64,
    run: &str,
    row_ids: &[i64],
    slots: &[BlockSlot],
    insert_fts: bool,
) -> Result<i64, StoreError> {
    let block_id = insert_block(c, namespace_id, run, slots, insert_fts)?;
    {
        let mut update = c.prepare_cached(
            "UPDATE agent_recall_messages
             SET body = X'', body_encoding = 0,
                 fields_json = '[]', fields_encoding = 0,
                 references_json = '[]', references_encoding = 0,
                 block_id = ?1, block_slot = ?2
             WHERE id = ?3",
        )?;
        for (slot_idx, &row_id) in row_ids.iter().enumerate() {
            update.execute(params![block_id, slot_idx as i64, row_id])?;
        }
    }
    Ok(block_id)
}

/// Pack all unsealed recall messages for a terminated (namespace_id, run) into solid zstd-9
/// blocks and consolidate their negative per-row FTS5 entries into positive per-block entries.
pub(crate) fn pack_terminated_run(
    c: &Connection,
    namespace_id: i64,
    run: &str,
) -> Result<usize, StoreError> {
    let rows: Vec<(i64, String, String, String)> = {
        let mut stmt = c.prepare_cached(
            "SELECT id,
                    maka_content_text(body, body_encoding),
                    maka_content_text(fields_json, fields_encoding),
                    maka_content_text(references_json, references_encoding)
             FROM agent_recall_messages
             WHERE namespace_id = ?1 AND run = ?2 AND block_id IS NULL
             ORDER BY id ASC",
        )?;
        stmt.query_map(params![namespace_id, run], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    if rows.is_empty() {
        return Ok(0);
    }

    let mut del_fts = c.prepare_cached("DELETE FROM agent_recall_terms WHERE rowid = ?1")?;
    for (row_id, _, _, _) in &rows {
        del_fts.execute([-row_id])?;
    }
    drop(del_fts);

    let mut row_ids = Vec::new();
    let mut slots = Vec::new();
    let mut raw_bytes = 0usize;
    let mut blocks_written = 0usize;

    for (row_id, body, fields_json, references_json) in rows {
        let entry_len = body.len() + fields_json.len() + references_json.len();
        if !row_ids.is_empty()
            && (row_ids.len() >= BLOCK_MAX_MESSAGES
                || raw_bytes.saturating_add(entry_len) > BLOCK_TARGET_RAW_BYTES)
        {
            write_block(c, namespace_id, run, &row_ids, &slots, true)?;
            blocks_written += 1;
            row_ids.clear();
            slots.clear();
            raw_bytes = 0;
        }
        row_ids.push(row_id);
        slots.push(BlockSlot {
            body,
            fields_json,
            references_json,
        });
        raw_bytes = raw_bytes.saturating_add(entry_len);
    }
    if !row_ids.is_empty() {
        write_block(c, namespace_id, run, &row_ids, &slots, true)?;
        blocks_written += 1;
    }
    Ok(blocks_written)
}
