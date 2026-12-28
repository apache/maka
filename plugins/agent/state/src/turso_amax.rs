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

//! Opt-in Turso + AMAX (`ASTRSC07`) storage backend for Maka Agent Recall and
//! schemaless session trajectories (see apache/maka#8874).
//!
//! Stores canonical recall records in a single `USING amax` table with:
//! - adaptive tiered columnar string compression (`warm` / `cold` Zstd-Dict),
//! - orthogonal `> 4 KiB` content-addressed spill (`.cas`),
//! - 3-tier pure-Rust `CodeCjk` inverted recall (`.inv` on `$.body`),
//! - leaf-level `BlockedBloom` (`$.session_id`, `$.turn_id`, `$.message_id`)
//!   and `SNARF` (`$.timestamp`) pruning before loading leaf headers,
//! - sub-millisecond incremental commits via Tier-0 WAL hot buffering or
//!   Turso MVCC logical logging.

use std::collections::BTreeMap;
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
use maka_event_log::{StoreError, connection::Query, root_store::DataWriter};
use rusqlite::Connection as SqliteConnection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use turso_core::storage::{AmaxStats, take_amax_stats};
use turso_core::{ConnectOpts, Connection, Database, PlatformIO, SessionRole, Statement, Value};
use turso_sqlite::SqliteDialect;

use crate::recall::{self, FieldSpan, Message, Role, SearchQuery};
use crate::store::invalid;

const TABLE_NAME: &str = "maka_recall_messages";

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
    conn: Arc<Connection>,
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

        Ok(Self { path, config, conn })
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
        self.conn
            .execute(begin_sql(self.config.journal))
            .map_err(map_turso)?;
        let result = (|| -> Result<usize, StoreError> {
            let mut stmt = self
                .conn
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
                self.conn.execute("COMMIT").map_err(map_turso)?;
                Ok(count)
            }
            Err(err) => {
                let _ = self.conn.execute("ROLLBACK");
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
        let s_key = session_key(owner, session_id);
        let existing = query_rows(
            &self.conn,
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
        self.conn
            .execute(begin_sql(self.config.journal))
            .map_err(map_turso)?;
        let res = query_rows(
            &self.conn,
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
                self.conn.execute("COMMIT").map_err(map_turso)?;
                Ok(count)
            }
            Err(err) => {
                let _ = self.conn.execute("ROLLBACK");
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

        // Push full-text recall directly into the 3-tier `.inv` index via `amax_match`,
        // then fetch matching rowids and resolve full records cleanly.
        let id_rows = query_rows(
            &self.conn,
            &format!("SELECT rowid FROM {TABLE_NAME} WHERE amax_match(doc, '$.body', ?1)"),
            vec![Value::build_text(combined_terms.clone())],
        )?;
        let mut hits = Vec::new();
        let mut fetch = self
            .conn
            .prepare(format!(
                "SELECT doc, amax_score(doc, '$.body', ?1) FROM {TABLE_NAME} WHERE rowid = ?2"
            ))
            .map_err(map_turso)?;
        for id_row in id_rows {
            let Some(rowid) = id_row.first().and_then(Value::as_int) else {
                continue;
            };
            bind_values(
                &mut fetch,
                vec![
                    Value::build_text(combined_terms.clone()),
                    Value::from_i64(rowid),
                ],
            )?;
            let fetched = fetch.run_collect_rows().map_err(map_turso)?;
            fetch.reset().map_err(map_turso)?;
            let Some(row) = fetched.first() else {
                continue;
            };
            let record = parse_record_row(&row[0])?;
            let score = row
                .get(1)
                .and_then(|v| match v {
                    Value::Numeric(turso_core::Numeric::Float(f)) => Some(f64::from(*f)),
                    Value::Numeric(turso_core::Numeric::Integer(i)) => Some(*i as f64),
                    _ => None,
                })
                .unwrap_or(0.0);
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
            let folded_body = fold_term(&record.body);
            if !folded_terms.iter().all(|term| folded_body.contains(term)) {
                continue;
            }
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

    /// Session-scoped point lookup backed by `.flt` `BlockedBloom` leaf pruning.
    pub fn find_by_session(&self, session_id: &str) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        let rows = query_rows(
            &self.conn,
            &format!("SELECT rowid FROM {TABLE_NAME} WHERE doc->>'$.session_id' = ?1"),
            vec![Value::build_text(session_id.to_owned())],
        )?;
        self.load_by_rowids(&rows)
    }

    /// Time-window range lookup backed by `.flt` `SNARF` integer range leaf pruning.
    pub fn find_in_time_range(
        &self,
        since_ms: u64,
        until_ms: u64,
    ) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        let lo = i64::try_from(since_ms).map_err(|_| invalid("since_ms exceeds i64"))?;
        let hi = i64::try_from(until_ms).map_err(|_| invalid("until_ms exceeds i64"))?;
        let rows = query_rows(
            &self.conn,
            &format!("SELECT rowid FROM {TABLE_NAME} WHERE doc->>'$.timestamp' BETWEEN ?1 AND ?2"),
            vec![Value::from_i64(lo), Value::from_i64(hi)],
        )?;
        self.load_by_rowids(&rows)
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
        let rows = query_rows(&self.conn, &sql, args)?;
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
        let rows = query_rows(
            &self.conn,
            &format!("SELECT rowid FROM {TABLE_NAME} WHERE doc->>'{json_path}' = ?1"),
            vec![Value::build_text(equals.to_owned())],
        )?;
        self.load_by_rowids(&rows)
    }

    fn load_by_rowids(&self, id_rows: &[Vec<Value>]) -> Result<Vec<AmaxRecallRecord>, StoreError> {
        let mut out = Vec::with_capacity(id_rows.len());
        let mut fetch = self
            .conn
            .prepare(format!("SELECT doc FROM {TABLE_NAME} WHERE rowid = ?1"))
            .map_err(map_turso)?;
        for id_row in id_rows {
            let Some(rowid) = id_row.first().and_then(Value::as_int) else {
                continue;
            };
            bind_values(&mut fetch, vec![Value::from_i64(rowid)])?;
            let fetched = fetch.run_collect_rows().map_err(map_turso)?;
            fetch.reset().map_err(map_turso)?;
            if let Some(row) = fetched.first() {
                out.push(parse_record_row(&row[0])?);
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

    /// Seal committed Tier-0 WAL hot batches into an immutable `.amax` + `.inv` + `.flt` run.
    pub fn flush(&self) -> Result<(), StoreError> {
        self.conn
            .execute(format!("PRAGMA amax_flush('{TABLE_NAME}')"))
            .map_err(map_turso)?;
        Ok(())
    }

    /// Compact all immutable runs and hot batches into a single compressed run.
    pub fn compact(&self) -> Result<(), StoreError> {
        self.conn
            .execute(format!("PRAGMA amax_compact('{TABLE_NAME}')"))
            .map_err(map_turso)?;
        Ok(())
    }

    /// Seal pending hot batches and truncate WAL / checkpoint MVCC log.
    pub fn checkpoint_truncate(&self) -> Result<(), StoreError> {
        self.conn
            .execute("PRAGMA wal_checkpoint(TRUNCATE)")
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
