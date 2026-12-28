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

//! Experimental opt-in Turso + AMAX (`ASTRSC07`) storage backend for Maka Agent Recall
//! and schemaless session trajectories (see apache/maka#8874).
//!
//! This backend is **double-gated** and **off by default**:
//! 1. Compile-time opt-in via `--features turso-amax` (not in `default`).
//! 2. Runtime opt-in via `MAKA_EXPERIMENTAL_TURSO_AMAX=1` when using
//!    [`HybridRecallStore::from_env`]; when unset, Maka stays 100% on stock SQLite
//!    and never opens or creates any AMAX sidecar files.
//!
//! Stores canonical recall records in a single `USING amax` table with:
//! - adaptive tiered columnar string compression (`warm` / `cold` Zstd-Dict),
//! - orthogonal `> 4 KiB` content-addressed spill (`.cas`),
//! - 3-tier pure-Rust `CodeCjk` inverted recall (`.inv` on `$.body`),
//! - leaf-level `BlockedBloom` (`$.session_id`, `$.turn_id`, `$.message_id`)
//!   and `SNARF` (`$.timestamp`) pruning before loading leaf headers,
//! - sub-millisecond incremental commits via Tier-0 WAL hot buffering or
//!   Turso MVCC logical logging.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use maka_agent_facts::{
    attachment::AttachmentRef,
    durable::{ContentRef, FactId, RunId},
    history::RowPosition,
    message::MessageOrigin,
};
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement as WriteStatement},
};
use rusqlite::Connection as SqliteConnection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use turso_core::storage::{AmaxStats, take_amax_stats};
use turso_core::{ConnectOpts, Connection, Database, PlatformIO, SessionRole, Statement, Value};
use turso_sqlite::SqliteDialect;

use crate::recall::{
    self, Batch, Context, ContextWindow, ExcludedTail, FieldSpan, Hit, Message, RecallStore, Role,
    SearchQuery,
};
use crate::session_catalog::Record;
use crate::session_history::HistoryCut;
use crate::store::invalid;

const TABLE_NAME: &str = "maka_recall_messages";
const ROUTING_TABLE_NAME: &str = "maka_amax_sessions";

/// Master runtime opt-in switch (off by default; set to `1`/`true`/`on`/`yes` to enable).
pub const EXPERIMENTAL_TURSO_AMAX_ENV: &str = "MAKA_EXPERIMENTAL_TURSO_AMAX";
/// Optional storage tier override when enabled (`warm` | `cold`, default `warm`).
pub const EXPERIMENTAL_TURSO_AMAX_MODE_ENV: &str = "MAKA_EXPERIMENTAL_TURSO_AMAX_MODE";
/// Optional journal mode override when enabled (`mvcc` | `wal`, default `mvcc`).
pub const EXPERIMENTAL_TURSO_AMAX_JOURNAL_ENV: &str = "MAKA_EXPERIMENTAL_TURSO_AMAX_JOURNAL";
/// Optional database file path override when enabled.
pub const EXPERIMENTAL_TURSO_AMAX_PATH_ENV: &str = "MAKA_EXPERIMENTAL_TURSO_AMAX_PATH";

/// Runtime configuration parsed from `MAKA_EXPERIMENTAL_TURSO_AMAX*` environment variables.
///
/// Defaults to `enabled = false` so builds compiled with `--features turso-amax` remain
/// completely on stock SQLite unless explicitly opted in at runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmaxEnvConfig {
    pub enabled: bool,
    pub store: AmaxStoreConfig,
    pub path_override: Option<PathBuf>,
}

impl Default for AmaxEnvConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            store: AmaxStoreConfig {
                journal: AmaxJournalMode::Mvcc,
                ..AmaxStoreConfig::default()
            },
            path_override: None,
        }
    }
}

impl AmaxEnvConfig {
    /// Read runtime experimental opt-in settings from the current process environment.
    pub fn from_env() -> Result<Self, StoreError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Deterministic parser for `MAKA_EXPERIMENTAL_TURSO_AMAX*` variables (fail-closed on typos).
    pub fn from_lookup<F>(lookup: F) -> Result<Self, StoreError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut cfg = Self::default();
        let enabled = match lookup(EXPERIMENTAL_TURSO_AMAX_ENV) {
            None => false,
            Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
                "" | "0" | "false" | "off" | "no" => false,
                "1" | "true" | "on" | "yes" => true,
                other => {
                    return Err(invalid(format!(
                        "invalid {EXPERIMENTAL_TURSO_AMAX_ENV} value '{other}' (expected 0/1/false/true/off/on)"
                    )));
                }
            },
        };
        cfg.enabled = enabled;
        if !enabled {
            return Ok(cfg);
        }
        if let Some(raw_mode) = lookup(EXPERIMENTAL_TURSO_AMAX_MODE_ENV) {
            let trimmed = raw_mode.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                cfg.store.tier = match trimmed.as_str() {
                    "warm" => AmaxTierMode::Warm,
                    "cold" => AmaxTierMode::Cold,
                    other => {
                        return Err(invalid(format!(
                            "invalid {EXPERIMENTAL_TURSO_AMAX_MODE_ENV} value '{other}' (expected warm|cold)"
                        )));
                    }
                };
            }
        }
        if let Some(raw_journal) = lookup(EXPERIMENTAL_TURSO_AMAX_JOURNAL_ENV) {
            let trimmed = raw_journal.trim().to_ascii_lowercase();
            if !trimmed.is_empty() {
                cfg.store.journal = match trimmed.as_str() {
                    "mvcc" => AmaxJournalMode::Mvcc,
                    "wal" | "wal_tier0" => AmaxJournalMode::WalTier0,
                    other => {
                        return Err(invalid(format!(
                            "invalid {EXPERIMENTAL_TURSO_AMAX_JOURNAL_ENV} value '{other}' (expected mvcc|wal)"
                        )));
                    }
                };
            }
        }
        if let Some(raw_path) = lookup(EXPERIMENTAL_TURSO_AMAX_PATH_ENV) {
            let trimmed = raw_path.trim();
            if !trimmed.is_empty() {
                cfg.path_override = Some(PathBuf::from(trimmed));
            }
        }
        Ok(cfg)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AmaxTierMode {
    #[default]
    Warm,
    Cold,
}

impl AmaxTierMode {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Warm => "warm",
            Self::Cold => "cold",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AmaxJournalMode {
    #[default]
    WalTier0,
    Mvcc,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmaxStoreConfig {
    pub tier: AmaxTierMode,
    pub journal: AmaxJournalMode,
    pub hot_bytes: usize,
    pub leaf_bytes: usize,
    pub spill_bytes: usize,
    pub compact_runs: usize,
    pub bg_flush: bool,
}

impl Default for AmaxStoreConfig {
    fn default() -> Self {
        Self {
            tier: AmaxTierMode::Warm,
            journal: AmaxJournalMode::WalTier0,
            hot_bytes: 1 << 20,
            leaf_bytes: 1 << 20,
            spill_bytes: 4096,
            compact_runs: 8,
            bg_flush: true,
        }
    }
}

/// Canonical schemaless JSON document stored per Recall message inside Turso AMAX.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AmaxRecallRecord {
    pub owner: String,
    pub session_id: String,
    pub sequence: u64,
    pub ordinal: u64,
    pub fact: FactId,
    pub message_id: String,
    pub run: RunId,
    pub turn_id: String,
    pub timestamp: u64,
    pub role: Role,
    pub internal: bool,
    pub transcript_visible: bool,
    pub body: String,
    pub attachments: Vec<AttachmentRef>,
    pub references: Vec<ContentRef>,
    pub fields: Vec<FieldSpan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<MessageOrigin>,
    /// Optional domain-specific metadata kept schemaless for unindexed ad-hoc queries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<serde_json::Value>,
}

impl AmaxRecallRecord {
    pub fn from_message(
        owner: impl Into<String>,
        session_id: impl Into<String>,
        internal: bool,
        transcript_visible: bool,
        message: &Message,
    ) -> Self {
        Self {
            owner: owner.into(),
            session_id: session_id.into(),
            sequence: message.position.source_sequence,
            ordinal: message.position.item_index,
            fact: message.fact,
            message_id: message.message_id.clone(),
            run: message.run,
            turn_id: message.turn_id.clone(),
            timestamp: message.timestamp,
            role: message.role,
            internal,
            transcript_visible,
            body: message.body.clone(),
            attachments: message.attachments.clone(),
            references: message.references.clone(),
            fields: message.fields.clone(),
            origin: message.origin.clone(),
            extra: None,
        }
    }

    pub fn to_message(&self) -> Message {
        Message {
            fact: self.fact,
            message_id: self.message_id.clone(),
            position: RowPosition {
                source_sequence: self.sequence,
                item_index: self.ordinal,
            },
            run: self.run,
            turn_id: self.turn_id.clone(),
            timestamp: self.timestamp,
            role: self.role,
            body: self.body.clone(),
            attachments: self.attachments.clone(),
            references: self.references.clone(),
            fields: self.fields.clone(),
            origin: self.origin.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AmaxRecallHit {
    pub session_id: String,
    pub message: Message,
    pub score: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AmaxFootprint {
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub amax_bytes: u64,
    pub cas_bytes: u64,
    pub inv_bytes: u64,
    pub flt_bytes: u64,
    pub total_bytes: u64,
}

/// Embedded Turso + AMAX store for Maka Recall messages and schemaless agent turns.
pub struct AmaxRecallStore {
    path: PathBuf,
    config: AmaxStoreConfig,
    conn: std::sync::Mutex<Arc<Connection>>,
}

fn map_turso(err: impl std::fmt::Display) -> StoreError {
    invalid(format!("turso-amax: {err}"))
}

fn session_key(owner: &str, session_id: &str) -> i64 {
    let mut hasher = Sha256::new();
    hasher.update(owner.as_bytes());
    hasher.update([0]);
    hasher.update(session_id.as_bytes());
    let digest = hasher.finalize();
    let raw = u64::from_be_bytes(digest[..8].try_into().expect("sha256 has 32 bytes"));
    // Keep positive 63-bit ascending integer key for AMAX composite primary key.
    (raw & 0x7fff_ffff_ffff_ffff) as i64
}

fn msg_key(sequence: u64, ordinal: u64) -> Result<i64, StoreError> {
    if sequence > (1u64 << 46) || ordinal > 0xffff {
        return Err(invalid("recall position exceeds AMAX composite key range"));
    }
    Ok(((sequence << 16) | ordinal) as i64)
}

fn bind_values(stmt: &mut Statement, values: Vec<Value>) -> Result<(), StoreError> {
    for (i, value) in values.into_iter().enumerate() {
        let index = NonZero::new(i + 1).ok_or_else(|| invalid("invalid parameter index"))?;
        stmt.bind_at(index, value).map_err(map_turso)?;
    }
    Ok(())
}

fn query_rows(
    conn: &Arc<Connection>,
    sql: &str,
    values: Vec<Value>,
) -> Result<Vec<Vec<Value>>, StoreError> {
    let mut stmt = conn.prepare(sql).map_err(map_turso)?;
    bind_values(&mut stmt, values)?;
    stmt.run_collect_rows().map_err(map_turso)
}

fn begin_sql(mode: AmaxJournalMode) -> &'static str {
    match mode {
        AmaxJournalMode::WalTier0 => "BEGIN",
        AmaxJournalMode::Mvcc => "BEGIN CONCURRENT",
    }
}

fn validate_json_path(path: &str) -> Result<(), StoreError> {
    let valid = path.strip_prefix("$.").is_some_and(|rest| {
        !rest.is_empty()
            && rest.split('.').all(|seg| {
                !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
    });
    if !valid {
        return Err(invalid("invalid AMAX JSON path"));
    }
    Ok(())
}

fn fold_term(s: &str) -> String {
    use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    if is_nfc_quick(s.chars()) == IsNormalized::Yes {
        return s.to_lowercase();
    }
    s.nfc().collect::<String>().to_lowercase()
}

/// Find the byte offset of `folded_needle` inside `haystack` under Unicode NFC + lowercase folding,
/// using a zero-allocation byte scan when both strings are pure ASCII.
fn find_folded_byte(haystack: &str, folded_needle: &str) -> Option<usize> {
    if folded_needle.is_empty() {
        return Some(0);
    }
    if haystack.is_ascii() && folded_needle.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = folded_needle.as_bytes();
        if nb.len() > hb.len() {
            return None;
        }
        let first = nb[0];
        let limit = hb.len() - nb.len();
        let mut i = 0;
        while i <= limit {
            if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    fold_term(haystack).find(folded_needle)
}

fn count_ascii_ci(haystack: &[u8], lower_needle: &[u8]) -> usize {
    if lower_needle.is_empty() || lower_needle.len() > haystack.len() {
        return 0;
    }
    let first = lower_needle[0];
    let limit = haystack.len() - lower_needle.len();
    let mut count = 0;
    let mut i = 0;
    while i <= limit {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i..i + lower_needle.len()].eq_ignore_ascii_case(lower_needle)
        {
            count += 1;
            i += lower_needle.len();
        } else {
            i += 1;
        }
    }
    count
}

fn count_approx_tokens(body: &str) -> usize {
    let mut tokens = 0usize;
    let mut in_ascii_word = false;
    for ch in body.chars() {
        if ch.is_ascii_alphanumeric() {
            if !in_ascii_word {
                tokens += 1;
                in_ascii_word = true;
            }
        } else {
            in_ascii_word = false;
            if !ch.is_ascii() && !ch.is_whitespace() {
                tokens += 1;
            }
        }
    }
    tokens.max(1)
}

/// Verify exact substring match for all `folded_terms` and compute BM25 saturation score
/// in one pass without re-parsing JSON inside SQL.
///
/// Rejects non-matching candidates BEFORE doing any token counting so false-positive
/// token-AND candidates (e.g. `cargo` + `incremental` matching separately for `cargo_incremental`)
/// pay zero scoring overhead.
fn verify_and_score_body(body: &str, folded_terms: &[String]) -> Option<f64> {
    if body.is_ascii() && folded_terms.iter().all(|t| t.is_ascii()) {
        let hb = body.as_bytes();
        let mut counts = Vec::with_capacity(folded_terms.len());
        for term in folded_terms {
            let tf = count_ascii_ci(hb, term.as_bytes());
            if tf == 0 {
                return None;
            }
            counts.push(tf);
        }
        // Fast length proxy (~5 bytes/token for English/code) avoids a second full scan of large tool outputs.
        let approx_len = (hb.len() / 5).max(1) as f64;
        let norm = 1.2 * (0.25 + 0.75 * approx_len / 128.0);
        let score = counts
            .into_iter()
            .map(|tf| {
                let n = tf as f64;
                2.2 * n / (n + norm)
            })
            .sum();
        return Some(score);
    }
    let folded_body = fold_term(body);
    let mut counts = Vec::with_capacity(folded_terms.len());
    for term in folded_terms {
        let tf = folded_body.matches(term.as_str()).count();
        if tf == 0 {
            return None;
        }
        counts.push(tf);
    }
    let approx_len = count_approx_tokens(&folded_body) as f64;
    let norm = 1.2 * (0.25 + 0.75 * approx_len / 128.0);
    let score = counts
        .into_iter()
        .map(|tf| {
            let n = tf as f64;
            2.2 * n / (n + norm)
        })
        .sum();
    Some(score)
}

fn fetch_docs_by_rowids(
    conn: &Arc<Connection>,
    id_rows: &[Vec<Value>],
) -> Result<Vec<Value>, StoreError> {
    if id_rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut raw_docs = Vec::with_capacity(id_rows.len());
    let mut fetch = conn
        .prepare(format!("SELECT doc FROM {TABLE_NAME} WHERE rowid = ?1"))
        .map_err(map_turso)?;
    for id_row in id_rows {
        let Some(rowid) = id_row.first().and_then(Value::as_int) else {
            continue;
        };
        bind_values(&mut fetch, vec![Value::from_i64(rowid)])?;
        let fetched = fetch.run_collect_rows().map_err(map_turso)?;
        fetch.reset().map_err(map_turso)?;
        if let Some(cell) = fetched.first().and_then(|r| r.first()) {
            raw_docs.push(cell.clone());
        }
    }
    Ok(raw_docs)
}

fn parse_sorted_record_cells(cells: Vec<Value>) -> Result<Vec<AmaxRecallRecord>, StoreError> {
    let mut out = Vec::with_capacity(cells.len());
    for cell in &cells {
        out.push(parse_record_row(cell)?);
    }
    out.sort_by(|a, b| {
        a.session_id
            .cmp(&b.session_id)
            .then_with(|| a.sequence.cmp(&b.sequence))
            .then_with(|| a.ordinal.cmp(&b.ordinal))
    });
    Ok(out)
}

fn parse_sorted_record_rows(rows: Vec<Vec<Value>>) -> Result<Vec<AmaxRecallRecord>, StoreError> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(cell) = row.first() {
            out.push(parse_record_row(cell)?);
        }
    }
    out.sort_by(|a, b| {
        a.session_id
            .cmp(&b.session_id)
            .then_with(|| a.sequence.cmp(&b.sequence))
            .then_with(|| a.ordinal.cmp(&b.ordinal))
    });
    Ok(out)
}

fn parse_record_row(value: &Value) -> Result<AmaxRecallRecord, StoreError> {
    let text = value
        .to_text()
        .ok_or_else(|| invalid("expected JSON text in AMAX record"))?;
    Ok(serde_json::from_str(text)?)
}

impl AmaxRecallStore {
    /// Open or create a Turso + AMAX Recall database at `path`.
    pub fn open(path: impl AsRef<Path>, config: AmaxStoreConfig) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(map_turso)?;
        }
        let path_str = path
            .to_str()
            .ok_or_else(|| invalid("AMAX database path must be valid UTF-8"))?;
        let io = Arc::new(PlatformIO::new().map_err(map_turso)?);
        let db = Database::open_file(io, path_str, Arc::new(SqliteDialect)).map_err(map_turso)?;
        let conn = db
            .connect(ConnectOpts::new(SessionRole::Superuser))
            .map_err(map_turso)?;

        let journal_pragma = match config.journal {
            AmaxJournalMode::WalTier0 => "PRAGMA journal_mode = wal",
            AmaxJournalMode::Mvcc => "PRAGMA journal_mode = mvcc",
        };
        conn.execute(journal_pragma).map_err(map_turso)?;
        conn.execute("PRAGMA cache_size = -16384")
            .map_err(map_turso)?;

        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {TABLE_NAME} (
                session_key INTEGER NOT NULL,
                msg_key INTEGER NOT NULL,
                doc TEXT NOT NULL,
                PRIMARY KEY (session_key, msg_key)
            ) USING amax WITH (
                mode = '{}',
                inv_paths = '$.body',
                inv_tokenizer = 'code_cjk',
                flt_bloom = '$.session_id,$.turn_id,$.message_id',
                flt_snarf = '$.timestamp',
                hot_bytes = {},
                leaf_bytes = {},
                spill_bytes = {},
                compact_runs = {},
                bg_flush = {}
            )",
            config.tier.as_sql(),
            config.hot_bytes,
            config.leaf_bytes,
            config.spill_bytes,
            config.compact_runs.max(2),
            usize::from(config.bg_flush),
        );
        conn.execute(ddl).map_err(map_turso)?;
        let routing_ddl = format!(
            "CREATE TABLE IF NOT EXISTS {ROUTING_TABLE_NAME} (
                owner TEXT NOT NULL,
                session_id TEXT NOT NULL,
                migrated_from_sqlite INTEGER NOT NULL DEFAULT 0,
                registered_at_ms INTEGER NOT NULL,
                PRIMARY KEY (owner, session_id)
            )"
        );
        conn.execute(routing_ddl).map_err(map_turso)?;

        Ok(Self {
            path,
            config,
            conn: std::sync::Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Arc<Connection>> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn config(&self) -> &AmaxStoreConfig {
        &self.config
    }

    /// Upsert a batch of canonical Recall records in a single atomic transaction.
    pub fn upsert_records(&self, records: &[AmaxRecallRecord]) -> Result<usize, StoreError> {
        if records.is_empty() {
            return Ok(0);
        }
        let conn = self.lock_conn();
        conn.execute(begin_sql(self.config.journal))
            .map_err(map_turso)?;
        let result = (|| -> Result<usize, StoreError> {
            let mut stmt = conn
                .prepare(format!(
                    "INSERT OR REPLACE INTO {TABLE_NAME} (session_key, msg_key, doc) VALUES (?1, ?2, ?3)"
                ))
                .map_err(map_turso)?;
            for record in records {
                let s_key = session_key(&record.owner, &record.session_id);
                let m_key = msg_key(record.sequence, record.ordinal)?;
                let json = serde_json::to_string(record)?;
                bind_values(
                    &mut stmt,
                    vec![
                        Value::from_i64(s_key),
                        Value::from_i64(m_key),
                        Value::build_text(json),
                    ],
                )?;
                stmt.run_collect_rows().map_err(map_turso)?;
                stmt.reset().map_err(map_turso)?;
            }
            Ok(records.len())
        })();
        match result {
            Ok(count) => {
                conn.execute("COMMIT").map_err(map_turso)?;
                Ok(count)
            }
            Err(err) => {
                let _ = conn.execute("ROLLBACK");
                Err(err)
            }
        }
    }

    /// Upsert a single Maka `recall::Message`.
    pub fn upsert_message(
        &self,
        owner: &str,
        session_id: &str,
        internal: bool,
        transcript_visible: bool,
        message: &Message,
    ) -> Result<(), StoreError> {
        let record = AmaxRecallRecord::from_message(
            owner,
            session_id,
            internal,
            transcript_visible,
            message,
        );
        self.upsert_records(&[record])?;
        Ok(())
    }

    /// Delete all mirrored Recall messages belonging to `(owner, session_id)`.
    pub fn delete_session(&self, owner: &str, session_id: &str) -> Result<usize, StoreError> {
        let conn = self.lock_conn();
        let s_key = session_key(owner, session_id);
        let existing = query_rows(
            &conn,
            &format!(
                "SELECT COUNT(*) FROM {TABLE_NAME} WHERE session_key = ?1 AND doc->>'$.session_id' = ?2"
            ),
            vec![
                Value::from_i64(s_key),
                Value::build_text(session_id.to_owned()),
            ],
        )?;
        let count = existing
            .first()
            .and_then(|r| r.first())
            .and_then(Value::as_int)
            .unwrap_or(0) as usize;
        if count == 0 {
            return Ok(0);
        }
        conn.execute(begin_sql(self.config.journal))
            .map_err(map_turso)?;
        let res = query_rows(
            &conn,
            &format!(
                "DELETE FROM {TABLE_NAME} WHERE session_key = ?1 AND doc->>'$.session_id' = ?2"
            ),
            vec![
                Value::from_i64(s_key),
                Value::build_text(session_id.to_owned()),
            ],
        );
        match res {
            Ok(_) => {
                conn.execute("COMMIT").map_err(map_turso)?;
                Ok(count)
            }
            Err(err) => {
                let _ = conn.execute("ROLLBACK");
                Err(err)
            }
        }
    }

    /// Mirror all decoded `agent_recall_messages` from a live Maka SQLite `Connection`.
    pub fn mirror_from_sqlite_conn(&self, conn: &SqliteConnection) -> Result<usize, StoreError> {
        let rows = recall::query::export_all_messages(conn)?;
        let records: Vec<_> = rows
            .iter()
            .map(|row| {
                AmaxRecallRecord::from_message(
                    row.owner.as_str(),
                    row.session.as_str(),
                    row.internal,
                    row.transcript_visible,
                    &row.message,
                )
            })
            .collect();
        self.upsert_records(&records)
    }

    /// Mirror all decoded `agent_recall_messages` from a live Maka `DataWriter`.
    pub async fn mirror_from_data_writer(&self, data: &DataWriter) -> Result<usize, StoreError> {
        struct ExportAllRecall;
        impl Query for ExportAllRecall {
            type Output = Vec<AmaxRecallRecord>;
            fn execute(self, c: &SqliteConnection) -> Result<Self::Output, StoreError> {
                let rows = recall::query::export_all_messages(c)?;
                Ok(rows
                    .into_iter()
                    .map(|row| {
                        AmaxRecallRecord::from_message(
                            row.owner,
                            row.session,
                            row.internal,
                            row.transcript_visible,
                            &row.message,
                        )
                    })
                    .collect())
            }
        }
        let records = data.query(ExportAllRecall).await?;
        self.upsert_records(&records)
    }

    /// Execute a Maka `SearchQuery` using Turso AMAX's 3-tier `CodeCjk` inverted index
    /// and residual exact-semantics verification.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<AmaxRecallHit>, StoreError> {
        if query.terms.is_empty()
            || query.limit == Some(0)
            || query.since.zip(query.until).is_some_and(|(a, b)| a > b)
        {
            return Err(invalid("invalid Recall query"));
        }
        let mut folded_terms = Vec::with_capacity(query.terms.len());
        for term in &query.terms {
            let trimmed = term.trim();
            if trimmed.is_empty() || trimmed.contains('\0') {
                return Err(invalid("empty Recall term"));
            }
            let folded = fold_term(trimmed);
            if !folded_terms.contains(&folded) {
                folded_terms.push(folded);
            }
        }
        let combined_terms = folded_terms.join(" ");

        // Two-stage fast path exploiting Turso's `Insn::AmaxGroups` + point-seek cursor:
        // 1. `SELECT rowid ...` triggers `Insn::AmaxGroups`, which runs the 3-tier `.inv`
        //    inverted index (and `.flt` BlockedBloom + columnar `session_id` filter when scoped)
        //    WITHOUT entering the VDBE table scan or evaluating scalar `amax_match` per row.
        // 2. `SELECT doc WHERE rowid = ?1` sets `point = true` in `AmaxTableCursor`, assembling
        //    ONLY each matched row (instead of a 256-row leaf window) while skipping SQL
        //    `amax_score`'s duplicate JSON parse & tokenization (scored in one pass in Rust).
        let conn = self.lock_conn();
        let id_rows = if let Some(target_session) = &query.session_id {
            query_rows(
                &conn,
                &format!(
                    "SELECT rowid FROM {TABLE_NAME} WHERE amax_match(doc, '$.body', ?1) AND doc->>'$.session_id' = ?2"
                ),
                vec![
                    Value::build_text(combined_terms),
                    Value::build_text(target_session.clone()),
                ],
            )?
        } else {
            query_rows(
                &conn,
                &format!("SELECT rowid FROM {TABLE_NAME} WHERE amax_match(doc, '$.body', ?1)"),
                vec![Value::build_text(combined_terms)],
            )?
        };
        if id_rows.is_empty() {
            return Ok(Vec::new());
        }
        let raw_docs = fetch_docs_by_rowids(&conn, &id_rows)?;
        drop(conn);

        let mut hits = Vec::with_capacity(raw_docs.len());
        for cell in &raw_docs {
            let record = parse_record_row(cell)?;
            if record.internal {
                continue;
            }
            if query.transcript_only && !record.transcript_visible {
                continue;
            }
            if let Some(target_session) = &query.session_id
                && &record.session_id != target_session
            {
                continue;
            }
            if let Some(since) = query.since
                && record.timestamp < since
            {
                continue;
            }
            if let Some(until) = query.until
                && record.timestamp > until
            {
                continue;
            }
            if let Some(tool_before) = query.tool_before
                && record.timestamp >= tool_before
            {
                continue;
            }
            if let Some(excluded) = &query.exclude
                && record.session_id == excluded.session_id
                && record.turn_id == excluded.turn_id
                && record.sequence > excluded.covered_through
            {
                continue;
            }
            let Some(score) = verify_and_score_body(&record.body, &folded_terms) else {
                continue;
            };
            hits.push(AmaxRecallHit {
                session_id: record.session_id.clone(),
                message: record.to_message(),
                score,
            });
        }

        // Order deterministically: newest timestamp first, then higher BM25 score, then session/position.
        hits.sort_by(|a, b| {
            b.message
                .timestamp
                .cmp(&a.message.timestamp)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.session_id.cmp(&b.session_id))
                .then_with(|| a.message.position.cmp(&b.message.position))
        });
        if let Some(limit) = query.limit {
            hits.truncate(limit);
        }
        Ok(hits)
    }

    /// Session-scoped point lookup backed by `.flt` `BlockedBloom` leaf pruning (single query).
    pub fn find_by_session(&self, session_id: &str) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        let conn = self.lock_conn();
        let rows = query_rows(
            &conn,
            &format!("SELECT doc FROM {TABLE_NAME} WHERE doc->>'$.session_id' = ?1"),
            vec![Value::build_text(session_id.to_owned())],
        )?;
        drop(conn);
        parse_sorted_record_rows(rows)
    }

    /// Time-window range lookup backed by `.flt` `SNARF` integer range leaf pruning (single query).
    pub fn find_in_time_range(
        &self,
        since_ms: u64,
        until_ms: u64,
    ) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        let lo = i64::try_from(since_ms).map_err(|_| invalid("since_ms exceeds i64"))?;
        let hi = i64::try_from(until_ms).map_err(|_| invalid("until_ms exceeds i64"))?;
        let conn = self.lock_conn();
        let rows = query_rows(
            &conn,
            &format!("SELECT doc FROM {TABLE_NAME} WHERE doc->>'$.timestamp' BETWEEN ?1 AND ?2"),
            vec![Value::from_i64(lo), Value::from_i64(hi)],
        )?;
        drop(conn);
        parse_sorted_record_rows(rows)
    }

    /// Hybrid vectorized `GROUP BY doc->>'$.role'` (optionally filtered by `amax_match`).
    pub fn role_counts(&self, term: Option<&str>) -> Result<BTreeMap<String, u64>, StoreError> {
        let (sql, args) = match term {
            Some(t) => (
                format!(
                    "SELECT doc->>'$.role', COUNT(*) FROM {TABLE_NAME} WHERE amax_match(doc, '$.body', ?1) GROUP BY 1"
                ),
                vec![Value::build_text(fold_term(t.trim()))],
            ),
            None => (
                format!("SELECT doc->>'$.role', COUNT(*) FROM {TABLE_NAME} GROUP BY 1"),
                Vec::new(),
            ),
        };
        let conn = self.lock_conn();
        let rows = query_rows(&conn, &sql, args)?;
        let mut counts = BTreeMap::new();
        for row in rows {
            if let (Some(role), Some(n)) = (
                row.first().and_then(Value::to_text),
                row.get(1).and_then(Value::as_int),
            ) {
                counts.insert(role.to_owned(), n.max(0) as u64);
            }
        }
        Ok(counts)
    }

    /// Ad-hoc query on any unindexed JSON path (e.g. `$.extra.effort`) without schema migrations.
    pub fn query_unindexed_json_path(
        &self,
        json_path: &str,
        equals: &str,
    ) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        validate_json_path(json_path)?;
        let conn = self.lock_conn();
        let id_rows = query_rows(
            &conn,
            &format!("SELECT rowid FROM {TABLE_NAME} WHERE doc->>'{json_path}' = ?1"),
            vec![Value::build_text(equals.to_owned())],
        )?;
        let docs = fetch_docs_by_rowids(&conn, &id_rows)?;
        drop(conn);
        parse_sorted_record_cells(docs)
    }

    /// Seal committed Tier-0 WAL hot batches into an immutable `.amax` + `.inv` + `.flt` run.
    pub fn flush(&self) -> Result<(), StoreError> {
        let conn = self.lock_conn();
        conn.execute(format!("PRAGMA amax_flush('{TABLE_NAME}')"))
            .map_err(map_turso)?;
        Ok(())
    }

    /// Compact all immutable runs and hot batches into a single compressed run.
    pub fn compact(&self) -> Result<(), StoreError> {
        let conn = self.lock_conn();
        conn.execute(format!("PRAGMA amax_compact('{TABLE_NAME}')"))
            .map_err(map_turso)?;
        Ok(())
    }

    /// Seal pending hot batches and truncate WAL / checkpoint MVCC log.
    pub fn checkpoint_truncate(&self) -> Result<(), StoreError> {
        let conn = self.lock_conn();
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
            .map_err(map_turso)?;
        Ok(())
    }

    /// Measure exact on-disk footprint broken down across DB, WAL/MVCC log, `.amax`, `.cas`, `.inv`, `.flt`.
    pub fn footprint(&self) -> Result<AmaxFootprint, StoreError> {
        let mut fp = AmaxFootprint {
            db_bytes: fs::metadata(&self.path).map_or(0, |m| m.len()),
            ..AmaxFootprint::default()
        };
        for suffix in ["-wal", "-log"] {
            let p = PathBuf::from(format!("{}{suffix}", self.path.display()));
            fp.wal_bytes += fs::metadata(p).map_or(0, |m| m.len());
        }
        let sidecar_dir = PathBuf::from(format!("{}.amax", self.path.display()));
        if sidecar_dir.is_dir() {
            accumulate_sidecars(&sidecar_dir, &mut fp)?;
        }
        fp.total_bytes =
            fp.db_bytes + fp.wal_bytes + fp.amax_bytes + fp.cas_bytes + fp.inv_bytes + fp.flt_bytes;
        Ok(fp)
    }

    /// Take and reset thread-local Turso AMAX execution statistics (`.inv` tier hits, `.flt` pruning).
    pub fn take_stats() -> AmaxStats {
        take_amax_stats()
    }

    /// Register `(owner, session_id)` as owned by Turso AMAX in the lightweight routing registry.
    pub fn register_session(
        &self,
        owner: &str,
        session_id: &str,
        migrated_from_sqlite: bool,
        registered_at_ms: u64,
    ) -> Result<(), StoreError> {
        let ts =
            i64::try_from(registered_at_ms).map_err(|_| invalid("registered_at_ms exceeds i64"))?;
        let conn = self.lock_conn();
        conn.execute(begin_sql(self.config.journal))
            .map_err(map_turso)?;
        let res = query_rows(
            &conn,
            &format!(
                "INSERT OR REPLACE INTO {ROUTING_TABLE_NAME}
                 (owner, session_id, migrated_from_sqlite, registered_at_ms)
                 VALUES (?1, ?2, ?3, ?4)"
            ),
            vec![
                Value::build_text(owner.to_owned()),
                Value::build_text(session_id.to_owned()),
                Value::from_i64(i64::from(migrated_from_sqlite)),
                Value::from_i64(ts),
            ],
        );
        match res {
            Ok(_) => {
                conn.execute("COMMIT").map_err(map_turso)?;
                Ok(())
            }
            Err(err) => {
                let _ = conn.execute("ROLLBACK");
                Err(err)
            }
        }
    }

    /// Remove `(owner, session_id)` from the AMAX routing registry (e.g. during rollback to SQLite).
    pub fn unregister_session(&self, owner: &str, session_id: &str) -> Result<bool, StoreError> {
        let conn = self.lock_conn();
        let existing = query_rows(
            &conn,
            &format!(
                "SELECT 1 FROM {ROUTING_TABLE_NAME} WHERE owner = ?1 AND session_id = ?2 LIMIT 1"
            ),
            vec![
                Value::build_text(owner.to_owned()),
                Value::build_text(session_id.to_owned()),
            ],
        )?;
        if existing.is_empty() {
            return Ok(false);
        }
        conn.execute(begin_sql(self.config.journal))
            .map_err(map_turso)?;
        let res = query_rows(
            &conn,
            &format!("DELETE FROM {ROUTING_TABLE_NAME} WHERE owner = ?1 AND session_id = ?2"),
            vec![
                Value::build_text(owner.to_owned()),
                Value::build_text(session_id.to_owned()),
            ],
        );
        match res {
            Ok(_) => {
                conn.execute("COMMIT").map_err(map_turso)?;
                Ok(true)
            }
            Err(err) => {
                let _ = conn.execute("ROLLBACK");
                Err(err)
            }
        }
    }

    /// Check whether `(owner, session_id)` is currently routed to Turso AMAX.
    pub fn is_session_registered(&self, owner: &str, session_id: &str) -> Result<bool, StoreError> {
        let conn = self.lock_conn();
        let rows = query_rows(
            &conn,
            &format!(
                "SELECT 1 FROM {ROUTING_TABLE_NAME} WHERE owner = ?1 AND session_id = ?2 LIMIT 1"
            ),
            vec![
                Value::build_text(owner.to_owned()),
                Value::build_text(session_id.to_owned()),
            ],
        )?;
        Ok(!rows.is_empty())
    }

    /// List all session IDs routed to Turso AMAX for `owner`.
    pub fn registered_sessions(&self, owner: &str) -> Result<BTreeSet<String>, StoreError> {
        let conn = self.lock_conn();
        let rows = query_rows(
            &conn,
            &format!(
                "SELECT session_id FROM {ROUTING_TABLE_NAME} WHERE owner = ?1 ORDER BY session_id"
            ),
            vec![Value::build_text(owner.to_owned())],
        )?;
        Ok(rows
            .into_iter()
            .filter_map(|r| r.first().and_then(Value::to_text).map(str::to_owned))
            .collect())
    }

    fn load_visible_session_records(
        &self,
        owner: &str,
        session_id: &str,
        exclude: Option<&ExcludedTail>,
    ) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        let conn = self.lock_conn();
        let s_key = session_key(owner, session_id);
        let rows = query_rows(
            &conn,
            &format!("SELECT doc FROM {TABLE_NAME} WHERE session_key = ?1 ORDER BY msg_key"),
            vec![Value::from_i64(s_key)],
        )?;
        drop(conn);
        let mut visible = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(cell) = row.first() else {
                continue;
            };
            let record = parse_record_row(cell)?;
            if record.owner != owner || record.session_id != session_id || record.internal {
                continue;
            }
            if let Some(ex) = exclude
                && record.session_id == ex.session_id
                && record.turn_id == ex.turn_id
                && record.sequence > ex.covered_through
            {
                continue;
            }
            visible.push(record);
        }
        visible.sort_by_key(|r| (r.sequence, r.ordinal));
        Ok(visible)
    }

    /// Fetch the ordered `before`/`after` context window around `anchor_message_id` inside one session.
    pub fn context_window(
        &self,
        owner: &str,
        session_id: &str,
        anchor_message_id: &str,
        before: usize,
        after: usize,
        exclude: Option<&ExcludedTail>,
    ) -> Result<AmaxContextWindow, StoreError> {
        let visible = self.load_visible_session_records(owner, session_id, exclude)?;
        let Some(anchor_idx) = visible
            .iter()
            .position(|r| r.message_id == anchor_message_id)
        else {
            return Err(invalid(
                "Recall anchor not found in Turso AMAX session store",
            ));
        };
        Ok(slice_context_window(&visible, anchor_idx, before, after))
    }
}

/// Ordered neighbor window returned by [`AmaxRecallStore::context_window`].
#[derive(Clone, Debug)]
pub struct AmaxContextWindow {
    pub anchor: Message,
    pub messages: Vec<Message>,
    pub has_more_before: bool,
    pub has_more_after: bool,
}

/// Active storage backend selected for a given session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecallRoute {
    /// Existing legacy session served verbatim by Maka's stock SQLite `RecallStore`.
    LegacySqlite,
    /// New or migrated session served by Turso AMAX (`USING amax`).
    TursoAmax,
}

/// Dual-engine Recall router enabling zero-migration compatibility:
/// - **Experimental opt-in**: [`HybridRecallStore::from_env`] keeps AMAX disabled unless
///   `MAKA_EXPERIMENTAL_TURSO_AMAX=1` is explicitly set (zero sidecar files created when off).
/// - **Legacy sessions** stay on stock SQLite [`RecallStore`] untouched.
/// - **New sessions** (and explicitly migrated sessions) route to [`AmaxRecallStore`].
/// - **Cross-session `search()`** transparently queries both engines, deduplicates by
///   `(session_id, message_id)`, attaches canonical `session_catalog::Record` / `HistoryCut`
///   metadata and `before`/`after` context windows, and returns a unified [`recall::Batch`].
/// - **Lossless rollback**: because `agent_facts` remains the sole authoritative source of
///   truth, any AMAX session can be rolled back to SQLite via `RecallStore::rebuild`.
#[derive(Clone)]
pub struct HybridRecallStore {
    legacy: RecallStore,
    amax: Option<Arc<AmaxRecallStore>>,
    owner_key: String,
}

struct PruneSessionDerivedRecall {
    owner: String,
    session: String,
}

impl WriteStatement for PruneSessionDerivedRecall {
    type Value = usize;
    type Output = usize;

    fn execute(&self, c: &SqliteConnection) -> Result<Prepared<usize>, StoreError> {
        let deleted = recall::query::prune_session_derived_recall(c, &self.owner, &self.session)?;
        Ok(Prepared {
            value: deleted,
            changed: deleted > 0,
            notification: Notification::METADATA.with_sessions([self.session.clone()]),
        })
    }

    fn committed(value: usize) -> usize {
        value
    }

    fn isolated_rejection(e: &StoreError) -> bool {
        matches!(
            e,
            StoreError::InvalidTransition(_) | StoreError::EventConflict | StoreError::Json(_)
        )
    }
}

impl HybridRecallStore {
    /// Construct a legacy-only router that keeps all sessions on stock SQLite without
    /// opening or creating any Turso AMAX database files.
    pub fn legacy_only(legacy: RecallStore) -> Result<Self, StoreError> {
        let owner_key = legacy.owner_key()?;
        Ok(Self {
            legacy,
            amax: None,
            owner_key,
        })
    }

    /// Construct a hybrid router explicitly backed by an opened [`AmaxRecallStore`].
    pub fn new(legacy: RecallStore, amax: Arc<AmaxRecallStore>) -> Result<Self, StoreError> {
        let owner_key = legacy.owner_key()?;
        Ok(Self {
            legacy,
            amax: Some(amax),
            owner_key,
        })
    }

    /// Construct a hybrid router gated by `MAKA_EXPERIMENTAL_TURSO_AMAX*` environment variables.
    ///
    /// When `MAKA_EXPERIMENTAL_TURSO_AMAX` is unset or false, this returns a legacy-only router
    /// and never opens or creates `default_amax_path`.
    pub fn from_env(
        legacy: RecallStore,
        default_amax_path: impl AsRef<Path>,
    ) -> Result<Self, StoreError> {
        let env_cfg = AmaxEnvConfig::from_env()?;
        Self::from_env_config(legacy, default_amax_path, env_cfg)
    }

    /// Construct a hybrid router from a pre-parsed [`AmaxEnvConfig`].
    pub fn from_env_config(
        legacy: RecallStore,
        default_amax_path: impl AsRef<Path>,
        env_cfg: AmaxEnvConfig,
    ) -> Result<Self, StoreError> {
        if !env_cfg.enabled {
            return Self::legacy_only(legacy);
        }
        let path = env_cfg
            .path_override
            .unwrap_or_else(|| default_amax_path.as_ref().to_path_buf());
        let amax = AmaxRecallStore::open(path, env_cfg.store)?;
        Self::new(legacy, Arc::new(amax))
    }

    /// Returns `true` when the experimental Turso AMAX backend is active for this router.
    pub fn is_amax_enabled(&self) -> bool {
        self.amax.is_some()
    }

    pub fn legacy(&self) -> &RecallStore {
        &self.legacy
    }

    pub fn amax(&self) -> Option<&Arc<AmaxRecallStore>> {
        self.amax.as_ref()
    }

    fn require_amax(&self) -> Result<&Arc<AmaxRecallStore>, StoreError> {
        self.amax.as_ref().ok_or_else(|| {
            invalid(format!(
                "experimental Turso AMAX backend is disabled; set {EXPERIMENTAL_TURSO_AMAX_ENV}=1 to enable"
            ))
        })
    }

    /// Return which backend currently serves `session_id`.
    pub fn route_for(&self, session_id: &str) -> Result<RecallRoute, StoreError> {
        self.legacy.validate_session(session_id)?;
        let Some(amax) = &self.amax else {
            return Ok(RecallRoute::LegacySqlite);
        };
        if amax.is_session_registered(&self.owner_key, session_id)? {
            Ok(RecallRoute::TursoAmax)
        } else {
            Ok(RecallRoute::LegacySqlite)
        }
    }

    /// Route a newly created session to Turso AMAX without writing heavy SQLite recall rows.
    pub fn enable_session_on_amax(&self, session_id: &str, now_ms: u64) -> Result<(), StoreError> {
        self.legacy.validate_session(session_id)?;
        self.require_amax()?
            .register_session(&self.owner_key, session_id, false, now_ms)
    }

    /// Register a new session on Turso AMAX and ingest its Recall records atomically.
    pub fn ingest_session_messages(
        &self,
        session_id: &str,
        records: &[AmaxRecallRecord],
        now_ms: u64,
    ) -> Result<usize, StoreError> {
        self.legacy.validate_session(session_id)?;
        let amax = self.require_amax()?;
        let normalized: Vec<_> = records
            .iter()
            .cloned()
            .map(|mut rec| {
                rec.owner = self.owner_key.clone();
                rec.session_id = session_id.to_owned();
                rec
            })
            .collect();
        let count = amax.upsert_records(&normalized)?;
        amax.register_session(&self.owner_key, session_id, false, now_ms)?;
        Ok(count)
    }

    /// Gradually migrate one legacy SQLite session into Turso AMAX.
    ///
    /// When `prune_sqlite_recall` is `true`, heavy derived SQLite rows (`agent_recall_messages`,
    /// FTS5 postings via delete triggers, `agent_recall_blocks`, external segments) are deleted
    /// while `agent_facts`, `agent_session_history`, and the tiny `agent_recall_heads` watermark
    /// remain intact so legacy cross-session search never re-hydrates pruned rows and rollback
    /// stays 100% lossless.
    pub async fn migrate_legacy_session(
        &self,
        session_id: &str,
        now_ms: u64,
        prune_sqlite_recall: bool,
        stop: CancellationToken,
    ) -> Result<usize, StoreError> {
        self.legacy.validate_session(session_id)?;
        let amax = self.require_amax()?;
        // Ensure legacy SQLite recall has caught up through the latest authoritative history cut.
        let cut = self.legacy.capture(session_id.to_owned(), None).await?;
        if cut.through_sequence > 0 {
            let _ = self
                .legacy
                .positions(cut, None, false, true, 1, stop)
                .await?;
        }
        struct ExportOne {
            owner: String,
            session: String,
        }
        impl Query for ExportOne {
            type Output = Vec<AmaxRecallRecord>;
            fn execute(self, c: &SqliteConnection) -> Result<Self::Output, StoreError> {
                let rows = recall::query::export_session_messages(c, &self.owner, &self.session)?;
                Ok(rows
                    .into_iter()
                    .map(|row| {
                        AmaxRecallRecord::from_message(
                            row.owner,
                            row.session,
                            row.internal,
                            row.transcript_visible,
                            &row.message,
                        )
                    })
                    .collect())
            }
        }
        let records = self
            .legacy
            .data_writer()
            .query(ExportOne {
                owner: self.owner_key.clone(),
                session: session_id.to_owned(),
            })
            .await?;
        let count = amax.upsert_records(&records)?;
        amax.register_session(&self.owner_key, session_id, true, now_ms)?;
        if prune_sqlite_recall {
            self.legacy
                .data_writer()
                .write(PruneSessionDerivedRecall {
                    owner: self.owner_key.clone(),
                    session: session_id.to_owned(),
                })
                .await?;
        }
        Ok(count)
    }

    /// Sync all new or updated sessions under this router's `(owner, prefix)` into Turso AMAX.
    ///
    /// Returns `(sessions_synced, records_upserted)`. Already-caught-up sessions are skipped
    /// via a single SQLite watermark query.
    pub async fn sync_all_sessions(
        &self,
        now_ms: u64,
        prune_sqlite_recall: bool,
        stop: CancellationToken,
    ) -> Result<(usize, usize), StoreError> {
        let Some(amax) = &self.amax else {
            return Ok((0, 0));
        };
        let registered = amax.registered_sessions(&self.owner_key)?;
        struct FindLagging {
            owner: String,
            prefix: String,
            registered: BTreeSet<String>,
        }
        impl Query for FindLagging {
            type Output = Vec<String>;
            fn execute(self, c: &SqliteConnection) -> Result<Self::Output, StoreError> {
                recall::query::sessions_needing_amax_sync(
                    c,
                    &self.owner,
                    &self.prefix,
                    &self.registered,
                )
            }
        }
        let pending = self
            .legacy
            .data_writer()
            .query(FindLagging {
                owner: self.owner_key.clone(),
                prefix: self.legacy.session_prefix().to_owned(),
                registered,
            })
            .await?;
        if pending.is_empty() {
            return Ok((0, 0));
        }
        let mut sessions_synced = 0usize;
        let mut records_upserted = 0usize;
        for session_id in pending {
            if stop.is_cancelled() {
                break;
            }
            let n = self
                .migrate_legacy_session(&session_id, now_ms, prune_sqlite_recall, stop.clone())
                .await?;
            sessions_synced += 1;
            records_upserted += n;
        }
        // Seal bulk syncs eagerly into immutable `.amax`/`.inv`/`.flt` runs while letting tiny
        // turn deltas batch naturally in Turso AMAX's durable Tier-0 WAL/MVCC buffer.
        if records_upserted >= 64 {
            amax.flush()?;
        }
        Ok((sessions_synced, records_upserted))
    }

    /// Roll back an AMAX-routed session back to stock SQLite by rebuilding derived recall
    /// directly from authoritative `agent_facts`.
    pub async fn rollback_session_to_legacy(&self, session_id: &str) -> Result<(), StoreError> {
        self.legacy.validate_session(session_id)?;
        let amax = self.require_amax()?;
        amax.unregister_session(&self.owner_key, session_id)?;
        let _ = amax.delete_session(&self.owner_key, session_id)?;
        self.legacy.rebuild(session_id.to_owned()).await
    }

    /// Compatible search across legacy SQLite sessions and Turso AMAX sessions.
    pub async fn search(
        &self,
        query: SearchQuery,
        before: usize,
        after: usize,
        stop: CancellationToken,
    ) -> Result<Batch, StoreError> {
        let Some(amax) = &self.amax else {
            return self.legacy.search(query, before, after, stop).await;
        };
        if let Some(session_id) = query.session_id.as_deref() {
            if self.route_for(session_id)? == RecallRoute::LegacySqlite {
                return self.legacy.search(query, before, after, stop).await;
            }
            return self.search_amax_only(amax, &query, before, after).await;
        }

        let registered = amax.registered_sessions(&self.owner_key)?;
        if registered.is_empty() {
            return self.legacy.search(query, before, after, stop).await;
        }

        // Query legacy SQLite for unmigrated sessions and filter out AMAX-owned sessions
        // so migrated sessions are never duplicated.
        let mut legacy_query = query.clone();
        legacy_query.limit = None;
        let mut batch = self
            .legacy
            .search(legacy_query, before, after, stop)
            .await?;
        batch
            .hits
            .retain(|hit| !registered.contains(&hit.session.metadata.id));

        // Query Turso AMAX for all new/migrated sessions under this store's prefix.
        let amax_batch = self.search_amax_only(amax, &query, before, after).await?;

        let mut seen_titles: BTreeSet<String> =
            batch.titles.iter().map(|r| r.metadata.id.clone()).collect();
        for title in amax_batch.titles {
            if seen_titles.insert(title.metadata.id.clone()) {
                batch.titles.push(title);
            }
        }

        let mut seen_hits: BTreeSet<(String, String)> = BTreeSet::new();
        let mut merged_hits = Vec::with_capacity(amax_batch.hits.len() + batch.hits.len());
        // AMAX hits take precedence when both stores contain the same message.
        for hit in amax_batch.hits.into_iter().chain(batch.hits) {
            let key = (
                hit.session.metadata.id.clone(),
                hit.anchor.message_id.clone(),
            );
            if seen_hits.insert(key) {
                merged_hits.push(hit);
            }
        }
        merged_hits.sort_by(|a, b| {
            b.anchor
                .timestamp
                .cmp(&a.anchor.timestamp)
                .then_with(|| b.score.total_cmp(&a.score))
                .then_with(|| a.session.metadata.id.cmp(&b.session.metadata.id))
                .then_with(|| a.anchor.position.cmp(&b.anchor.position))
        });
        if let Some(limit) = query.limit {
            merged_hits.truncate(limit);
        }
        batch.hits = merged_hits;
        Ok(batch)
    }

    /// Compatible context read routing transparently to SQLite or Turso AMAX.
    pub async fn context(
        &self,
        session: String,
        anchor: String,
        window: ContextWindow,
        cut: Option<HistoryCut>,
        exclude: Option<ExcludedTail>,
        stop: CancellationToken,
    ) -> Result<Context, StoreError> {
        let Some(amax) = &self.amax else {
            return self
                .legacy
                .context(session, anchor, window, cut, exclude, stop)
                .await;
        };
        if self.route_for(&session)? == RecallRoute::LegacySqlite {
            return self
                .legacy
                .context(session, anchor, window, cut, exclude, stop)
                .await;
        }
        let catalog = self.legacy.catalog_store()?;
        let record = catalog
            .record(&session)
            .await?
            .ok_or(StoreError::SessionNotFound)?;
        let cut = match cut {
            Some(c) => {
                if c.session != session {
                    return Err(StoreError::EventConflict);
                }
                c
            }
            None => self.legacy.capture(session.clone(), None).await?,
        };
        let win = amax.context_window(
            &self.owner_key,
            &session,
            &anchor,
            window.before,
            window.after,
            exclude.as_ref(),
        )?;
        Ok(Context {
            session: record,
            cut,
            anchor: win.anchor,
            messages: win.messages,
            has_more_before: win.has_more_before,
            has_more_after: win.has_more_after,
        })
    }

    async fn search_amax_only(
        &self,
        amax: &AmaxRecallStore,
        query: &SearchQuery,
        before: usize,
        after: usize,
    ) -> Result<Batch, StoreError> {
        let prefix = self.legacy.session_prefix();
        let registered = amax.registered_sessions(&self.owner_key)?;
        let raw_hits = amax.search(query)?;
        let catalog = self.legacy.catalog_store()?;
        let folded_terms: Vec<String> = query.terms.iter().map(|t| fold_term(t.trim())).collect();

        let mut records_cache: BTreeMap<String, Option<Record>> = BTreeMap::new();
        let mut cuts_cache: BTreeMap<String, HistoryCut> = BTreeMap::new();
        let mut session_windows_cache: BTreeMap<
            String,
            (Vec<AmaxRecallRecord>, BTreeMap<String, usize>),
        > = BTreeMap::new();
        let mut hits = Vec::new();
        let mut titles = Vec::new();
        let mut seen_titles = BTreeSet::new();

        for raw in raw_hits {
            if !raw.session_id.starts_with(prefix) || !registered.contains(&raw.session_id) {
                continue;
            }
            if !records_cache.contains_key(&raw.session_id) {
                let rec = catalog.record(&raw.session_id).await?;
                records_cache.insert(raw.session_id.clone(), rec);
            }
            let Some(session_record) = records_cache.get(&raw.session_id).and_then(Clone::clone)
            else {
                continue;
            };
            if !cuts_cache.contains_key(&raw.session_id) {
                let cut = self.legacy.capture(raw.session_id.clone(), None).await?;
                cuts_cache.insert(raw.session_id.clone(), cut);
            }
            let cut = cuts_cache[&raw.session_id].clone();
            if !session_windows_cache.contains_key(&raw.session_id) {
                let visible = amax.load_visible_session_records(
                    &self.owner_key,
                    &raw.session_id,
                    query.exclude.as_ref(),
                )?;
                let index: BTreeMap<String, usize> = visible
                    .iter()
                    .enumerate()
                    .map(|(idx, r)| (r.message_id.clone(), idx))
                    .collect();
                session_windows_cache.insert(raw.session_id.clone(), (visible, index));
            }
            let (visible, index) = &session_windows_cache[&raw.session_id];
            let Some(&anchor_idx) = index.get(&raw.message.message_id) else {
                return Err(invalid(
                    "Recall anchor not found in Turso AMAX session store",
                ));
            };
            let win = slice_context_window(visible, anchor_idx, before, after);
            let mut matched_terms = Vec::new();
            let mut first_byte = usize::MAX;
            for term in &folded_terms {
                if let Some(pos) = find_folded_byte(&raw.message.body, term) {
                    matched_terms.push(term.clone());
                    first_byte = first_byte.min(pos);
                }
            }
            if first_byte == usize::MAX {
                first_byte = 0;
            }
            if seen_titles.insert(session_record.metadata.id.clone()) {
                titles.push(session_record.clone());
            }
            hits.push(Hit {
                session: session_record,
                cut,
                anchor: win.anchor,
                messages: win.messages,
                matched_terms,
                first_match_folded_byte: first_byte,
                score: raw.score,
                has_more_before: win.has_more_before,
                has_more_after: win.has_more_after,
            });
        }
        Ok(Batch {
            titles,
            hits,
            next_tool_before: None,
            gaps: Vec::new(),
        })
    }
}

fn slice_context_window(
    visible: &[AmaxRecallRecord],
    anchor_idx: usize,
    before: usize,
    after: usize,
) -> AmaxContextWindow {
    let start = anchor_idx.saturating_sub(before);
    let end = (anchor_idx + after + 1).min(visible.len());
    let anchor = visible[anchor_idx].to_message();
    let messages = visible[start..end]
        .iter()
        .map(AmaxRecallRecord::to_message)
        .collect();
    AmaxContextWindow {
        anchor,
        messages,
        has_more_before: start > 0,
        has_more_after: end < visible.len(),
    }
}

fn accumulate_sidecars(dir: &Path, fp: &mut AmaxFootprint) -> Result<(), StoreError> {
    for entry in fs::read_dir(dir).map_err(map_turso)? {
        let entry = entry.map_err(map_turso)?;
        let path = entry.path();
        if path.is_dir() {
            accumulate_sidecars(&path, fp)?;
        } else {
            let len = entry.metadata().map_err(map_turso)?.len();
            match path.extension().and_then(|e| e.to_str()) {
                Some("amax") => fp.amax_bytes += len,
                Some("cas") => fp.cas_bytes += len,
                Some("inv") => fp.inv_bytes += len,
                Some("flt") => fp.flt_bytes += len,
                _ => {}
            }
        }
    }
    Ok(())
}
