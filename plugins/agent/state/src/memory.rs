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

//! Baka-exclusive personal memory storage, hot-tier snapshot selection, and FTS5 retrieval.

pub(crate) mod migrate_pinned;

use crate::recall::terms::memory_tokens;
use maka_agent_facts::memory::{
    ActiveMemory, MAX_MEMORY_CONTENT_CHARS, MAX_NON_PINNED_HOT_MEMORIES, MAX_NON_PINNED_HOT_TOKENS,
    MAX_PINNED_MEMORIES, MAX_PINNED_TOKENS, MAX_TEMP_HOT_MEMORIES, MemoryPage, MemoryRecord,
    MemorySource, RecallFact, short_memory_id,
};
use maka_event_log::{
    StoreError,
    connection::Query,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

const MAX_FTS_QUERY_TOKENS: usize = 48;
const RECALL_FACT_BYTE_BUDGET: usize = 32 * 1024;
const MIN_ID_PREFIX_CHARS: usize = 8;

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidTransition(message.into())
}

/// Legacy SQLite scalar functions needed solely when replaying historical migration 0051.
pub(crate) fn configure_legacy_v51(connection: &Connection) -> Result<(), StoreError> {
    use rusqlite::functions::FunctionFlags;

    connection.create_scalar_function(
        "maka_nfc",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| Ok(ctx.get::<String>(0)?.nfc().collect::<String>()),
    )?;
    if connection
        .prepare_cached("SELECT maka_reads_history_resource(NULL)")
        .is_err()
    {
        connection.create_scalar_function(
            "maka_reads_history_resource",
            1,
            FunctionFlags::SQLITE_UTF8
                | FunctionFlags::SQLITE_DETERMINISTIC
                | FunctionFlags::SQLITE_INNOCUOUS,
            |ctx| {
                Ok(maka_agent_facts::read::reads_history_resource(
                    &ctx.get::<String>(0)?,
                ))
            },
        )?;
    }
    Ok(())
}

pub fn normalize_content(content: &str) -> String {
    let nfc: String = content.nfc().collect();
    nfc.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn validate_content(content: &str) -> Result<String, StoreError> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(invalid("memory content must not be empty"));
    }
    if trimmed.chars().count() > MAX_MEMORY_CONTENT_CHARS {
        return Err(invalid(format!(
            "memory content exceeds {MAX_MEMORY_CONTENT_CHARS} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn index_tokens_string(content: &str) -> String {
    memory_tokens(content).join(" ")
}

// Lowercasing an identifier can introduce a combining dot (İ → i + U+0307).
fn keyword_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '\u{307}')
}

// Σ at the end of a typed prefix can lowercase differently in the complete word.
fn alternate_sigma(needle: &str) -> Option<String> {
    if let Some(stem) = needle.strip_suffix('ς') {
        Some(format!("{stem}σ"))
    } else {
        needle.strip_suffix('σ').map(|stem| format!("{stem}ς"))
    }
}

fn quote_fts_token(token: &str) -> Option<String> {
    let clean: String = token
        .nfc()
        .collect::<String>()
        .to_lowercase()
        .chars()
        .filter(|ch| keyword_char(*ch))
        .collect();
    if clean.is_empty() {
        None
    } else {
        let escaped = clean.replace('"', "\"\"");
        Some(format!("\"{escaped}\""))
    }
}

fn build_fts_or_query(tokens: &[String]) -> Option<String> {
    let mut parts = Vec::with_capacity(tokens.len().min(MAX_FTS_QUERY_TOKENS));
    for token in tokens.iter().take(MAX_FTS_QUERY_TOKENS) {
        if let Some(quoted) = quote_fts_token(token) {
            parts.push(quoted);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" OR "))
}

fn row_to_record(row: &Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let source_str: String = row.get(3)?;
    let source = match source_str.as_str() {
        "user" => MemorySource::User,
        _ => MemorySource::Baka,
    };
    let expires_at: Option<i64> = row.get(6)?;
    let created_at: i64 = row.get(7)?;
    let updated_at: i64 = row.get(8)?;
    Ok(MemoryRecord {
        id: row.get(0)?,
        content: row.get(1)?,
        pinned: row.get::<_, i64>(2)? != 0,
        source,
        source_session_id: row.get(4)?,
        source_message_id: row.get(5)?,
        expires_at: expires_at.and_then(|v| u64::try_from(v).ok()),
        created_at: u64::try_from(created_at).unwrap_or(0),
        updated_at: u64::try_from(updated_at).unwrap_or(0),
    })
}

fn record_as_active(record: &MemoryRecord) -> ActiveMemory {
    ActiveMemory {
        id: record.id.clone(),
        content: record.content.clone(),
        pinned: record.pinned,
        created_at: record.created_at,
        expires_at: record.expires_at,
        created_date: None,
        expires_date: None,
    }
}

fn upsert_terms(c: &Connection, id: &str, content: &str) -> Result<(), StoreError> {
    c.prepare_cached("DELETE FROM baka_memory_terms WHERE id = ?1")?
        .execute([id])?;
    let tokens = index_tokens_string(content);
    if !tokens.is_empty() {
        c.prepare_cached("INSERT INTO baka_memory_terms(id, tokens) VALUES (?1, ?2)")?
            .execute(params![id, tokens])?;
    }
    Ok(())
}

fn prune_expired_unpinned(c: &Connection, now_ms: u64) -> Result<usize, StoreError> {
    prune_expired_unpinned_except(c, now_ms, None)
}

fn prune_expired_unpinned_except(
    c: &Connection,
    now_ms: u64,
    keep_id: Option<&str>,
) -> Result<usize, StoreError> {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    if let Some(id) = keep_id {
        Ok(c.prepare_cached(
            "DELETE FROM baka_memories
             WHERE id != ?2 AND pinned = 0 AND expires_at IS NOT NULL AND expires_at <= ?1",
        )?
        .execute(params![now_i64, id])?)
    } else {
        Ok(c.prepare_cached(
            "DELETE FROM baka_memories
             WHERE pinned = 0 AND expires_at IS NOT NULL AND expires_at <= ?1",
        )?
        .execute([now_i64])?)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryMeta {
    pub data_version: u64,
    pub force_refresh_epoch: u64,
}

fn read_meta(c: &Connection) -> Result<MemoryMeta, StoreError> {
    let row = c
        .prepare_cached(
            "SELECT data_version, force_refresh_epoch
             FROM baka_memory_meta
             WHERE singleton = 1",
        )?
        .query_row([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .optional()?;
    let (data_version, force_refresh_epoch) = row.unwrap_or((0, 0));
    Ok(MemoryMeta {
        data_version: u64::try_from(data_version).unwrap_or(0),
        force_refresh_epoch: u64::try_from(force_refresh_epoch).unwrap_or(0),
    })
}

fn bump_meta(c: &Connection, bump_force_refresh: bool) -> Result<(), StoreError> {
    c.prepare_cached(
        "INSERT INTO baka_memory_meta(singleton, data_version, force_refresh_epoch)
         VALUES (1, 1, ?1)
         ON CONFLICT(singleton) DO UPDATE SET
             data_version = data_version + 1,
             force_refresh_epoch = force_refresh_epoch + ?1",
    )?
    .execute([i64::from(bump_force_refresh)])?;
    Ok(())
}

fn resolve_memory_id(c: &Connection, raw_id: &str) -> Result<Option<String>, StoreError> {
    let trimmed = raw_id.trim();
    if trimmed.is_empty() {
        return Err(invalid("memory id must not be empty"));
    }
    if let Some(exact) = c
        .prepare_cached("SELECT id FROM baka_memories WHERE id = ?1")?
        .query_row([trimmed], |r| r.get::<_, String>(0))
        .optional()?
    {
        return Ok(Some(exact));
    }
    let bare = trimmed.strip_prefix("m_").unwrap_or(trimmed);
    if bare.len() < MIN_ID_PREFIX_CHARS || !bare.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        return Err(invalid(format!(
            "memory id prefix '{trimmed}' must be a full id or an unambiguous prefix of at least {MIN_ID_PREFIX_CHARS} hex characters"
        )));
    }
    let prefixed = format!("m\\_{bare}%");
    let raw_like = format!("{bare}%");
    let mut stmt = c.prepare_cached(
        "SELECT id FROM baka_memories
         WHERE id LIKE ?1 ESCAPE '\\' OR id LIKE ?2 ESCAPE '\\'
         ORDER BY id ASC
         LIMIT 2",
    )?;
    let matches = stmt
        .query_map(params![prefixed, raw_like], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => Err(invalid(format!(
            "memory id prefix '{trimmed}' is ambiguous; provide a longer prefix or full id"
        ))),
    }
}

fn load_unexpired_pinned(c: &Connection, now_ms: u64) -> Result<Vec<MemoryRecord>, StoreError> {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let mut stmt = c.prepare_cached(
        "SELECT id, content, pinned, source, source_session_id,
                source_message_id, expires_at, created_at, updated_at
         FROM baka_memories
         WHERE pinned = 1 AND (expires_at IS NULL OR expires_at > ?1)
         ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt
        .query_map([now_i64], row_to_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn format_pinned_list(records: &[MemoryRecord]) -> String {
    records
        .iter()
        .map(|r| {
            let snippet: String = r.content.chars().take(60).collect();
            let ellipsis = if r.content.chars().count() > 60 {
                "…"
            } else {
                ""
            };
            format!("[{}] {snippet}{ellipsis}", short_memory_id(&r.id))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[expect(
    clippy::too_many_arguments,
    reason = "Pinned cap validation checks count, token budget, and read-visibility policy"
)]
fn check_pinned_cap(
    c: &Connection,
    exclude_id: Option<&str>,
    candidate_id: &str,
    content: &str,
    created_at: u64,
    expires_at: Option<u64>,
    now_ms: u64,
    include_pinned_list: bool,
) -> Result<(), StoreError> {
    if expires_at.is_some_and(|exp| exp <= now_ms) {
        return Ok(());
    }
    let existing: Vec<MemoryRecord> = load_unexpired_pinned(c, now_ms)?
        .into_iter()
        .filter(|r| exclude_id.is_none_or(|id| r.id != id))
        .collect();
    let candidate = ActiveMemory {
        id: candidate_id.to_owned(),
        content: content.to_owned(),
        pinned: true,
        created_at,
        expires_at,
        created_date: None,
        expires_date: None,
    };
    let candidate_tokens = candidate.estimate_tokens();
    let existing_tokens: u64 = existing
        .iter()
        .map(|r| record_as_active(r).estimate_tokens())
        .sum();
    if existing.len() + 1 > MAX_PINNED_MEMORIES {
        if include_pinned_list {
            return Err(invalid(format!(
                "pinned memory limit reached (max {MAX_PINNED_MEMORIES}); unpin an existing entry first. Current pinned: {}",
                format_pinned_list(&existing)
            )));
        }
        return Err(invalid(format!(
            "pinned memory limit reached (max {MAX_PINNED_MEMORIES}); unpin an existing entry first"
        )));
    }
    if existing_tokens.saturating_add(candidate_tokens) > MAX_PINNED_TOKENS {
        if include_pinned_list {
            return Err(invalid(format!(
                "pinned memory token budget exceeded ({} + {} > {MAX_PINNED_TOKENS} tokens); shorten or unpin an existing entry first. Current pinned: {}",
                existing_tokens,
                candidate_tokens,
                format_pinned_list(&existing)
            )));
        }
        return Err(invalid(format!(
            "pinned memory token budget exceeded (max {MAX_PINNED_TOKENS} tokens); shorten or unpin an existing entry first"
        )));
    }
    Ok(())
}

/// Selects the active hot-tier memories:
/// 1. All unexpired pinned entries (hard cap <= 20 / <= 1,000 tokens);
/// 2. Unexpired non-pinned entries ordered by `updated_at DESC, id ASC` (<= 40 / <= 1,500 tokens),
///    with temporary entries (`expires_at IS NOT NULL`) capped at 15;
/// 3. Uniform stable sort: `(pinned DESC, created_at ASC, id ASC)`.
fn select_hot_entries(c: &Connection, now_ms: u64) -> Result<Vec<MemoryRecord>, StoreError> {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let mut selected = Vec::new();

    // 1. Pinned tier
    let mut pinned_tokens = 0u64;
    let mut pinned_count = 0usize;
    for record in load_unexpired_pinned(c, now_ms)? {
        if pinned_count >= MAX_PINNED_MEMORIES {
            break;
        }
        let tokens = record_as_active(&record).estimate_tokens();
        if pinned_tokens.saturating_add(tokens) > MAX_PINNED_TOKENS {
            continue;
        }
        pinned_tokens = pinned_tokens.saturating_add(tokens);
        pinned_count += 1;
        selected.push(record);
    }

    // 2. Non-pinned tier ordered by updated_at DESC, id ASC
    let mut stmt = c.prepare_cached(
        "SELECT id, content, pinned, source, source_session_id,
                source_message_id, expires_at, created_at, updated_at
         FROM baka_memories
         WHERE pinned = 0 AND (expires_at IS NULL OR expires_at > ?1)
         ORDER BY updated_at DESC, id ASC",
    )?;
    let non_pinned = stmt
        .query_map([now_i64], row_to_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut non_pinned_count = 0usize;
    let mut non_pinned_tokens = 0u64;
    let mut temp_count = 0usize;
    for record in non_pinned {
        if non_pinned_count >= MAX_NON_PINNED_HOT_MEMORIES {
            break;
        }
        if record.expires_at.is_some() && temp_count >= MAX_TEMP_HOT_MEMORIES {
            continue;
        }
        let tokens = record_as_active(&record).estimate_tokens();
        if non_pinned_tokens.saturating_add(tokens) > MAX_NON_PINNED_HOT_TOKENS {
            continue;
        }
        if record.expires_at.is_some() {
            temp_count += 1;
        }
        non_pinned_count += 1;
        non_pinned_tokens = non_pinned_tokens.saturating_add(tokens);
        selected.push(record);
    }

    // 3. Stable render order: pinned DESC, created_at ASC, id ASC
    selected.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(selected)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryCountsState {
    pub pinned: u64,
    pub max_pinned: u64,
    pub hot: u64,
    pub total: u64,
}

fn compute_counts(c: &Connection, now_ms: u64) -> Result<MemoryCountsState, StoreError> {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let (total, pinned): (i64, i64) = c
        .prepare_cached(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN pinned = 1 THEN 1 ELSE 0 END), 0)
             FROM baka_memories
             WHERE expires_at IS NULL OR expires_at > ?1",
        )?
        .query_row([now_i64], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let hot = select_hot_entries(c, now_ms)?.len() as u64;
    Ok(MemoryCountsState {
        pinned: u64::try_from(pinned).unwrap_or(0),
        max_pinned: MAX_PINNED_MEMORIES as u64,
        hot,
        total: u64::try_from(total).unwrap_or(0),
    })
}

fn count_unexpired_pinned(c: &Connection, now_ms: u64) -> Result<u64, StoreError> {
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let pinned: i64 = c
        .prepare_cached(
            "SELECT COUNT(*) FROM baka_memories
             WHERE pinned = 1 AND (expires_at IS NULL OR expires_at > ?1)",
        )?
        .query_row([now_i64], |r| r.get(0))?;
    Ok(u64::try_from(pinned).unwrap_or(0))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoryFilter {
    #[default]
    All,
    Pinned,
}

#[derive(Clone, Debug)]
struct RankedCandidate {
    record: MemoryRecord,
    matched_groups: usize,
    matched_tokens: usize,
    bm25_pos: f64,
}

fn collect_unique_tokens(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tok in memory_tokens(text) {
        if seen.insert(tok.clone()) {
            out.push(tok);
            if out.len() >= MAX_FTS_QUERY_TOKENS {
                break;
            }
        }
    }
    out
}

struct SearchOpts {
    include_expired: bool,
    now_ms: u64,
    filter: MemoryFilter,
    since: Option<u64>,
    until: Option<u64>,
}

fn search_ranked(
    c: &Connection,
    term_groups: &[String],
    opts: SearchOpts,
) -> Result<Vec<RankedCandidate>, StoreError> {
    let SearchOpts {
        include_expired,
        now_ms,
        filter,
        since,
        until,
    } = opts;
    let cleaned_groups: Vec<String> = term_groups
        .iter()
        .map(|group| group.trim().to_owned())
        .filter(|group| !group.is_empty())
        .collect();
    let group_tokens: Vec<Vec<String>> = cleaned_groups
        .iter()
        .map(|group| collect_unique_tokens(group))
        .collect();
    let mut all_tokens = Vec::new();
    let mut seen = HashSet::new();
    for group in &group_tokens {
        for tok in group {
            if seen.insert(tok.clone()) && all_tokens.len() < MAX_FTS_QUERY_TOKENS {
                all_tokens.push(tok.clone());
            }
        }
    }

    let substring_terms: Vec<_> = cleaned_groups
        .iter()
        .map(|raw| {
            let lower = raw.nfc().collect::<String>().to_lowercase();
            let alternate = alternate_sigma(&lower);
            (lower, alternate)
        })
        .collect();
    if all_tokens.is_empty() && substring_terms.is_empty() {
        return Ok(Vec::new());
    }

    let mut by_id: HashMap<String, (MemoryRecord, f64)> = HashMap::new();
    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let pinned_only = i64::from(filter == MemoryFilter::Pinned);
    let since_i64 = since.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
    let until_i64 = until.map(|v| i64::try_from(v).unwrap_or(i64::MAX));

    if let Some(fts_query) = build_fts_or_query(&all_tokens) {
        let mut stmt = c.prepare_cached(
            "SELECT m.id, m.content, m.pinned, m.source, m.source_session_id,
                    m.source_message_id, m.expires_at, m.created_at, m.updated_at,
                    bm25(baka_memory_terms) AS score
             FROM baka_memory_terms f
             JOIN baka_memories m ON m.id = f.id
             WHERE baka_memory_terms MATCH ?1
               AND (?2 = 1 OR m.expires_at IS NULL OR m.expires_at > ?3)
               AND (?4 = 0 OR m.pinned = 1)
               AND (?5 IS NULL OR m.updated_at >= ?5)
               AND (?6 IS NULL OR m.updated_at <= ?6)
             ORDER BY score ASC, m.updated_at DESC, m.id ASC",
        )?;
        let rows = stmt.query_map(
            params![
                fts_query,
                i64::from(include_expired),
                now_i64,
                pinned_only,
                since_i64,
                until_i64,
            ],
            |row| Ok((row_to_record(row)?, row.get::<_, f64>(9)?)),
        )?;
        for item in rows {
            let (record, score) = item?;
            let bm25_pos = (-score).max(0.0);
            by_id.insert(record.id.clone(), (record, bm25_pos));
        }
    }

    let mut seen_sub = HashSet::new();
    for (needle, alternate) in &substring_terms {
        if !seen_sub.insert(needle) {
            continue;
        }
        // SQLite lower() only handles ASCII. The FTS index already stores NFC lowercase tokens.
        let prefix =
            (!needle.is_ascii() && needle.chars().all(keyword_char)).then(|| match alternate {
                Some(other) => format!("\"{needle}\"* OR \"{other}\"*"),
                None => format!("\"{needle}\"*"),
            });
        let mut stmt = c.prepare_cached(
            "SELECT id, content, pinned, source, source_session_id,
                    source_message_id, expires_at, created_at, updated_at
             FROM baka_memories
             WHERE (instr(lower(content), ?1) > 0
                    OR (?7 IS NOT NULL AND id IN (
                        SELECT id FROM baka_memory_terms WHERE baka_memory_terms MATCH ?7
                    )))
               AND (?2 = 1 OR expires_at IS NULL OR expires_at > ?3)
               AND (?4 = 0 OR pinned = 1)
               AND (?5 IS NULL OR updated_at >= ?5)
               AND (?6 IS NULL OR updated_at <= ?6)
             ORDER BY pinned DESC, updated_at DESC, id ASC",
        )?;
        let rows = stmt.query_map(
            params![
                needle,
                i64::from(include_expired),
                now_i64,
                pinned_only,
                since_i64,
                until_i64,
                prefix,
            ],
            row_to_record,
        )?;
        for item in rows {
            let record = item?;
            by_id.entry(record.id.clone()).or_insert((record, 0.5));
        }
    }

    let mut ranked = Vec::with_capacity(by_id.len());
    for (_, (record, bm25_pos)) in by_id {
        let doc_tokens: HashSet<String> = memory_tokens(&record.content).into_iter().collect();
        let lower_doc: String = record.content.nfc().collect::<String>().to_lowercase();

        let mut matched_groups = 0usize;
        for (group, (needle, alternate)) in group_tokens.iter().zip(&substring_terms) {
            let token_hit = !group.is_empty() && group.iter().any(|t| doc_tokens.contains(t));
            let sub_hit = lower_doc.contains(needle)
                || alternate
                    .as_ref()
                    .is_some_and(|other| lower_doc.contains(other));
            if token_hit || sub_hit {
                matched_groups += 1;
            }
        }
        let mut matched_tokens = all_tokens
            .iter()
            .filter(|t| doc_tokens.contains(*t))
            .count();
        if matched_tokens == 0 && matched_groups > 0 {
            matched_tokens = matched_groups;
        }
        if matched_tokens == 0 {
            continue;
        }
        ranked.push(RankedCandidate {
            record,
            matched_groups,
            matched_tokens,
            bm25_pos,
        });
    }

    ranked.sort_by(|a, b| {
        b.matched_groups
            .cmp(&a.matched_groups)
            .then_with(|| b.matched_tokens.cmp(&a.matched_tokens))
            .then_with(|| b.bm25_pos.total_cmp(&a.bm25_pos))
            .then_with(|| b.record.updated_at.cmp(&a.record.updated_at))
            .then_with(|| a.record.id.cmp(&b.record.id))
    });

    Ok(ranked)
}

pub struct CreateMemory {
    pub content: String,
    pub pinned: bool,
    pub source: MemorySource,
    pub source_session_id: Option<String>,
    pub source_message_id: Option<String>,
    pub expires_at: Option<u64>,
    pub now_ms: u64,
    pub bump_force_refresh: bool,
    pub include_pinned_list_in_error: bool,
}

impl Statement for CreateMemory {
    type Value = (MemoryRecord, MemoryCountsState);
    type Output = (MemoryRecord, MemoryCountsState);

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let content = validate_content(&self.content)?;
        let _ = prune_expired_unpinned(c, self.now_ms)?;
        let id = format!("m_{}", uuid::Uuid::new_v4().simple());
        if self.pinned {
            check_pinned_cap(
                c,
                None,
                &id,
                &content,
                self.now_ms,
                self.expires_at,
                self.now_ms,
                self.include_pinned_list_in_error,
            )?;
        }
        let now = i64::try_from(self.now_ms).map_err(|_| invalid("timestamp overflow"))?;
        let expires = self
            .expires_at
            .map(|v| i64::try_from(v).map_err(|_| invalid("expires_at overflow")))
            .transpose()?;
        c.prepare_cached(
            "INSERT INTO baka_memories(
                id, content, pinned, source, source_session_id, source_message_id,
                expires_at, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            id,
            content,
            i64::from(self.pinned),
            self.source.as_str(),
            self.source_session_id,
            self.source_message_id,
            expires,
            now,
            now
        ])?;
        upsert_terms(c, &id, &content)?;
        bump_meta(c, self.bump_force_refresh)?;
        let counts = compute_counts(c, self.now_ms)?;
        Ok(Prepared {
            value: (
                MemoryRecord {
                    id,
                    content,
                    pinned: self.pinned,
                    source: self.source,
                    source_session_id: self.source_session_id.clone(),
                    source_message_id: self.source_message_id.clone(),
                    expires_at: self.expires_at,
                    created_at: self.now_ms,
                    updated_at: self.now_ms,
                },
                counts,
            ),
            changed: true,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

pub struct UpdateMemory {
    pub id: String,
    pub content: Option<String>,
    pub pinned: Option<bool>,
    pub expires_at: Option<Option<u64>>,
    pub source: MemorySource,
    pub now_ms: u64,
    /// When `Some(flag)`, explicitly controls whether `force_refresh_epoch` increments (UI passes `Some(true)`).
    /// When `None` (agent `ManageMemory`), increments automatically if the updated entry was in the current hot tier
    /// or was promoted to `pinned = true`.
    pub force_refresh: Option<bool>,
    pub include_pinned_list_in_error: bool,
}

impl Statement for UpdateMemory {
    type Value = Option<(MemoryRecord, MemoryCountsState)>;
    type Output = Option<(MemoryRecord, MemoryCountsState)>;

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let Some(resolved_id) = resolve_memory_id(c, &self.id)? else {
            return Ok(Prepared {
                value: None,
                changed: false,
                notification: Notification::NONE,
            });
        };
        let existing: Option<MemoryRecord> = c
            .prepare_cached(
                "SELECT id, content, pinned, source, source_session_id,
                        source_message_id, expires_at, created_at, updated_at
                 FROM baka_memories WHERE id = ?1",
            )?
            .query_row([&resolved_id], row_to_record)
            .optional()?;
        let Some(mut record) = existing else {
            return Ok(Prepared {
                value: None,
                changed: false,
                notification: Notification::NONE,
            });
        };

        let was_in_hot = if self.force_refresh.is_none() {
            select_hot_entries(c, self.now_ms)?
                .iter()
                .any(|entry| entry.id == record.id)
        } else {
            false
        };

        let mut content_changed = false;
        if let Some(new_content) = &self.content {
            let validated = validate_content(new_content)?;
            if validated != record.content {
                record.content = validated;
                content_changed = true;
            }
        }
        let was_pinned = record.pinned;
        if let Some(pinned) = self.pinned {
            record.pinned = pinned;
        }
        if let Some(expires_at) = self.expires_at {
            record.expires_at = expires_at;
        }
        record.source = self.source;

        if record.pinned {
            check_pinned_cap(
                c,
                Some(&record.id),
                &record.id,
                &record.content,
                record.created_at,
                record.expires_at,
                self.now_ms,
                self.include_pinned_list_in_error,
            )?;
        }

        record.updated_at = self.now_ms;
        let now = i64::try_from(self.now_ms).map_err(|_| invalid("timestamp overflow"))?;
        let expires = record
            .expires_at
            .map(|v| i64::try_from(v).map_err(|_| invalid("expires_at overflow")))
            .transpose()?;
        c.prepare_cached(
            "UPDATE baka_memories
             SET content = ?2, pinned = ?3, source = ?4, expires_at = ?5, updated_at = ?6
             WHERE id = ?1",
        )?
        .execute(params![
            record.id,
            record.content,
            i64::from(record.pinned),
            record.source.as_str(),
            expires,
            now
        ])?;
        if content_changed {
            upsert_terms(c, &record.id, &record.content)?;
        }
        let _ = prune_expired_unpinned_except(c, self.now_ms, Some(&record.id))?;
        let should_force_refresh = self
            .force_refresh
            .unwrap_or(was_in_hot || (!was_pinned && record.pinned));
        bump_meta(c, should_force_refresh)?;
        let counts = compute_counts(c, self.now_ms)?;
        Ok(Prepared {
            value: Some((record, counts)),
            changed: true,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

pub struct DeleteMemory {
    pub id: String,
    pub now_ms: u64,
}

impl Statement for DeleteMemory {
    type Value = Option<(String, MemoryCountsState)>;
    type Output = Option<(String, MemoryCountsState)>;

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let Some(resolved_id) = resolve_memory_id(c, &self.id)? else {
            return Ok(Prepared {
                value: None,
                changed: false,
                notification: Notification::NONE,
            });
        };
        let deleted = c
            .prepare_cached("DELETE FROM baka_memories WHERE id = ?1")?
            .execute([&resolved_id])?
            > 0;
        if !deleted {
            return Ok(Prepared {
                value: None,
                changed: false,
                notification: Notification::NONE,
            });
        }
        let _ = prune_expired_unpinned(c, self.now_ms)?;
        bump_meta(c, true)?;
        let counts = compute_counts(c, self.now_ms)?;
        Ok(Prepared {
            value: Some((resolved_id, counts)),
            changed: true,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}

pub struct GetMemory {
    pub id: String,
}

impl Query for GetMemory {
    type Output = Option<MemoryRecord>;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let Some(resolved_id) = resolve_memory_id(c, &self.id)? else {
            return Ok(None);
        };
        Ok(c.prepare_cached(
            "SELECT id, content, pinned, source, source_session_id,
                        source_message_id, expires_at, created_at, updated_at
                 FROM baka_memories WHERE id = ?1",
        )?
        .query_row([resolved_id], row_to_record)
        .optional()?)
    }
}

pub struct ReadMemoryMeta;

impl Query for ReadMemoryMeta {
    type Output = MemoryMeta;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        read_meta(c)
    }
}

pub struct ReadMemoryCounts {
    pub now_ms: u64,
}

impl Query for ReadMemoryCounts {
    type Output = MemoryCountsState;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        compute_counts(c, self.now_ms)
    }
}

pub struct ListMemories {
    pub filter: MemoryFilter,
    pub query: Option<String>,
    pub include_expired: bool,
    pub now_ms: u64,
    pub offset: u64,
    pub limit: usize,
}

impl Query for ListMemories {
    type Output = MemoryPage;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let limit = self.limit.clamp(1, 200);
        let offset = usize::try_from(self.offset).unwrap_or(usize::MAX);
        let pinned_count = count_unexpired_pinned(c, self.now_ms)?;
        let max_pinned = MAX_PINNED_MEMORIES as u64;

        if let Some(query) = self
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            let terms: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
            let ranked = search_ranked(
                c,
                &terms,
                SearchOpts {
                    include_expired: self.include_expired,
                    now_ms: self.now_ms,
                    filter: self.filter,
                    since: None,
                    until: None,
                },
            )?;
            let total = ranked.len() as u64;
            let entries: Vec<MemoryRecord> = ranked
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|item| item.record)
                .collect();
            let next_offset = if (offset as u64).saturating_add(entries.len() as u64) < total {
                Some((offset as u64).saturating_add(entries.len() as u64))
            } else {
                None
            };
            return Ok(MemoryPage {
                entries,
                total,
                next_offset,
                pinned_count,
                max_pinned,
            });
        }

        let now_i64 = i64::try_from(self.now_ms).unwrap_or(i64::MAX);
        let filter_clause = match self.filter {
            MemoryFilter::All => "1 = 1",
            MemoryFilter::Pinned => "pinned = 1",
        };
        let count_sql = format!(
            "SELECT COUNT(*) FROM baka_memories
             WHERE ({filter_clause}) AND (?1 = 1 OR expires_at IS NULL OR expires_at > ?2)"
        );
        let total: i64 = c
            .prepare_cached(&count_sql)?
            .query_row(params![i64::from(self.include_expired), now_i64], |r| {
                r.get(0)
            })?;
        let list_sql = format!(
            "SELECT id, content, pinned, source, source_session_id,
                    source_message_id, expires_at, created_at, updated_at
             FROM baka_memories
             WHERE ({filter_clause}) AND (?1 = 1 OR expires_at IS NULL OR expires_at > ?2)
             ORDER BY pinned DESC, updated_at DESC, id ASC
             LIMIT ?3 OFFSET ?4"
        );
        let mut stmt = c.prepare_cached(&list_sql)?;
        let entries = stmt
            .query_map(
                params![
                    i64::from(self.include_expired),
                    now_i64,
                    i64::try_from(limit).unwrap_or(200),
                    i64::try_from(self.offset).unwrap_or(i64::MAX)
                ],
                row_to_record,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let total = u64::try_from(total).unwrap_or(0);
        let next_offset = if self.offset.saturating_add(entries.len() as u64) < total {
            Some(self.offset.saturating_add(entries.len() as u64))
        } else {
            None
        };
        Ok(MemoryPage {
            entries,
            total,
            next_offset,
            pinned_count,
            max_pinned,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct HotMemorySnapshot {
    pub records: Vec<MemoryRecord>,
    pub meta: MemoryMeta,
    pub earliest_expiry: Option<u64>,
}

pub struct LoadHotMemorySnapshot {
    pub now_ms: u64,
}

impl Query for LoadHotMemorySnapshot {
    type Output = HotMemorySnapshot;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let records = select_hot_entries(c, self.now_ms)?;
        let meta = read_meta(c)?;
        let earliest_expiry = records.iter().filter_map(|r| r.expires_at).min();
        Ok(HotMemorySnapshot {
            records,
            meta,
            earliest_expiry,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct RecallFactPage {
    pub facts: Vec<RecallFact>,
    pub next: Option<u64>,
    pub gaps: Vec<String>,
}

pub struct SearchRecallFacts {
    pub terms: Vec<String>,
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub now_ms: u64,
    pub after: u64,
    pub limit: usize,
}

impl Query for SearchRecallFacts {
    type Output = RecallFactPage;

    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let limit = self.limit.max(1);
        let ranked = search_ranked(
            c,
            &self.terms,
            SearchOpts {
                include_expired: false,
                now_ms: self.now_ms,
                filter: MemoryFilter::All,
                since: self.since,
                until: self.until,
            },
        )?;
        let offset = usize::try_from(self.after).unwrap_or(usize::MAX);
        let total = ranked.len();
        let mut page = RecallFactPage::default();
        let mut bytes = 0usize;
        let mut consumed = offset;

        for item in ranked.into_iter().skip(offset) {
            let fact = RecallFact::from(item.record);
            let size = serde_json::to_vec(&fact)?.len() + "Memory fact: ".len() + 1;
            if size > RECALL_FACT_BYTE_BUDGET {
                consumed += 1;
                page.gaps
                    .push("A memory fact exceeds the Recall output budget".into());
                continue;
            }
            if page.facts.len() >= limit || bytes + size > RECALL_FACT_BYTE_BUDGET {
                page.next = Some(consumed as u64);
                break;
            }
            bytes += size;
            consumed += 1;
            page.facts.push(fact);
        }
        if page.next.is_none() && consumed < total {
            page.next = Some(consumed as u64);
        }
        Ok(page)
    }
}

/// Rebuilds the derived `baka_memory_terms` FTS5 table from `baka_memories`.
pub struct RebuildMemoryTerms;

impl Statement for RebuildMemoryTerms {
    type Value = usize;
    type Output = usize;

    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        c.execute_batch("DELETE FROM baka_memory_terms;")?;
        let mut read = c.prepare_cached("SELECT id, content FROM baka_memories ORDER BY id ASC")?;
        let rows = read
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut count = 0usize;
        let mut insert =
            c.prepare_cached("INSERT INTO baka_memory_terms(id, tokens) VALUES (?1, ?2)")?;
        for (id, content) in rows {
            let tokens = index_tokens_string(&content);
            if !tokens.is_empty() {
                insert.execute(params![id, tokens])?;
                count += 1;
            }
        }
        Ok(Prepared {
            value: count,
            changed: true,
            notification: Notification::NONE,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::InvalidTransition(_))
    }
}
