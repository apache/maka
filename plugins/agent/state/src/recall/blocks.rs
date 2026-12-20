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

fn load_block(c: &Connection, block_id: i64) -> Result<Arc<DecodedBlock>, StoreError> {
    let tag: i64 = c
        .prepare_cached("SELECT tag FROM agent_recall_blocks WHERE id = ?1")?
        .query_row([block_id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| invalid("recall block missing"))?;
    let key = (block_id, tag as u32);
    if let Ok(mut guard) = cache().lock()
        && let Some(hit) = guard.get(key)
    {
        return Ok(hit);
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
    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, Arc::clone(&decoded));
    }
    Ok(decoded)
}

#[derive(Default)]
pub(crate) struct BlockReader {
    current: Option<(i64, Arc<DecodedBlock>)>,
}

impl BlockReader {
    pub(crate) fn slot(
        &mut self,
        c: &Connection,
        id: i64,
        slot: i64,
    ) -> Result<BlockSlot, StoreError> {
        let slot = usize::try_from(slot).map_err(|_| invalid("negative recall block slot"))?;
        let block = match &self.current {
            Some((key, block)) if *key == id => block,
            _ => &self.current.insert((id, load_block(c, id)?)).1,
        };
        block
            .slots
            .get(slot)
            .cloned()
            .ok_or_else(|| invalid("recall block slot out of bounds"))
    }
}

pub(crate) fn load_slot(
    c: &Connection,
    block_id: i64,
    slot_idx: i64,
) -> Result<BlockSlot, StoreError> {
    BlockReader::default().slot(c, block_id, slot_idx)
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
    let flush_pack = |c: &Connection,
                      row_ids: &mut Vec<i64>,
                      slots: &mut Vec<BlockSlot>,
                      raw_bytes: &mut usize|
     -> Result<usize, StoreError> {
        if row_ids.is_empty() {
            return Ok(0);
        }
        {
            let mut del_fts =
                c.prepare_cached("DELETE FROM agent_recall_terms WHERE rowid = ?1")?;
            for &row_id in row_ids.iter() {
                del_fts.execute([-row_id])?;
            }
        }
        write_block(c, namespace_id, run, row_ids, slots, true)?;
        row_ids.clear();
        slots.clear();
        *raw_bytes = 0;
        Ok(1)
    };

    let mut cursor_id = 0i64;
    let mut row_ids = Vec::new();
    let mut slots = Vec::new();
    let mut raw_bytes = 0usize;
    let mut blocks_written = 0usize;

    // Stream loose rows in bounded cursor pages so peak RAM stays O(BLOCK_TARGET_RAW_BYTES).
    loop {
        let page: Vec<(i64, String, String, String)> = {
            let mut stmt = c.prepare_cached(
                "SELECT id,
                        maka_content_text(body, body_encoding),
                        maka_content_text(fields_json, fields_encoding),
                        maka_content_text(references_json, references_encoding)
                 FROM agent_recall_messages
                 WHERE namespace_id = ?1 AND run = ?2 AND block_id IS NULL AND id > ?3
                 ORDER BY id ASC
                 LIMIT 64",
            )?;
            stmt.query_map(params![namespace_id, run, cursor_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        if page.is_empty() {
            break;
        }
        for (row_id, body, fields_json, references_json) in page {
            cursor_id = row_id;
            let entry_len = body.len() + fields_json.len() + references_json.len();
            if !row_ids.is_empty()
                && (row_ids.len() >= BLOCK_MAX_MESSAGES
                    || raw_bytes.saturating_add(entry_len) > BLOCK_TARGET_RAW_BYTES)
            {
                blocks_written += flush_pack(c, &mut row_ids, &mut slots, &mut raw_bytes)?;
            }
            row_ids.push(row_id);
            slots.push(BlockSlot {
                body,
                fields_json,
                references_json,
            });
            raw_bytes = raw_bytes.saturating_add(entry_len);
        }
    }
    blocks_written += flush_pack(c, &mut row_ids, &mut slots, &mut raw_bytes)?;
    Ok(blocks_written)
}

/// Prunes intermediate tool/internal recall messages (`tool_result`, `tool_call`, `internal = 1`)
/// for a stale archived namespace and rebuilds compact solid blocks and FTS5 postings exclusively
/// from surviving user/assistant/compaction/failure conversation messages in bounded memory.
pub(crate) fn slim_namespace_for_stale_archive(
    c: &Connection,
    namespace_id: i64,
) -> Result<(u64, u64), StoreError> {
    let (prunable_count, prunable_bytes): (i64, i64) = c
        .prepare_cached(
            r#"SELECT COUNT(*), COALESCE(SUM(body_bytes), 0) FROM agent_recall_messages
               WHERE namespace_id = ?1
                 AND (role IN ('"tool_result"', '"tool_call"') OR internal = 1)"#,
        )?
        .query_row([namespace_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if prunable_count == 0 {
        return Ok((0, 0));
    }

    // Snapshot existing block IDs so we can stream surviving rows into fresh blocks
    // (preserving old blocks/rows while resolving body_ref_sequence) and delete old blocks last.
    let old_block_ids: Vec<i64> = {
        let mut stmt =
            c.prepare_cached("SELECT id FROM agent_recall_blocks WHERE namespace_id = ?1")?;
        stmt.query_map([namespace_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };

    let runs: Vec<String> = {
        let mut stmt = c.prepare_cached(
            r#"SELECT DISTINCT run FROM agent_recall_messages
               WHERE namespace_id = ?1
                 AND NOT (role IN ('"tool_result"', '"tool_call"') OR internal = 1)
               ORDER BY run ASC"#,
        )?;
        stmt.query_map([namespace_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };

    let flush_slim = |c: &Connection,
                      run: &str,
                      row_ids: &mut Vec<i64>,
                      slots: &mut Vec<BlockSlot>,
                      repointed_refs: &mut Vec<(i64, usize)>,
                      raw_bytes: &mut usize|
     -> Result<(), StoreError> {
        if row_ids.is_empty() {
            return Ok(());
        }
        {
            let mut del_loose =
                c.prepare_cached("DELETE FROM agent_recall_terms WHERE rowid = ?1")?;
            for &id in row_ids.iter() {
                del_loose.execute([-id])?;
            }
        }
        write_block(c, namespace_id, run, row_ids, slots, true)?;
        if !repointed_refs.is_empty() {
            let mut clr = c.prepare_cached(
                "UPDATE agent_recall_messages
                 SET body_bytes = ?1,
                     body_ref_sequence = NULL,
                     body_ref_start = NULL,
                     body_ref_end = NULL
                 WHERE id = ?2",
            )?;
            for &(id, len) in repointed_refs.iter() {
                clr.execute(params![i64::try_from(len).unwrap_or(i64::MAX), id])?;
            }
            repointed_refs.clear();
        }
        row_ids.clear();
        slots.clear();
        *raw_bytes = 0;
        Ok(())
    };

    for run in &runs {
        let mut cursor_id = 0i64;
        let mut row_ids: Vec<i64> = Vec::new();
        let mut slots: Vec<BlockSlot> = Vec::new();
        let mut repointed_refs: Vec<(i64, usize)> = Vec::new();
        let mut raw_bytes = 0usize;

        type RecallBlockRow = (
            i64,
            String,
            String,
            String,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
        );
        loop {
            let page: Vec<RecallBlockRow> = {
                let mut stmt = c.prepare_cached(
                    r#"SELECT id,
                              maka_content_text(body, body_encoding),
                              maka_content_text(fields_json, fields_encoding),
                              maka_content_text(references_json, references_encoding),
                              block_id, block_slot,
                              body_ref_sequence, body_ref_start, body_ref_end
                       FROM agent_recall_messages
                       WHERE namespace_id = ?1 AND run = ?2 AND id > ?3
                         AND NOT (role IN ('"tool_result"', '"tool_call"') OR internal = 1)
                       ORDER BY id ASC
                       LIMIT 64"#,
                )?;
                stmt.query_map(params![namespace_id, run, cursor_id], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?
            };
            if page.is_empty() {
                break;
            }
            for (
                id,
                inline_body,
                inline_fields,
                inline_refs,
                block_id,
                block_slot,
                ref_seq,
                ref_start,
                ref_end,
            ) in page
            {
                cursor_id = id;
                let mut slot = match (block_id, block_slot) {
                    (Some(bid), Some(bslot)) => load_slot(c, bid, bslot)?,
                    _ => BlockSlot {
                        body: inline_body,
                        fields_json: inline_fields,
                        references_json: inline_refs,
                    },
                };
                if let Some(target_seq) = ref_seq {
                    if slot.body.is_empty() {
                        let target: Option<(String, Option<i64>, Option<i64>)> = c
                            .prepare_cached(
                                "SELECT maka_content_text(body, body_encoding), block_id, block_slot
                                 FROM agent_recall_messages
                                 WHERE namespace_id = ?1 AND sequence = ?2 AND ordinal = 0
                                 LIMIT 1",
                            )?
                            .query_row(params![namespace_id, target_seq], |tr| {
                                Ok((tr.get(0)?, tr.get(1)?, tr.get(2)?))
                            })
                            .optional()?;
                        if let Some((t_body, t_bid, t_bslot)) = target {
                            let full = match (t_bid, t_bslot) {
                                (Some(bid), Some(bslot)) => load_slot(c, bid, bslot)?.body,
                                _ => t_body,
                            };
                            let start = usize::try_from(ref_start.unwrap_or(0).max(0)).unwrap_or(0);
                            let end = usize::try_from(ref_end.unwrap_or(full.len() as i64).max(0))
                                .unwrap_or(full.len())
                                .min(full.len());
                            if start <= end
                                && full.is_char_boundary(start)
                                && full.is_char_boundary(end)
                            {
                                slot.body = full[start..end].to_owned();
                            }
                        }
                    }
                    repointed_refs.push((id, slot.body.len()));
                }

                let entry_len =
                    slot.body.len() + slot.fields_json.len() + slot.references_json.len();
                if !row_ids.is_empty()
                    && (row_ids.len() >= BLOCK_MAX_MESSAGES
                        || raw_bytes.saturating_add(entry_len) > BLOCK_TARGET_RAW_BYTES)
                {
                    flush_slim(
                        c,
                        run,
                        &mut row_ids,
                        &mut slots,
                        &mut repointed_refs,
                        &mut raw_bytes,
                    )?;
                }
                row_ids.push(id);
                slots.push(slot);
                raw_bytes = raw_bytes.saturating_add(entry_len);
            }
        }
        flush_slim(
            c,
            run,
            &mut row_ids,
            &mut slots,
            &mut repointed_refs,
            &mut raw_bytes,
        )?;
    }

    // Delete loose FTS5 postings for prunable rows, delete prunable rows, then delete old blocks
    // and their FTS5 postings (all surviving rows now point strictly to fresh blocks).
    c.prepare_cached(
        r#"DELETE FROM agent_recall_terms
           WHERE rowid IN (
               SELECT -id FROM agent_recall_messages
               WHERE namespace_id = ?1
                 AND block_id IS NULL
                 AND (role IN ('"tool_result"', '"tool_call"') OR internal = 1)
           )"#,
    )?
    .execute([namespace_id])?;

    let deleted = c
        .prepare_cached(
            r#"DELETE FROM agent_recall_messages
               WHERE namespace_id = ?1
                 AND (role IN ('"tool_result"', '"tool_call"') OR internal = 1)"#,
        )?
        .execute([namespace_id])?;

    {
        let mut del_fts = c.prepare_cached("DELETE FROM agent_recall_terms WHERE rowid = ?1")?;
        let mut del_blk = c.prepare_cached("DELETE FROM agent_recall_blocks WHERE id = ?1")?;
        for old_bid in old_block_ids {
            del_fts.execute([old_bid])?;
            del_blk.execute([old_bid])?;
        }
    }

    Ok((
        deleted as u64,
        u64::try_from(prunable_bytes.max(0)).unwrap_or(0),
    ))
}
