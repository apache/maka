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

const SCHEMA_VERSION: i64 = 1;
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
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        CHECK ((state IN (2, 3)) = (receipt_json IS NOT NULL))
    ) STRICT;
    CREATE INDEX unresolved_by_root ON pending_operations(root_id, created_at_ms, op_id)
        WHERE state IN (0, 1);
";

const OPERATION_COLUMNS: &str = "op_id, root_id, scope, endpoint, method, request_digest,
    payload_json, state, reference_json, receipt_json, created_at_ms, updated_at_ms,
    unconfirmed_receipt_json, cleanup_confirmed";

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
            if check_schema(&tx)? == 0 {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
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
        let root_id = root_id.clone();
        self.run(move |database| {
            database.with(|db| {
                let mut query = db.prepare_cached(&format!(
                    "SELECT {OPERATION_COLUMNS} FROM pending_operations
                 WHERE root_id = ?1 AND state IN (0, 1) ORDER BY created_at_ms, op_id"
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
        allow_create: bool,
    ) -> Result<JournalDispatch, RemoteClientError> {
        self.run(move |database| {
            // The digest must survive changes in JSON object insertion order.
            request.params.sort_all_objects();
            let payload_json = serde_json::to_string(&request.params)?;
            let digest = request.digest(&payload_json)?;
            let id = request.op_id.to_string();
            if allow_create && database.with(|db| {
                Ok(db.execute(
                    "INSERT INTO pending_operations
                     (op_id, root_id, scope, endpoint, method, request_digest, payload_json, state, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0,
                             CAST(unixepoch('subsec') * 1000 AS INTEGER), CAST(unixepoch('subsec') * 1000 AS INTEGER))
                     ON CONFLICT(op_id) DO NOTHING",
                    params![id, request.root_id.as_str(), request.scope, request.endpoint, request.method, digest, payload_json],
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
