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

use crate::maka_server::{
    directory::{DbResult, Error},
    wire::{MirrorMessage, MirrorMessagePart},
};
use maka_event_log::content;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use unicode_normalization::{
    UnicodeNormalization,
    char::{decompose_canonical, is_combining_mark},
};

const BLOCK_TARGET_RAW_BYTES: usize = 1024 * 1024;
const BLOCK_MAX_PARTS: usize = 512;
const SOLID_HIGH_LEVEL_THRESHOLD_BYTES: usize = 128 * 1024;
const SNIPPET_TOKENS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredPart(
    pub(super) u64,
    pub(super) String,
    pub(super) u64,
    pub(super) String,
    pub(super) String,
    pub(super) Option<u64>,
);

impl StoredPart {
    pub(super) fn sequence(&self) -> u64 {
        self.0
    }
    pub(super) fn source_message_id(&self) -> &str {
        &self.1
    }
    pub(super) fn body_offset(&self) -> u64 {
        self.2
    }
    pub(super) fn body_text(&self) -> &str {
        &self.4
    }
    pub(super) fn into_mirror_message(self) -> MirrorMessage {
        MirrorMessage {
            sequence: self.0,
            message_id: self.1,
            role: self.3,
            body_text: self.4,
            created_at_ms: self.5,
        }
    }
}

impl From<MirrorMessagePart> for StoredPart {
    fn from(part: MirrorMessagePart) -> Self {
        Self(
            part.message.sequence,
            part.message.message_id,
            part.offset,
            part.message.role,
            part.message.body_text,
            part.message.created_at_ms,
        )
    }
}

pub(super) fn decode_block(
    payload: Vec<u8>,
    encoding: i64,
    logical_bytes: Option<i64>,
) -> DbResult<Vec<StoredPart>> {
    let raw = content::decode(payload, encoding, logical_bytes)
        .map_err(|err| Error::Internal(format!("mirror block decode failed: {err}").into()))?;
    serde_json::from_slice(&raw)
        .map_err(|err| Error::Internal(format!("mirror block json decode failed: {err}").into()))
}

fn encode_block(parts: &[StoredPart]) -> DbResult<(i64, Option<i64>, Vec<u8>)> {
    let raw = serde_json::to_vec(parts).map_err(|err| Error::Internal(err.into()))?;
    let level = if raw.len() >= SOLID_HIGH_LEVEL_THRESHOLD_BYTES {
        9
    } else {
        content::ZSTD_LEVEL
    };
    let encoded = content::encode_solid(&raw, level)
        .map_err(|err| Error::Internal(format!("mirror block encode failed: {err}").into()))?;
    Ok((
        encoded.encoding,
        encoded.logical_bytes,
        encoded.payload.into_owned(),
    ))
}

const FIRST_OVERLAPPING_BLOCK_SQL: &str = "SELECT first_seq FROM mirror_message_blocks
             WHERE session_row_id=?1 AND last_seq>=?2
             ORDER BY last_seq LIMIT 1";

pub(super) fn upsert_history_parts(
    db: &Connection,
    session_row_id: i64,
    parts: Vec<MirrorMessagePart>,
    truncate_after: Option<u64>,
) -> DbResult<bool> {
    let min_part_seq = parts.iter().map(|p| p.message.sequence).min();
    let max_part_seq = parts.iter().map(|p| p.message.sequence).max();
    let min_touched = match (min_part_seq, truncate_after) {
        (Some(a), Some(cut)) => a.min(cut.saturating_add(1)),
        (Some(a), None) => a,
        (None, Some(cut)) => cut.saturating_add(1),
        (None, None) => return Ok(false),
    };

    let min_touched_i64 = i64::try_from(min_touched)
        .map_err(|_| Error::Invalid("mirror message sequence out of range"))?;

    let mut start_first_seq: Option<i64> = db
        .prepare_cached(FIRST_OVERLAPPING_BLOCK_SQL)?
        .query_row(params![session_row_id, min_touched_i64], |r| r.get(0))
        .optional()?;

    if start_first_seq.is_none() {
        if parts.is_empty() {
            return Ok(false);
        }
        if let Some((tail_first, tail_parts, tail_bytes)) = db
            .prepare_cached(
                "SELECT first_seq, part_count, body_bytes FROM mirror_message_blocks
                 WHERE session_row_id=?1
                 ORDER BY first_seq DESC LIMIT 1",
            )?
            .query_row([session_row_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, usize>(1)?,
                    r.get::<_, usize>(2)?,
                ))
            })
            .optional()?
            && tail_parts < BLOCK_MAX_PARTS
            && tail_bytes < BLOCK_TARGET_RAW_BYTES
        {
            start_first_seq = Some(tail_first);
        }
    }

    if start_first_seq.is_none() {
        let kept: Vec<StoredPart> = parts
            .into_iter()
            .filter(|part| truncate_after.is_none_or(|cut| part.message.sequence <= cut))
            .map(StoredPart::from)
            .collect();
        if kept.is_empty() {
            return Ok(false);
        }
        if kept.windows(2).all(|w| w[0].sequence() < w[1].sequence()) {
            insert_blocks(db, session_row_id, kept)?;
        } else {
            let mut ordered = BTreeMap::<u64, StoredPart>::new();
            for part in kept {
                ordered.insert(part.sequence(), part);
            }
            insert_blocks(db, session_row_id, ordered.into_values())?;
        }
        refresh_session_stats(db, session_row_id)?;
        return Ok(true);
    }

    let start_seq = start_first_seq.expect("checked Some above");
    let mut loaded_block_ids = Vec::new();
    let mut parts_map = BTreeMap::<u64, StoredPart>::new();

    // Only decode blocks overlapping incoming parts or the truncation boundary;
    // blocks strictly past truncate_after are deleted directly by id without decompressing.
    let max_decode_seq = match (max_part_seq, truncate_after) {
        (Some(_), Some(cut)) => cut,
        (Some(m), None) => m,
        (None, Some(cut)) => cut,
        (None, None) => min_touched,
    };
    let max_decode_i64 = i64::try_from(max_decode_seq)
        .map_err(|_| Error::Invalid("mirror message sequence out of range"))?;

    let rows: Vec<(i64, i64, Option<i64>, Vec<u8>)> = {
        let mut stmt = db.prepare_cached(
            "SELECT id, encoding, logical_bytes, payload FROM mirror_message_blocks
             WHERE session_row_id=?1 AND first_seq>=?2 AND first_seq<=?3
             ORDER BY first_seq",
        )?;
        stmt.query_map(params![session_row_id, start_seq, max_decode_i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?
    };

    for (block_id, encoding, logical_bytes, payload) in rows {
        loaded_block_ids.push(block_id);
        for part in decode_block(payload, encoding, logical_bytes)? {
            parts_map.insert(part.sequence(), part);
        }
    }

    let tail_drop_block_ids = if let Some(cut) = truncate_after {
        let cut_i64 = i64::try_from(cut)
            .map_err(|_| Error::Invalid("mirror message sequence out of range"))?;
        let mut stmt = db.prepare_cached(
            "SELECT id FROM mirror_message_blocks
             WHERE session_row_id=?1 AND first_seq>?2",
        )?;
        stmt.query_map(params![session_row_id, cut_i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?
    } else {
        Vec::new()
    };

    let mut changed = !tail_drop_block_ids.is_empty();
    for part in parts {
        if truncate_after.is_some_and(|cut| part.message.sequence > cut) {
            continue;
        }
        let stored = StoredPart::from(part);
        match parts_map.entry(stored.sequence()) {
            Entry::Occupied(mut entry) => {
                if *entry.get() != stored {
                    entry.insert(stored);
                    changed = true;
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(stored);
                changed = true;
            }
        }
    }
    if let Some(cut) = truncate_after {
        let dropped = parts_map.split_off(&cut.saturating_add(1));
        if !dropped.is_empty() {
            changed = true;
        }
    }

    if !changed {
        return Ok(false);
    }

    for block_id in tail_drop_block_ids {
        db.prepare_cached("DELETE FROM mirror_messages_fts WHERE rowid=?1")?
            .execute([block_id])?;
        db.prepare_cached("DELETE FROM mirror_message_blocks WHERE id=?1")?
            .execute([block_id])?;
    }

    for block_id in loaded_block_ids {
        db.prepare_cached("DELETE FROM mirror_messages_fts WHERE rowid=?1")?
            .execute([block_id])?;
        db.prepare_cached("DELETE FROM mirror_message_blocks WHERE id=?1")?
            .execute([block_id])?;
    }

    insert_blocks(db, session_row_id, parts_map.into_values())?;
    refresh_session_stats(db, session_row_id)?;
    Ok(true)
}

fn insert_blocks(
    db: &Connection,
    session_row_id: i64,
    parts: impl IntoIterator<Item = StoredPart>,
) -> DbResult<()> {
    let mut chunk = Vec::<StoredPart>::new();
    let mut chunk_bytes = 0usize;
    for part in parts {
        let part_bytes = part.body_text().len();
        if !chunk.is_empty()
            && (chunk.len() >= BLOCK_MAX_PARTS
                || chunk_bytes.saturating_add(part_bytes) > BLOCK_TARGET_RAW_BYTES)
        {
            insert_block(db, session_row_id, &chunk)?;
            chunk.clear();
            chunk_bytes = 0;
        }
        chunk_bytes = chunk_bytes.saturating_add(part_bytes);
        chunk.push(part);
    }
    if !chunk.is_empty() {
        insert_block(db, session_row_id, &chunk)?;
    }
    Ok(())
}

fn insert_block(db: &Connection, session_row_id: i64, parts: &[StoredPart]) -> DbResult<()> {
    let first = parts.first().expect("non-empty mirror block");
    let last = parts.last().expect("non-empty mirror block");
    let first_seq = i64::try_from(first.sequence())
        .map_err(|_| Error::Invalid("mirror message sequence out of range"))?;
    let last_seq = i64::try_from(last.sequence())
        .map_err(|_| Error::Invalid("mirror message sequence out of range"))?;
    let body_bytes: i64 = parts.iter().map(|p| p.body_text().len() as i64).sum();

    let mut distinct = HashSet::with_capacity(parts.len());
    for part in parts {
        distinct.insert(part.source_message_id());
    }
    let distinct_sources = distinct.len() as i64;
    let first_source_id = first.source_message_id();
    let last_source_id = last.source_message_id();

    let (encoding, logical_bytes, payload) = encode_block(parts)?;
    db.prepare_cached(
        "INSERT INTO mirror_message_blocks (
             session_row_id, first_seq, last_seq, part_count, body_bytes,
             first_source_id, last_source_id, distinct_sources, encoding, logical_bytes, payload
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?
    .execute(params![
        session_row_id,
        first_seq,
        last_seq,
        parts.len() as i64,
        body_bytes,
        first_source_id,
        last_source_id,
        distinct_sources,
        encoding,
        logical_bytes,
        payload,
    ])?;
    let block_id = db.last_insert_rowid();

    let mut fts_body = String::with_capacity(body_bytes as usize + parts.len());
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 && parts[idx - 1].source_message_id() != part.source_message_id() {
            fts_body.push('\n');
        }
        fts_body.push_str(part.body_text());
    }
    if !fts_body.is_empty() {
        db.prepare_cached(
            "INSERT INTO mirror_messages_fts(rowid, title, body_text) VALUES (?1, '', ?2)",
        )?
        .execute(params![block_id, fts_body])?;
    }
    Ok(())
}

fn refresh_session_stats(db: &Connection, session_row_id: i64) -> DbResult<()> {
    let mut stmt = db.prepare_cached(
        "SELECT first_source_id, last_source_id, distinct_sources, body_bytes
         FROM mirror_message_blocks
         WHERE session_row_id=?1
         ORDER BY first_seq",
    )?;
    let mut rows = stmt.query([session_row_id])?;
    let mut prev_last: Option<String> = None;
    let mut total_messages = 0i64;
    let mut total_bytes = 0i64;
    while let Some(row) = rows.next()? {
        let first_src: String = row.get(0)?;
        let last_src: String = row.get(1)?;
        let distinct_src: i64 = row.get(2)?;
        let bytes: i64 = row.get(3)?;
        total_messages = total_messages.saturating_add(distinct_src);
        if prev_last.as_deref() == Some(first_src.as_str()) {
            total_messages = total_messages.saturating_sub(1);
        }
        total_bytes = total_bytes.saturating_add(bytes);
        prev_last = Some(last_src);
    }
    db.prepare_cached("UPDATE mirror_sessions SET message_count=?2, body_bytes=?3 WHERE id=?1")?
        .execute(params![session_row_id, total_messages, total_bytes])?;
    Ok(())
}

pub(super) fn delete_session_fts(db: &Connection, root_id: &str, session_id: &str) -> DbResult<()> {
    let Some(sid): Option<i64> = db
        .prepare_cached("SELECT id FROM mirror_sessions WHERE root_id=?1 AND session_id=?2")?
        .query_row(params![root_id, session_id], |r| r.get(0))
        .optional()?
    else {
        return Ok(());
    };
    db.prepare_cached(
        "DELETE FROM mirror_messages_fts
         WHERE rowid IN (SELECT id FROM mirror_message_blocks WHERE session_row_id=?1)",
    )?
    .execute([sid])?;
    db.prepare_cached("DELETE FROM mirror_messages_fts WHERE rowid=?1")?
        .execute([-sid])?;
    Ok(())
}

pub(super) fn delete_root_fts(db: &Connection, root_id: &str) -> DbResult<()> {
    db.prepare_cached(
        "DELETE FROM mirror_messages_fts
         WHERE rowid IN (
             SELECT b.id FROM mirror_message_blocks b
             JOIN mirror_sessions s ON s.id = b.session_row_id
             WHERE s.root_id = ?1
         )",
    )?
    .execute([root_id])?;
    db.prepare_cached(
        "DELETE FROM mirror_messages_fts
         WHERE rowid IN (SELECT -id FROM mirror_sessions WHERE root_id = ?1)",
    )?
    .execute([root_id])?;
    Ok(())
}

pub(super) fn delete_policy_sessions_fts(
    db: &Connection,
    cutoff_i64: Option<i64>,
    exclude_i64: i64,
) -> DbResult<()> {
    db.prepare_cached(
        "DELETE FROM mirror_messages_fts
         WHERE rowid IN (
             SELECT b.id FROM mirror_message_blocks b
             JOIN mirror_sessions s ON s.id = b.session_row_id
             WHERE s.activity = 0
               AND ((?1 IS NOT NULL AND s.updated_at_ms < ?1) OR (?2 = 1 AND s.archived != 0))
         )",
    )?
    .execute(params![cutoff_i64, exclude_i64])?;
    db.prepare_cached(
        "DELETE FROM mirror_messages_fts
         WHERE rowid IN (
             SELECT -s.id FROM mirror_sessions s
             WHERE s.activity = 0
               AND ((?1 IS NOT NULL AND s.updated_at_ms < ?1) OR (?2 = 1 AND s.archived != 0))
         )",
    )?
    .execute(params![cutoff_i64, exclude_i64])?;
    Ok(())
}

/// Batch-verify all logical messages in one block inside a single in-memory SQLite transaction
/// using the exact `unicode61` FTS5 tokenizer, returning the index of the first matching message.
fn find_first_unicode61_match(
    messages: &[std::borrow::Cow<'_, str>],
    fts_query: &str,
) -> Option<usize> {
    use std::cell::RefCell;
    thread_local! {
        static MATCHER: RefCell<Option<Connection>> = const { RefCell::new(None) };
    }
    MATCHER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.is_none()
            && let Ok(conn) = Connection::open_in_memory()
            && conn
                .execute_batch(
                    "CREATE VIRTUAL TABLE msg_match USING fts5(body, tokenize='unicode61');",
                )
                .is_ok()
        {
            *guard = Some(conn);
        }
        let conn = guard.as_mut()?;
        let tx = conn.transaction().ok()?;
        let _ = tx.execute("DELETE FROM msg_match", []);
        {
            let mut ins = tx
                .prepare_cached("INSERT INTO msg_match(rowid, body) VALUES (?1, ?2)")
                .ok()?;
            for (idx, body) in messages.iter().enumerate() {
                if !body.is_empty() {
                    let _ = ins.execute(params![idx as i64, body.as_ref()]);
                }
            }
        }
        let hit = tx
            .prepare_cached(
                "SELECT rowid FROM msg_match WHERE msg_match MATCH ?1 ORDER BY rowid LIMIT 1",
            )
            .ok()?
            .query_row([fts_query], |r| r.get::<_, i64>(0))
            .optional()
            .ok()?
            .and_then(|id| usize::try_from(id).ok());
        let _ = tx.rollback();
        hit
    })
}

/// Return a snippet only when a single logical message actually matches the FTS5 query
/// under SQLite's exact `unicode61` tokenizer (including diacritic folding), preventing
/// false positives where different messages in the same block hold separate AND terms.
pub(super) fn snippet_from_parts(
    parts: &[StoredPart],
    terms: &[String],
    fts_query: &str,
) -> Option<String> {
    if parts.is_empty() {
        return None;
    }
    if terms.is_empty() || fts_query.is_empty() {
        return Some(build_snippet(parts[0].body_text(), terms));
    }
    let messages = collect_logical_messages(parts);
    let idx = find_first_unicode61_match(&messages, fts_query)?;
    Some(build_snippet(&messages[idx], terms))
}

fn collect_logical_messages(parts: &[StoredPart]) -> Vec<std::borrow::Cow<'_, str>> {
    let mut messages = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let msg_id = parts[i].source_message_id();
        let mut j = i + 1;
        while j < parts.len() && parts[j].source_message_id() == msg_id {
            j += 1;
        }
        if j == i + 1 {
            messages.push(std::borrow::Cow::Borrowed(parts[i].body_text()));
        } else {
            let mut combined = String::new();
            for p in &parts[i..j] {
                combined.push_str(p.body_text());
            }
            messages.push(std::borrow::Cow::Owned(combined));
        }
        i = j;
    }
    messages
}

/// Migrate a v1 `mirror_messages` table in place into v2 `mirror_message_blocks` + contentless FTS5
/// while preserving `mirror_roots`, cursors, sessions, approvals, and applied outbox records.
pub(super) fn migrate_v1_messages_in_tx(db: &rusqlite::Transaction<'_>) -> DbResult<()> {
    let session_ids: Vec<(i64, String, String)> = {
        let mut stmt =
            db.prepare("SELECT id, root_id, session_id FROM mirror_sessions ORDER BY id")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };

    for (session_row_id, root_id, session_id) in session_ids {
        let mut cursor_seq = -1i64;
        let mut chunk = Vec::<StoredPart>::new();
        let mut chunk_bytes = 0usize;
        loop {
            let page: Vec<StoredPart> = {
                let mut stmt = db.prepare_cached(
                    "SELECT sequence, source_message_id, body_offset, role, body_text, created_at_ms
                     FROM mirror_messages
                     WHERE root_id=?1 AND session_id=?2 AND sequence>?3
                     ORDER BY sequence ASC
                     LIMIT 256",
                )?;
                stmt.query_map(params![&root_id, &session_id, cursor_seq], |r| {
                    let seq_i64: i64 = r.get(0)?;
                    let off_i64: i64 = r.get(2)?;
                    let created_at_ms: Option<i64> = r.get(5)?;
                    Ok(StoredPart(
                        u64::try_from(seq_i64.max(0)).unwrap_or(0),
                        r.get(1)?,
                        u64::try_from(off_i64.max(0)).unwrap_or(0),
                        r.get(3)?,
                        r.get(4)?,
                        created_at_ms.and_then(|v| u64::try_from(v).ok()),
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?
            };
            if page.is_empty() {
                break;
            }
            for part in page {
                cursor_seq = i64::try_from(part.sequence()).unwrap_or(i64::MAX);
                let part_bytes = part.body_text().len();
                if !chunk.is_empty()
                    && (chunk.len() >= BLOCK_MAX_PARTS
                        || chunk_bytes.saturating_add(part_bytes) > BLOCK_TARGET_RAW_BYTES)
                {
                    insert_block(db, session_row_id, &chunk)?;
                    chunk.clear();
                    chunk_bytes = 0;
                }
                chunk_bytes = chunk_bytes.saturating_add(part_bytes);
                chunk.push(part);
            }
        }
        if !chunk.is_empty() {
            insert_block(db, session_row_id, &chunk)?;
        }
        refresh_session_stats(db, session_row_id)?;
    }
    Ok(())
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric()
}

fn token_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (idx, ch) in text.char_indices() {
        if is_token_char(ch) {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            spans.push((s, idx));
        }
    }
    if let Some(s) = start {
        spans.push((s, text.len()));
    }
    spans
}

fn token_matches(token: &str, terms: &[String]) -> bool {
    let lower = token.to_lowercase();
    terms.contains(&lower)
}

pub(super) fn build_snippet(text: &str, terms: &[String]) -> String {
    let spans = token_spans(text);
    if spans.is_empty() {
        return text.to_owned();
    }

    let first_hit = spans
        .iter()
        .position(|&(s, e)| token_matches(&text[s..e], terms))
        .unwrap_or(0);

    let half = SNIPPET_TOKENS / 2;
    let start_tok = first_hit.saturating_sub(half);
    let end_tok = (start_tok + SNIPPET_TOKENS).min(spans.len());
    let start_tok = end_tok.saturating_sub(SNIPPET_TOKENS);

    let byte_start = if start_tok == 0 {
        0
    } else {
        spans[start_tok].0
    };
    let byte_end = if end_tok == spans.len() {
        text.len()
    } else {
        spans[end_tok - 1].1
    };

    let mut out = String::with_capacity(byte_end - byte_start + 32);
    if start_tok > 0 {
        out.push('…');
    }
    let mut cursor = byte_start;
    for &(s, e) in &spans[start_tok..end_tok] {
        if s > cursor {
            out.push_str(&text[cursor..s]);
        }
        let tok = &text[s..e];
        if token_matches(tok, terms) {
            out.push('[');
            out.push_str(tok);
            out.push(']');
        } else {
            out.push_str(tok);
        }
        cursor = e;
    }
    if end_tok == spans.len() && cursor < byte_end {
        out.push_str(&text[cursor..byte_end]);
    }
    if end_tok < spans.len() {
        out.push('…');
    }
    out
}

pub(super) fn search_query(query: &str) -> (String, Vec<String>) {
    let mut clauses = Vec::new();
    let mut terms = Vec::new();
    for raw in query.split(|c| !is_token_char(c) && !is_combining_mark(c)) {
        let composed: String = raw.nfc().collect();
        // FTS5 detail=none rejects quoted phrases containing multiple tokens.
        for word in composed
            .split(|c| !is_token_char(c))
            .filter(|w| !w.is_empty())
        {
            terms.push(word.to_lowercase());
            let decomposed = decomposed_hangul(word);
            // unicode61 can split at combining marks that Rust classifies as alphabetic.
            let original = (word == composed
                && raw != word
                && decomposed.as_deref() != Some(raw)
                && raw
                    .chars()
                    .all(|c| is_token_char(c) && !is_combining_mark(c)))
            .then_some(raw);
            if decomposed.is_none() && original.is_none() {
                clauses.push(format!("\"{word}\""));
                continue;
            }
            let mut clause = format!("(\"{word}\"");
            for alternative in [decomposed.as_deref(), original].into_iter().flatten() {
                terms.push(alternative.to_lowercase());
                clause.push_str(&format!(" OR \"{alternative}\""));
            }
            clause.push(')');
            clauses.push(clause);
        }
    }
    (clauses.join(" AND "), terms)
}

fn decomposed_hangul(word: &str) -> Option<String> {
    let is_syllable = |c| ('\u{ac00}'..='\u{d7a3}').contains(&c);
    if !word.chars().any(is_syllable) {
        return None;
    }
    let mut decomposed = String::with_capacity(word.len());
    for c in word.chars() {
        if is_syllable(c) {
            decompose_canonical(c, |jamo| decomposed.push(jamo));
        } else {
            decomposed.push(c);
        }
    }
    Some(decomposed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn test_db() -> (Connection, i64) {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute(
            "INSERT INTO mirror_roots (root_id, synced_cursor, last_synced_at_ms, mirror_enabled, list_revision)
             VALUES ('root-1', '00000000-0000-0000-0000-000000000001', 1, 1, 'rev-1')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO mirror_sessions
             (root_id, session_id, title, kind, activity, archived, pending_approvals_count, updated_at_ms)
             VALUES ('root-1', 'sess-1', 'Test', 0, 0, 0, 0, 1)",
            [],
        )
        .unwrap();
        let sid = db.last_insert_rowid();
        (db, sid)
    }

    fn part(seq: u64, body: &str) -> MirrorMessagePart {
        MirrorMessagePart {
            message: MirrorMessage {
                message_id: format!("m-{seq}"),
                sequence: seq,
                role: "assistant".into(),
                body_text: body.into(),
                created_at_ms: Some(seq * 10),
            },
            offset: 0,
        }
    }

    fn all_parts(db: &Connection, sid: i64) -> Vec<(i64, Vec<StoredPart>)> {
        let mut stmt = db
            .prepare(
                "SELECT id, encoding, logical_bytes, payload FROM mirror_message_blocks
                 WHERE session_row_id=?1 ORDER BY first_seq",
            )
            .unwrap();
        stmt.query_map([sid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (id, enc, logical, payload) = row.unwrap();
            (id, decode_block(payload, enc, logical).unwrap())
        })
        .collect()
    }

    #[test]
    fn upsert_history_parts_preserves_split_message_fts_idempotency_and_truncate() {
        let (db, sid) = test_db();

        // Seed a 1-part underfilled tail block.
        let seed = || vec![part(1, "seedone")];
        assert!(upsert_history_parts(&db, sid, seed(), None).unwrap());
        let first_block_id = all_parts(&db, sid)[0].0;

        // Identical re-push is a no-op without rewriting blocks.
        assert!(!upsert_history_parts(&db, sid, seed(), None).unwrap());
        assert_eq!(all_parts(&db, sid)[0].0, first_block_id);

        // Offline batch: 511 short messages plus one 2-part logical message split across 64 KiB.
        // Coalescing into the underfilled tail block keeps both parts of the split message together
        // in block 2 so multi-term FTS queries match both halves.
        let mut batch: Vec<_> = (2..=512u64)
            .map(|seq| part(seq, &format!("shortmsg{seq}")))
            .collect();
        batch.push(MirrorMessagePart {
            message: MirrorMessage {
                message_id: "m-long".into(),
                sequence: 513,
                role: "assistant".into(),
                body_text: "longprefixalpha ".to_owned() + &"x".repeat(64 * 1024 - 17) + " ",
                created_at_ms: Some(5130),
            },
            offset: 0,
        });
        batch.push(MirrorMessagePart {
            message: MirrorMessage {
                message_id: "m-long".into(),
                sequence: 514,
                role: "assistant".into(),
                body_text: "longsuffixbeta ".to_owned() + &"y".repeat(16 * 1024),
                created_at_ms: Some(5130),
            },
            offset: 64 * 1024,
        });
        assert!(upsert_history_parts(&db, sid, batch, Some(514)).unwrap());

        let blocks = all_parts(&db, sid);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].1.len(), BLOCK_MAX_PARTS);
        assert_eq!(blocks[1].1.len(), 2);
        let both_terms: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM mirror_messages_fts WHERE mirror_messages_fts MATCH 'longprefixalpha AND longsuffixbeta'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(both_terms, 1);

        // Appending after an already-full tail block takes the fast path without rewriting block 1.
        let block1_id = blocks[0].0;
        let full_next: Vec<_> = (515..=(514 + BLOCK_MAX_PARTS as u64))
            .map(|seq| part(seq, &format!("needle{seq}")))
            .collect();
        assert!(
            upsert_history_parts(&db, sid, full_next, Some(514 + BLOCK_MAX_PARTS as u64)).unwrap()
        );
        assert_eq!(all_parts(&db, sid)[0].0, block1_id);

        // Overwrite one part and truncate trailing blocks cleanly.
        assert!(upsert_history_parts(&db, sid, vec![part(2, "editedtwo")], Some(2)).unwrap());
        let after = all_parts(&db, sid);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].1.len(), 2);
        assert_eq!(after[0].1[1].body_text(), "editedtwo");
        let old_hits: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM mirror_messages_fts WHERE mirror_messages_fts MATCH 'longprefixalpha'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_hits, 0);
    }

    #[test]
    fn fts_joins_same_message_parts_without_breaking_tokens_and_queries_avoid_temp_btree() {
        let (db, sid) = test_db();
        let parts = vec![
            MirrorMessagePart {
                message: MirrorMessage {
                    message_id: "m-split".into(),
                    sequence: 1,
                    role: "assistant".into(),
                    body_text: "prefix splitword".into(),
                    created_at_ms: Some(100),
                },
                offset: 0,
            },
            MirrorMessagePart {
                message: MirrorMessage {
                    message_id: "m-split".into(),
                    sequence: 2,
                    role: "assistant".into(),
                    body_text: "boundary suffix".into(),
                    created_at_ms: Some(100),
                },
                offset: 16,
            },
            MirrorMessagePart {
                message: MirrorMessage {
                    message_id: "m-next".into(),
                    sequence: 3,
                    role: "user".into(),
                    body_text: "separate".into(),
                    created_at_ms: Some(200),
                },
                offset: 0,
            },
        ];
        assert!(upsert_history_parts(&db, sid, parts, Some(3)).unwrap());

        let joined_hit: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM mirror_messages_fts WHERE mirror_messages_fts MATCH 'splitwordboundary'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(joined_hit, 1);

        let cross_message_hit: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM mirror_messages_fts WHERE mirror_messages_fts MATCH 'suffixseparate'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cross_message_hit, 0);

        for query in [
            super::super::transcript::TRANSCRIPT_BLOCKS_SQL,
            FIRST_OVERLAPPING_BLOCK_SQL,
        ] {
            let sql = format!("EXPLAIN QUERY PLAN {query}");
            let mut stmt = db.prepare(&sql).unwrap();
            let details: Vec<String> = stmt
                .query_map(params![sid, 0i64], |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let plan = details.join(" | ");
            assert!(
                plan.contains("mirror_message_blocks_session_last"),
                "expected last_seq index in plan: {plan}"
            );
            assert!(
                !plan.contains("TEMP B-TREE"),
                "unexpected temp B-tree sort in plan: {plan}"
            );
        }
    }
}
