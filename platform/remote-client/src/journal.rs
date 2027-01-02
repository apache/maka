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

use crate::{RemoteClientError, RootId};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    fs::OpenOptions,
    path::Path,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum OperationState {
    Pending = 0,
    Uncertain = 1,
    Settled = 2,
    Failed = 3,
}

pub struct PendingOperation {
    pub op_id: Uuid,
    pub root_id: RootId,
    pub scope: String,
    pub endpoint: String,
    pub method: String,
    pub request_digest: String,
    pub payload_json: String,
    pub state: OperationState,
    pub reference_json: Option<String>,
    /// The Host recorded the business result and has yet to confirm cleanup.
    pub unconfirmed_receipt_json: Option<String>,
    /// Whether cleanup succeeded, when the recorded result establishes it.
    pub cleanup_confirmed: Option<bool>,
    pub receipt_json: Option<String>,
    /// Only the original Host receipt may settle this operation, even on NotRecorded.
    pub replay_blocked: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub(crate) struct OperationRequest {
    pub op_id: Uuid,
    pub root_id: RootId,
    pub scope: String,
    pub endpoint: String,
    pub method: String,
    pub params: Value,
}

impl OperationRequest {
    fn digest(&self, payload_json: &str) -> Result<String, RemoteClientError> {
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&(
            &self.root_id,
            &self.scope,
            &self.endpoint,
            &self.method,
        ))?);
        digest.update(b"\n");
        digest.update(payload_json);
        Ok(hex::encode(digest.finalize()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalPayload {
    Store,
    ReceiptOnly,
}

pub(crate) enum JournalDispatch {
    Send(Value),
    Cached(OperationReceipt),
    Missing,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub(crate) enum OperationReceipt {
    Success(Value),
    Rejected(String),
    NotExecuted,
    Cleanup {
        diagnostic: String,
        reference: Value,
        result: Result<Value, String>,
    },
    CleanupNotExecuted {
        diagnostic: String,
        reference: Value,
    },
    CleanupUnconfirmed {
        reference: Value,
        result: Result<Value, String>,
    },
    CleanupUnconfirmedNotExecuted {
        reference: Value,
    },
}

impl OperationReceipt {
    pub(crate) fn from_result(
        result: Result<Value, RemoteClientError>,
    ) -> Result<Self, RemoteClientError> {
        match result {
            Ok(value) => Ok(Self::Success(value)),
            Err(RemoteClientError::HostRejected(diagnostic)) => Ok(Self::Rejected(diagnostic)),
            Err(RemoteClientError::MutationNotExecuted) => Ok(Self::NotExecuted),
            Err(RemoteClientError::MutationCleanup {
                diagnostic,
                reference,
                result,
            }) => match *result {
                Ok(value) => Ok(Self::Cleanup {
                    diagnostic,
                    reference,
                    result: Ok(value),
                }),
                Err(RemoteClientError::HostRejected(error)) => Ok(Self::Cleanup {
                    diagnostic,
                    reference,
                    result: Err(error),
                }),
                Err(RemoteClientError::MutationNotExecuted) => Ok(Self::CleanupNotExecuted {
                    diagnostic,
                    reference,
                }),
                Err(error) => Err(RemoteClientError::MutationCleanup {
                    diagnostic,
                    reference,
                    result: Box::new(Err(error)),
                }),
            },
            Err(RemoteClientError::MutationCleanupUnconfirmed { reference, result }) => {
                match *result {
                    Ok(value) => Ok(Self::CleanupUnconfirmed {
                        reference,
                        result: Ok(value),
                    }),
                    Err(RemoteClientError::HostRejected(error)) => Ok(Self::CleanupUnconfirmed {
                        reference,
                        result: Err(error),
                    }),
                    Err(RemoteClientError::MutationNotExecuted) => {
                        Ok(Self::CleanupUnconfirmedNotExecuted { reference })
                    }
                    Err(error) => Err(RemoteClientError::MutationCleanupUnconfirmed {
                        reference,
                        result: Box::new(Err(error)),
                    }),
                }
            }
            Err(error) => Err(error),
        }
    }

    fn state(&self) -> OperationState {
        match self {
            Self::CleanupUnconfirmed { .. } | Self::CleanupUnconfirmedNotExecuted { .. } => {
                OperationState::Uncertain
            }
            Self::Success(_) | Self::Cleanup { result: Ok(_), .. } => OperationState::Settled,
            Self::Rejected(_)
            | Self::NotExecuted
            | Self::Cleanup { result: Err(_), .. }
            | Self::CleanupNotExecuted { .. } => OperationState::Failed,
        }
    }

    pub(crate) fn into_result(self) -> Result<Value, RemoteClientError> {
        match self {
            Self::Success(value) => Ok(value),
            Self::Rejected(diagnostic) => Err(RemoteClientError::HostRejected(diagnostic)),
            Self::NotExecuted => Err(RemoteClientError::MutationNotExecuted),
            Self::Cleanup {
                diagnostic,
                reference,
                result,
            } => Err(RemoteClientError::MutationCleanup {
                diagnostic,
                reference,
                result: Box::new(result.map_err(RemoteClientError::HostRejected)),
            }),
            Self::CleanupNotExecuted {
                diagnostic,
                reference,
            } => Err(RemoteClientError::MutationCleanup {
                diagnostic,
                reference,
                result: Box::new(Err(RemoteClientError::MutationNotExecuted)),
            }),
            Self::CleanupUnconfirmed { reference, result } => {
                Err(RemoteClientError::MutationCleanupUnconfirmed {
                    reference,
                    result: Box::new(result.map_err(RemoteClientError::HostRejected)),
                })
            }
            Self::CleanupUnconfirmedNotExecuted { reference } => {
                Err(RemoteClientError::MutationCleanupUnconfirmed {
                    reference,
                    result: Box::new(Err(RemoteClientError::MutationNotExecuted)),
                })
            }
        }
    }
}

/// A client-owned SQLite file. Share a handle across routers using the same
/// journal. Database work runs on blocking threads and commits before sending.
#[derive(Clone)]
pub struct PendingOperationJournal {
    database: Arc<JournalDatabase>,
}

struct JournalDatabase(Mutex<Option<Connection>>);

impl JournalDatabase {
    fn with<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, RemoteClientError>,
    ) -> Result<T, RemoteClientError> {
        let connection = self.0.lock().unwrap();
        f(connection
            .as_ref()
            .ok_or(RemoteClientError::JournalClosed)?)
    }
}

impl Drop for JournalDatabase {
    fn drop(&mut self) {
        if let Some(connection) = self.0.get_mut().unwrap().take() {
            // Implicit teardown can also happen after the Tokio runtime exits.
            std::thread::spawn(move || drop(connection));
        }
    }
}

const SCHEMA_VERSION: i64 = 2;
const SCHEMA: &str = "
    CREATE TABLE pending_operations (
        op_id TEXT PRIMARY KEY NOT NULL,
        root_id TEXT NOT NULL,
        scope TEXT NOT NULL,
        endpoint TEXT NOT NULL,
        method TEXT NOT NULL,
        request_digest TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        state INTEGER NOT NULL CHECK (state IN (0, 1, 2, 3)),
        reference_json TEXT,
        receipt_json TEXT,
        unconfirmed_receipt_json TEXT CHECK (unconfirmed_receipt_json IS NULL OR state = 1),
        cleanup_confirmed INTEGER CHECK (cleanup_confirmed IN (0, 1)),
        replay_blocked INTEGER NOT NULL DEFAULT 0 CHECK (replay_blocked IN (0, 1)),
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        CHECK ((state IN (2, 3)) = (receipt_json IS NOT NULL))
    ) STRICT;
    CREATE INDEX unresolved_by_root ON pending_operations(root_id, created_at_ms, op_id)
        WHERE state IN (0, 1);
";

const OPERATION_COLUMNS: &str = "op_id, root_id, scope, endpoint, method, request_digest,
    payload_json, state, reference_json, receipt_json, created_at_ms, updated_at_ms,
    unconfirmed_receipt_json, cleanup_confirmed, replay_blocked";

impl PendingOperationJournal {
    /// Open the journal at an explicit path in application-owned storage.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, RemoteClientError> {
        let path = path.as_ref().to_owned();
        tokio::task::spawn_blocking(move || {
            let mut file = OpenOptions::new();
            file.write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                file.mode(0o600);
            }
            file.open(&path)?;
            let mut connection = Connection::open(path)?;
            // Check before changing the file's journal mode, then recheck under
            // the write transaction in case another process migrated it.
            check_schema(&connection)?;
            let mode: String =
                connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
            if mode != "wal" {
                return Err(RemoteClientError::Protocol(format!(
                    "journal requires WAL, SQLite selected {mode}"
                )));
            }
            connection.pragma_update(None, "synchronous", "FULL")?;
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            match check_schema(&tx)? {
                0 => {
                    tx.execute_batch(SCHEMA)?;
                    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                }
                1 => {
                    migrate_v1_to_v2(&tx)?;
                    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                }
                _ => {}
            }
            tx.commit()?;
            Ok(Self {
                database: Arc::new(JournalDatabase(Mutex::new(Some(connection)))),
            })
        })
        .await?
    }

    /// Close the database for this handle and its clones, awaiting SQLite teardown.
    pub async fn close(self) -> Result<(), RemoteClientError> {
        tokio::task::spawn_blocking(move || {
            let mut connection = self.database.0.lock().unwrap();
            if let Some(db) = connection.take() {
                db.close().map_err(|(_, error)| error)?;
            }
            Ok(())
        })
        .await?
    }

    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&JournalDatabase) -> Result<T, RemoteClientError> + Send + 'static,
    ) -> Result<T, RemoteClientError> {
        let database = Arc::clone(&self.database);
        tokio::task::spawn_blocking(move || f(&database)).await?
    }

    pub async fn get(&self, op_id: Uuid) -> Result<Option<PendingOperation>, RemoteClientError> {
        self.run(move |database| {
            database.with(|db| {
                Ok(db
                    .query_row(
                        &format!(
                            "SELECT {OPERATION_COLUMNS} FROM pending_operations WHERE op_id = ?1"
                        ),
                        [op_id.to_string()],
                        decode_operation,
                    )
                    .optional()?)
            })
        })
        .await
    }

    /// Includes Pending operations left behind by an interrupted process.
    pub async fn unresolved(
        &self,
        root_id: &RootId,
    ) -> Result<Vec<PendingOperation>, RemoteClientError> {
        self.pending(root_id, false).await
    }

    pub async fn recoverable(
        &self,
        root_id: &RootId,
    ) -> Result<Vec<PendingOperation>, RemoteClientError> {
        self.pending(root_id, true).await
    }

    async fn pending(
        &self,
        root_id: &RootId,
        recoverable_only: bool,
    ) -> Result<Vec<PendingOperation>, RemoteClientError> {
        let filter = if recoverable_only {
            " AND (replay_blocked = 0 OR reference_json IS NOT NULL)"
        } else {
            ""
        };
        let root_id = root_id.clone();
        self.run(move |database| {
            database.with(|db| {
                let mut query = db.prepare_cached(&format!(
                    "SELECT {OPERATION_COLUMNS} FROM pending_operations
                 WHERE root_id = ?1 AND state IN (0, 1){filter} ORDER BY created_at_ms, op_id"
                ))?;
                Ok(query
                    .query_map([root_id.as_str()], decode_operation)?
                    .collect::<Result<_, _>>()?)
            })
        })
        .await
    }

    pub(crate) async fn begin(
        &self,
        mut request: OperationRequest,
        create: Option<JournalPayload>,
    ) -> Result<JournalDispatch, RemoteClientError> {
        self.run(move |database| {
            // The digest must survive changes in JSON object insertion order.
            request.params.sort_all_objects();
            let payload_json = serde_json::to_string(&request.params)?;
            let digest = request.digest(&payload_json)?;
            let id = request.op_id.to_string();
            if let Some(policy) = create && database.with(|db| {
                let receipt_only = policy == JournalPayload::ReceiptOnly;
                let stored_payload = if receipt_only { "null" } else { &payload_json };
                Ok(db.execute(
                    "INSERT INTO pending_operations
                     (op_id, root_id, scope, endpoint, method, request_digest, payload_json, replay_blocked, state, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0,
                             CAST(unixepoch('subsec') * 1000 AS INTEGER), CAST(unixepoch('subsec') * 1000 AS INTEGER))
                     ON CONFLICT(op_id) DO NOTHING",
                    params![id, request.root_id.as_str(), request.scope, request.endpoint, request.method, digest, stored_payload, receipt_only],
                )? == 1)
            })? {
                return Ok(JournalDispatch::Send(request.params));
            }
            let Some((root_id, stored_digest, state, receipt)) = database.with(|db| {
                Ok(db.query_row(
                    "SELECT root_id, request_digest, state, receipt_json FROM pending_operations WHERE op_id = ?1",
                    [id],
                    |row| Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        decode_state(row, 2)?,
                        row.get::<_, Option<String>>(3)?,
                    )),
                ).optional()?)
            })? else {
                return Ok(JournalDispatch::Missing);
            };
            if root_id != request.root_id.as_str() || stored_digest != digest {
                return Err(RemoteClientError::OperationConflict(request.op_id));
            }
            match state {
                OperationState::Pending => Err(RemoteClientError::OperationInProgress(request.op_id)),
                OperationState::Uncertain => Err(RemoteClientError::OperationNeedsReconciliation(request.op_id)),
                OperationState::Settled | OperationState::Failed => {
                    let receipt = receipt.ok_or_else(|| {
                        rusqlite::Error::InvalidColumnType(3, "receipt_json".into(), Type::Null)
                    })?;
                    Ok(JournalDispatch::Cached(serde_json::from_str(&receipt)?))
                }
            }
        }).await
    }

    pub(crate) async fn bind_reference(
        &self,
        op_id: Uuid,
        reference: &Value,
    ) -> Result<Option<OperationReceipt>, RemoteClientError> {
        let mut reference = reference.clone();
        reference.sort_all_objects();
        let reference = serde_json::to_string(&reference)?;
        self.run(move |database| {
            let id = op_id.to_string();
            let (stored_reference, receipt, cleanup_pending): (
                Option<String>,
                Option<String>,
                bool,
            ) = database.with(|db| {
                db.execute(
                    "UPDATE pending_operations SET reference_json = ?2,
                     updated_at_ms = MAX(updated_at_ms, CAST(unixepoch('subsec') * 1000 AS INTEGER))
                     WHERE op_id = ?1 AND reference_json IS NULL AND receipt_json IS NULL",
                    params![id, reference],
                )?;
                Ok(db.query_row(
                    "SELECT reference_json, receipt_json, unconfirmed_receipt_json IS NOT NULL
                     FROM pending_operations WHERE op_id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?)
            })?;
            if receipt.is_none() && stored_reference.as_deref() != Some(&reference) {
                return Err(RemoteClientError::OperationReferenceChanged(op_id));
            }
            if cleanup_pending {
                return Err(RemoteClientError::OperationNeedsReconciliation(op_id));
            }
            decode_receipt(receipt)
        })
        .await
    }

    pub(crate) async fn record_receipt(
        &self,
        op_id: Uuid,
        receipt: OperationReceipt,
        source: ReceiptSource,
    ) -> Result<OperationReceipt, RemoteClientError> {
        self.run(move |database| {
            let state = receipt.state() as i64;
            let cleanup_confirmed = match &receipt {
                OperationReceipt::Success(_) => Some(true),
                OperationReceipt::Cleanup { .. }
                | OperationReceipt::CleanupNotExecuted { .. }
                | OperationReceipt::CleanupUnconfirmed { .. }
                | OperationReceipt::CleanupUnconfirmedNotExecuted { .. } => Some(false),
                OperationReceipt::Rejected(_) | OperationReceipt::NotExecuted => None,
            };
            let receipt_json = serde_json::to_string(&receipt)?;
            let id = op_id.to_string();
            let updated = database.with(|db| {
                Ok(db.execute(
                    "UPDATE pending_operations SET state = ?2,
                     receipt_json = CASE WHEN ?2 IN (2, 3) THEN ?3 END,
                     unconfirmed_receipt_json = CASE WHEN ?2 = 1 THEN ?3 END,
                     cleanup_confirmed = ?5,
                     updated_at_ms = MAX(updated_at_ms, CAST(unixepoch('subsec') * 1000 AS INTEGER))
                     WHERE op_id = ?1 AND receipt_json IS NULL
                       AND (NOT ?4 OR reference_json IS NULL)",
                    params![
                        id,
                        state,
                        receipt_json,
                        source == ReceiptSource::PrepareRejection,
                        cleanup_confirmed,
                    ],
                )? == 1)
            })?;
            if updated && state != OperationState::Uncertain as i64 {
                return Ok(receipt);
            }
            // A later terminal receipt supersedes a provisional cleanup observation.
            let stored = database.with(|db| read_receipt(db, &id))?;
            match decode_receipt(stored)? {
                Some(receipt) => Ok(receipt),
                None if updated => Ok(receipt),
                None => Err(RemoteClientError::OperationNeedsReconciliation(op_id)),
            }
        })
        .await
    }

    pub(crate) async fn mark_uncertain(
        &self,
        op_id: Uuid,
    ) -> Result<Option<OperationReceipt>, RemoteClientError> {
        self.run(move |database| {
            let id = op_id.to_string();
            let receipt = database.with(|db| {
                db.execute(
                    "UPDATE pending_operations SET state = 1,
                     updated_at_ms = MAX(updated_at_ms, CAST(unixepoch('subsec') * 1000 AS INTEGER))
                     WHERE op_id = ?1 AND receipt_json IS NULL",
                    [&id],
                )?;
                read_receipt(db, &id)
            })?;
            decode_receipt(receipt)
        })
        .await
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReceiptSource {
    PrepareRejection,
    Host,
}

fn read_receipt(db: &Connection, id: &str) -> Result<Option<String>, RemoteClientError> {
    Ok(db.query_row(
        "SELECT receipt_json FROM pending_operations WHERE op_id = ?1",
        [id],
        |row| row.get(0),
    )?)
}

fn check_schema(db: &Connection) -> Result<i64, RemoteClientError> {
    let found = db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
    if !(0..=SCHEMA_VERSION).contains(&found) {
        return Err(RemoteClientError::UnsupportedJournalSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    Ok(found)
}

fn decode_receipt(receipt: Option<String>) -> Result<Option<OperationReceipt>, RemoteClientError> {
    receipt
        .map(|json| serde_json::from_str(&json))
        .transpose()
        .map_err(Into::into)
}

fn decode_operation(row: &Row<'_>) -> rusqlite::Result<PendingOperation> {
    fn identity<T: std::str::FromStr>(row: &Row<'_>, column: usize) -> rusqlite::Result<T>
    where
        T::Err: Error + Send + Sync + 'static,
    {
        row.get::<_, String>(column)?.parse().map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(error))
        })
    }

    Ok(PendingOperation {
        op_id: identity(row, 0)?,
        root_id: identity(row, 1)?,
        scope: row.get(2)?,
        endpoint: row.get(3)?,
        method: row.get(4)?,
        request_digest: row.get(5)?,
        payload_json: row.get(6)?,
        state: decode_state(row, 7)?,
        unconfirmed_receipt_json: row.get(12)?,
        cleanup_confirmed: row.get(13)?,
        replay_blocked: row.get::<_, i64>(14)? != 0,
        reference_json: row.get(8)?,
        receipt_json: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
    })
}

fn decode_state(row: &Row<'_>, column: usize) -> rusqlite::Result<OperationState> {
    match row.get::<_, i64>(column)? {
        0 => Ok(OperationState::Pending),
        1 => Ok(OperationState::Uncertain),
        2 => Ok(OperationState::Settled),
        3 => Ok(OperationState::Failed),
        state => Err(rusqlite::Error::IntegralValueOutOfRange(column, state)),
    }
}

fn rename_legacy_agent_method(method: &str) -> Option<&'static str> {
    match method {
        "openBot" => Some("openBaka"),
        "markBotRead" => Some("markBakaRead"),
        "respondBotChoice" => Some("respondBakaChoice"),
        "dismissBotChoice" => Some("dismissBakaChoice"),
        "botOutbox" => Some("bakaOutbox"),
        "watchBotOutbox" => Some("watchBakaOutbox"),
        _ => None,
    }
}

fn rewrite_legacy_bot_quote_id(id: &str) -> Option<String> {
    let rest = id.strip_prefix("bot/")?;
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("baka/{rest}"))
    } else {
        None
    }
}

fn transform_remote_structured_payload(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            if map.get("kind").and_then(Value::as_str) == Some("bot_choice_auto_expire") {
                map.insert(
                    "kind".to_owned(),
                    Value::String("baka_choice_auto_expire".to_owned()),
                );
                changed = true;
            }
            if map.get("kind").and_then(Value::as_str) == Some("bot_worker")
                && map.contains_key("sessionId")
            {
                map.insert("kind".to_owned(), Value::String("baka_worker".to_owned()));
                changed = true;
            }
            if map.get("kind").and_then(Value::as_str) == Some("unavailable")
                && map.get("reason").and_then(Value::as_str) == Some("bot")
            {
                map.insert("reason".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            if map.get("dismissedBy").and_then(Value::as_str) == Some("bot") {
                map.insert("dismissedBy".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            if map.get("pauseSource").and_then(Value::as_str) == Some("bot") {
                map.insert("pauseSource".to_owned(), Value::String("baka".to_owned()));
                changed = true;
            }
            if let Some(Value::String(id)) = map.get("sourceMessageId")
                && let Some(next) = rewrite_legacy_bot_quote_id(id)
            {
                map.insert("sourceMessageId".to_owned(), Value::String(next));
                changed = true;
            }
            for (old_k, new_k) in [
                ("isBot", "isBaka"),
                ("botChoiceAutoExpire", "bakaChoiceAutoExpire"),
                ("botOutboxSequence", "bakaOutboxSequence"),
                ("botOpenChoicesDigest", "bakaOpenChoicesDigest"),
            ] {
                if let Some(v) = map.remove(old_k) {
                    map.entry(new_k.to_owned()).or_insert(v);
                    changed = true;
                }
            }
            for (k, v) in map.iter_mut() {
                if matches!(
                    k.as_str(),
                    "text" | "body" | "markdown" | "prompt" | "summary" | "diagnostic"
                ) {
                    continue;
                }
                changed |= transform_remote_structured_payload(v);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= transform_remote_structured_payload(item);
            }
            changed
        }
        _ => false,
    }
}

fn should_transform_remote_payload(endpoint: &str, method: &str) -> bool {
    match endpoint {
        "settings" => method == "updateAssistantPreferences",
        "agent" => matches!(
            method,
            "send"
                | "edit"
                | "queue"
                | "steer"
                | "forward"
                | "openBaka"
                | "markBakaRead"
                | "respondBakaChoice"
                | "dismissBakaChoice"
                | "updateSession"
                | "createSession"
        ),
        _ => false,
    }
}

fn transform_receipt_json(endpoint: &str, raw: &str) -> Result<Option<String>, RemoteClientError> {
    if !matches!(endpoint, "agent" | "settings") {
        return Ok(None);
    }
    // Preserve RecoveryRef inside Cleanup* receipts verbatim so Host recovery matches
    // the original immutable contract_digest and fingerprint; only upgrade returned Baka payloads.
    let mut receipt: OperationReceipt = serde_json::from_str(raw)?;
    let changed = match &mut receipt {
        OperationReceipt::Success(val) => transform_remote_structured_payload(val),
        OperationReceipt::Cleanup {
            result: Ok(val), ..
        }
        | OperationReceipt::CleanupUnconfirmed {
            result: Ok(val), ..
        } => transform_remote_structured_payload(val),
        OperationReceipt::Cleanup { result: Err(_), .. }
        | OperationReceipt::CleanupUnconfirmed { result: Err(_), .. }
        | OperationReceipt::CleanupNotExecuted { .. }
        | OperationReceipt::CleanupUnconfirmedNotExecuted { .. }
        | OperationReceipt::Rejected(_)
        | OperationReceipt::NotExecuted => false,
    };
    if changed {
        Ok(Some(serde_json::to_string(&receipt)?))
    } else {
        Ok(None)
    }
}

fn migrate_v1_to_v2(db: &Connection) -> Result<(), RemoteClientError> {
    let has_replay_blocked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('pending_operations') WHERE name = 'replay_blocked')",
        [],
        |row| row.get(0),
    )?;
    if !has_replay_blocked {
        db.execute(
            "ALTER TABLE pending_operations
             ADD COLUMN replay_blocked INTEGER NOT NULL DEFAULT 0 CHECK (replay_blocked IN (0, 1))",
            [],
        )?;
    }

    let mut select = db.prepare(
        "SELECT rowid, op_id, root_id, scope, endpoint, method, request_digest, payload_json,
                reference_json, receipt_json, unconfirmed_receipt_json, state
         FROM pending_operations
         WHERE rowid > ?1
         ORDER BY rowid LIMIT 1",
    )?;
    let mut update = db.prepare(
        "UPDATE pending_operations
         SET method = ?1, request_digest = ?2, payload_json = ?3,
             reference_json = ?4, receipt_json = ?5, unconfirmed_receipt_json = ?6,
             state = ?7, replay_blocked = ?8
         WHERE rowid = ?9",
    )?;

    let mut after = 0i64;
    while let Some(row) = select.query([after])?.next()? {
        after = row.get(0)?;
        let op_id_s: String = row.get(1)?;
        let root_id_s: String = row.get(2)?;
        let scope: String = row.get(3)?;
        let endpoint: String = row.get(4)?;
        let old_method: String = row.get(5)?;
        let old_digest: String = row.get(6)?;
        let old_payload: String = row.get(7)?;
        let old_ref: Option<String> = row.get(8)?;
        let old_rec: Option<String> = row.get(9)?;
        let old_unconf: Option<String> = row.get(10)?;
        let old_state: i64 = row.get(11)?;

        let mut changed = false;
        let next_method = if endpoint == "agent" {
            match rename_legacy_agent_method(&old_method) {
                Some(m) => {
                    changed = true;
                    m.to_owned()
                }
                None => old_method.clone(),
            }
        } else {
            old_method.clone()
        };

        let mut params_val: Value = serde_json::from_str(&old_payload)?;
        let payload_changed = if should_transform_remote_payload(&endpoint, &next_method) {
            transform_remote_structured_payload(&mut params_val)
        } else {
            false
        };
        let next_payload = if payload_changed {
            changed = true;
            params_val.sort_all_objects();
            serde_json::to_string(&params_val)?
        } else {
            old_payload
        };

        let next_digest = if changed {
            let op_id: Uuid = op_id_s
                .parse()
                .map_err(|e| RemoteClientError::Protocol(format!("invalid journal op_id: {e}")))?;
            let root_id: RootId = root_id_s.parse().map_err(|e| {
                RemoteClientError::Protocol(format!("invalid journal root_id: {e}"))
            })?;
            let req = OperationRequest {
                op_id,
                root_id,
                scope,
                endpoint: endpoint.clone(),
                method: next_method.clone(),
                params: params_val,
            };
            req.digest(&next_payload)?
        } else {
            old_digest
        };

        // Keep reference_json immutable so Host receipt recovery matches original contract_digest & fingerprint.
        let next_ref = old_ref;
        let next_rec = match old_rec {
            Some(ref r) => match transform_receipt_json(&endpoint, r)? {
                Some(updated) => {
                    changed = true;
                    Some(updated)
                }
                None => old_rec,
            },
            None => None,
        };
        let next_unconf = match old_unconf {
            Some(ref r) => match transform_receipt_json(&endpoint, r)? {
                Some(updated) => {
                    changed = true;
                    Some(updated)
                }
                None => old_unconf,
            },
            None => None,
        };

        let block_replay = next_ref.is_some()
            && next_rec.is_none()
            && (changed || matches!(endpoint.as_str(), "agent" | "settings"));
        let next_state = if block_replay && old_state == OperationState::Pending as i64 {
            OperationState::Uncertain as i64
        } else {
            old_state
        };
        if block_replay || next_state != old_state {
            changed = true;
        }

        if changed {
            update.execute(params![
                next_method,
                next_digest,
                next_payload,
                next_ref,
                next_rec,
                next_unconf,
                next_state,
                i64::from(block_replay),
                after
            ])?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn ios_avatar_journal_keeps_request_identity_without_the_photo() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("operations.sqlite");
    let journal = PendingOperationJournal::open(&path).await.unwrap();
    let op_id = Uuid::new_v4();
    let request = |photo: &str| OperationRequest {
        op_id,
        root_id: "root".parse().unwrap(),
        scope: "ios".into(),
        endpoint: "settings".into(),
        method: "updateAssistantPreferences".into(),
        params: json!({"expectedRevision": 5, "mutation": {
            "kind": "baka_appearance",
            "bakaAppearance": {"avatar": {"kind": "custom", "defaultAsset": photo}}
        }}),
    };
    let photo = "data:image/png;base64,QUJDRA==";
    assert!(matches!(
        journal.begin(request(photo), Some(JournalPayload::ReceiptOnly)).await.unwrap(),
        JournalDispatch::Send(params) if params == request(photo).params
    ));
    let pending = journal.get(op_id).await.unwrap().unwrap();
    assert_eq!(pending.payload_json, "null");
    assert!(pending.replay_blocked);
    journal.close().await.unwrap();

    let reopened = PendingOperationJournal::open(&path).await.unwrap();
    assert!(matches!(
        reopened.begin(request(photo), Some(JournalPayload::ReceiptOnly)).await,
        Err(RemoteClientError::OperationInProgress(id)) if id == op_id
    ));
    assert!(matches!(
        reopened.begin(request("data:image/png;base64,RUZHSA=="), Some(JournalPayload::ReceiptOnly)).await,
        Err(RemoteClientError::OperationConflict(id)) if id == op_id
    ));
    let root = &pending.root_id;
    assert_eq!(reopened.unresolved(root).await.unwrap().len(), 1);
    assert!(reopened.recoverable(root).await.unwrap().is_empty());
    reopened
        .bind_reference(op_id, &json!({"operation":op_id}))
        .await
        .unwrap();
    assert_eq!(reopened.recoverable(root).await.unwrap()[0].op_id, op_id);
    reopened.close().await.unwrap();
}

#[cfg(test)]
mod v2_migration_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn remote_journal_migrates_v1_to_v2_and_recomputes_request_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote-journal.sqlite");
        let op_id = Uuid::new_v4();
        let root_id: RootId = "root-1".parse().unwrap();

        // Create a v1 journal directly
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE pending_operations (
                    op_id TEXT PRIMARY KEY NOT NULL,
                    root_id TEXT NOT NULL,
                    scope TEXT NOT NULL,
                    endpoint TEXT NOT NULL,
                    method TEXT NOT NULL,
                    request_digest TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    state INTEGER NOT NULL CHECK (state IN (0, 1, 2, 3)),
                    reference_json TEXT,
                    receipt_json TEXT,
                    unconfirmed_receipt_json TEXT CHECK (unconfirmed_receipt_json IS NULL OR state = 1),
                    cleanup_confirmed INTEGER CHECK (cleanup_confirmed IN (0, 1)),
                    created_at_ms INTEGER NOT NULL,
                    updated_at_ms INTEGER NOT NULL,
                    CHECK ((state IN (2, 3)) = (receipt_json IS NOT NULL))
                ) STRICT;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 1i64).unwrap();
            let payload = json!({
                "sessionId": "s-1",
                "quotes": [{ "sourceMessageId": "bot/5", "text": "bot/5 prose" }]
            });
            let payload_json = serde_json::to_string(&payload).unwrap();
            let old_req = OperationRequest {
                op_id,
                root_id: root_id.clone(),
                scope: "scope-1".into(),
                endpoint: "agent".into(),
                method: "respondBotChoice".into(),
                params: payload,
            };
            let old_digest = old_req.digest(&payload_json).unwrap();
            let reference = json!({
                "method": "respondBotChoice",
                "operation": op_id,
                "fingerprint": format!("sha256-{}", "a".repeat(64)),
                "contract": { "name": "maka.agent.Agent", "version": 1, "digest": format!("sha256-{}", "b".repeat(64)) }
            });
            let reference_str = reference.to_string();
            let unconf = serde_json::to_string(&OperationReceipt::CleanupUnconfirmed {
                reference: reference.clone(),
                result: Ok(json!({ "isBot": true, "dismissedBy": "bot" })),
            })
            .unwrap();
            conn.execute(
                "INSERT INTO pending_operations
                 (op_id, root_id, scope, endpoint, method, request_digest, payload_json, state,
                  reference_json, receipt_json, unconfirmed_receipt_json, cleanup_confirmed, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, 'scope-1', 'agent', 'respondBotChoice', ?3, ?4, 1, ?5, NULL, ?6, 0, 100, 100)",
                params![op_id.to_string(), root_id.as_str(), old_digest, payload_json, reference_str, unconf],
            )
            .unwrap();

            // Unrelated endpoint payload (e.g. notes storing Telegram bot JSON) must NOT be mutated.
            let notes_op_id = Uuid::nil();
            let notes_payload = json!({ "isBot": true, "dismissedBy": "bot" }).to_string();
            conn.execute(
                "INSERT INTO pending_operations
                 (op_id, root_id, scope, endpoint, method, request_digest, payload_json, state,
                  reference_json, receipt_json, unconfirmed_receipt_json, cleanup_confirmed, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, 'scope-1', 'notes', 'save', 'sha256-keep', ?3, 0, NULL, NULL, NULL, 0, 100, 100)",
                params![notes_op_id.to_string(), root_id.as_str(), notes_payload],
            )
            .unwrap();
        }

        let journal = PendingOperationJournal::open(&path).await.unwrap();
        let row = journal.get(op_id).await.unwrap().expect("migrated row");
        assert_eq!(row.method, "respondBakaChoice");

        let mut expected_params: Value = serde_json::from_str(&row.payload_json).unwrap();
        assert_eq!(expected_params["quotes"][0]["sourceMessageId"], "baka/5");
        assert_eq!(expected_params["quotes"][0]["text"], "bot/5 prose");
        expected_params.sort_all_objects();
        let expected_req = OperationRequest {
            op_id,
            root_id,
            scope: "scope-1".into(),
            endpoint: "agent".into(),
            method: "respondBakaChoice".into(),
            params: expected_params,
        };
        assert_eq!(
            row.request_digest,
            expected_req.digest(&row.payload_json).unwrap()
        );
        let ref_v: Value = serde_json::from_str(row.reference_json.as_deref().unwrap()).unwrap();
        assert_eq!(ref_v["method"], "respondBotChoice");
        assert_eq!(ref_v["fingerprint"], format!("sha256-{}", "a".repeat(64)));
        let unconf_v: Value =
            serde_json::from_str(row.unconfirmed_receipt_json.as_deref().unwrap()).unwrap();
        assert_eq!(unconf_v["value"]["reference"]["method"], "respondBotChoice");
        assert_eq!(unconf_v["value"]["result"]["Ok"]["isBaka"], true);
        assert_eq!(unconf_v["value"]["result"]["Ok"]["dismissedBy"], "baka");

        let notes_row = journal.get(Uuid::nil()).await.unwrap().expect("notes row");
        assert_eq!(
            serde_json::from_str::<Value>(&notes_row.payload_json).unwrap(),
            json!({ "isBot": true, "dismissedBy": "bot" })
        );
        assert_eq!(notes_row.request_digest, "sha256-keep");
        assert!(row.replay_blocked);
        assert!(!notes_row.replay_blocked);

        journal.close().await.unwrap();
        // Idempotent reopen at schema v2
        let reopened = PendingOperationJournal::open(&path).await.unwrap();
        assert_eq!(
            reopened.get(op_id).await.unwrap().unwrap().method,
            "respondBakaChoice"
        );
        reopened.close().await.unwrap();
    }

    #[tokio::test]
    async fn bound_pre_v2_reference_reconcile_does_not_deadlock_on_not_recorded_and_settles_later()
    {
        use crate::{FleetRouter, PreparedRootMutation, RootTransport};
        use futures_util::future::BoxFuture;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };

        struct StubTransport {
            root_id: String,
            recorded: AtomicBool,
            prepare_calls: AtomicUsize,
            read_calls: AtomicUsize,
        }

        struct StubPrepared {
            reference: Value,
        }

        impl PreparedRootMutation for StubPrepared {
            fn reference(&self) -> &Value {
                &self.reference
            }
            fn confirm(self: Box<Self>) -> BoxFuture<'static, Result<Value, RemoteClientError>> {
                Box::pin(async { Ok(json!({ "ok": true })) })
            }
        }

        impl RootTransport for StubTransport {
            fn root_id(&self) -> &str {
                &self.root_id
            }
            fn call<'a>(
                &'a self,
                endpoint: &'a str,
                method: &'a str,
                params: Value,
            ) -> BoxFuture<'a, Result<Value, RemoteClientError>> {
                assert_eq!(endpoint, "receipts");
                assert_eq!(method, "read");
                self.read_calls.fetch_add(1, Ordering::SeqCst);
                let recorded = self.recorded.load(Ordering::SeqCst);
                Box::pin(async move {
                    if recorded {
                        Ok(json!({
                            "reference": params,
                            "receipt": {
                                "kind": "recorded",
                                "outcome": {
                                    "kind": "returned",
                                    "result": { "kind": "success", "value": { "settled": true } }
                                },
                                "cleanup": { "kind": "confirmed" }
                            }
                        }))
                    } else {
                        Ok(json!({
                            "reference": params,
                            "receipt": { "kind": "not_recorded" }
                        }))
                    }
                })
            }
            fn prepare_mutation<'a>(
                &'a self,
                op_id: Uuid,
                _endpoint: &'a str,
                method: &'a str,
                _params: Value,
            ) -> BoxFuture<'a, Result<Box<dyn PreparedRootMutation>, RemoteClientError>>
            {
                self.prepare_calls.fetch_add(1, Ordering::SeqCst);
                let reference = json!({
                    "method": method,
                    "operation": op_id,
                    "fingerprint": format!("sha256-{}", "f".repeat(64)),
                    "contract": { "name": "maka.agent.Agent", "version": 1, "digest": format!("sha256-{}", "e".repeat(64)) }
                });
                Box::pin(async move {
                    Ok(Box::new(StubPrepared { reference }) as Box<dyn PreparedRootMutation>)
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote-journal-reconcile.sqlite");
        let bound_op = Uuid::new_v4();
        let unbound_op = Uuid::new_v4();
        let root_id: RootId = "root-reconcile".parse().unwrap();
        let old_ref = json!({
            "method": "respondBotChoice",
            "operation": bound_op,
            "fingerprint": format!("sha256-{}", "a".repeat(64)),
            "contract": { "name": "maka.agent.Agent", "version": 1, "digest": format!("sha256-{}", "b".repeat(64)) }
        });

        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE pending_operations (
                    op_id TEXT PRIMARY KEY NOT NULL,
                    root_id TEXT NOT NULL,
                    scope TEXT NOT NULL,
                    endpoint TEXT NOT NULL,
                    method TEXT NOT NULL,
                    request_digest TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    state INTEGER NOT NULL CHECK (state IN (0, 1, 2, 3)),
                    reference_json TEXT,
                    receipt_json TEXT,
                    unconfirmed_receipt_json TEXT CHECK (unconfirmed_receipt_json IS NULL OR state = 1),
                    cleanup_confirmed INTEGER CHECK (cleanup_confirmed IN (0, 1)),
                    created_at_ms INTEGER NOT NULL,
                    updated_at_ms INTEGER NOT NULL,
                    CHECK ((state IN (2, 3)) = (receipt_json IS NOT NULL))
                ) STRICT;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 1i64).unwrap();
            let payload_json = json!({ "sessionId": "s-1", "sequence": 2 }).to_string();
            conn.execute(
                "INSERT INTO pending_operations
                 (op_id, root_id, scope, endpoint, method, request_digest, payload_json, state,
                  reference_json, receipt_json, unconfirmed_receipt_json, cleanup_confirmed, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, 'scope-1', 'agent', 'respondBotChoice', 'old-digest-1', ?3, 0, ?4, NULL, NULL, NULL, 100, 100)",
                params![bound_op.to_string(), root_id.as_str(), payload_json, old_ref.to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO pending_operations
                 (op_id, root_id, scope, endpoint, method, request_digest, payload_json, state,
                  reference_json, receipt_json, unconfirmed_receipt_json, cleanup_confirmed, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, 'scope-1', 'agent', 'respondBotChoice', 'old-digest-2', ?3, 1, NULL, NULL, NULL, NULL, 101, 101)",
                params![unbound_op.to_string(), root_id.as_str(), payload_json],
            )
            .unwrap();
        }

        let journal = PendingOperationJournal::open(&path).await.unwrap();
        let bound_row = journal.get(bound_op).await.unwrap().unwrap();
        assert_eq!(bound_row.state, OperationState::Uncertain);
        assert!(bound_row.replay_blocked);
        assert_eq!(bound_row.method, "respondBakaChoice");

        let transport = Arc::new(StubTransport {
            root_id: root_id.as_str().to_owned(),
            recorded: AtomicBool::new(false),
            prepare_calls: AtomicUsize::new(0),
            read_calls: AtomicUsize::new(0),
        });
        let router = FleetRouter::new(journal.clone());
        router.register(root_id.clone(), transport.clone()).unwrap();

        let err = router
            .reconcile(&root_id, bound_op, "receipts")
            .await
            .unwrap_err();
        assert!(
            matches!(err, RemoteClientError::OperationNeedsReconciliation(id) if id == bound_op),
            "expected OperationNeedsReconciliation, got {err:?}"
        );
        assert_eq!(transport.read_calls.load(Ordering::SeqCst), 1);
        assert_eq!(transport.prepare_calls.load(Ordering::SeqCst), 0);

        transport.recorded.store(true, Ordering::SeqCst);
        let settled = router
            .reconcile(&root_id, bound_op, "receipts")
            .await
            .unwrap();
        assert_eq!(settled, json!({ "settled": true }));
        assert_eq!(transport.prepare_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            journal.get(bound_op).await.unwrap().unwrap().state,
            OperationState::Settled
        );

        let replayed = router
            .reconcile(&root_id, unbound_op, "receipts")
            .await
            .unwrap();
        assert_eq!(replayed, json!({ "ok": true }));
        assert_eq!(transport.prepare_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            journal.get(unbound_op).await.unwrap().unwrap().state,
            OperationState::Settled
        );
        journal.close().await.unwrap();
    }
}
