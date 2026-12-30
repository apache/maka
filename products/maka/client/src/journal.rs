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

//! Client-owned correlation and original receipts, independent of UI nodes.
use crate::{CONTROL_KIND, CONTROL_METHODS, Result, SETTINGS_KIND, SETTINGS_METHODS, ServiceOwner};
use maka_agent_facts::input::QuoteRef;
use maka_plugin_core::operation::OperationResult;
use maka_plugin_core::{
    composition::InstanceId,
    deployment::DeploymentRef,
    operation::{OperationOutcome, Receipt, RecoveryRef},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{
    Row, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteRow, SqliteSynchronous},
};
use std::path::Path;
use uuid::Uuid;

// Keep admission and pending observations on the same immutable Settings owner.
macro_rules! settings_owner_sql {
    () => {
        "draft_owner IS NULL AND json_type(context,'$.draft')='null' AND json_type(context,'$.sessionId')='null' AND json_type(context,'$.correlation')='object' AND json_extract(context,'$.correlation') IN (SELECT value FROM json_each(?)) AND ((json_extract(context,'$.endpoint')='settings' AND json_extract(context,'$.method') IN (SELECT value FROM json_each(?))) OR (json_extract(context,'$.endpoint')='agent' AND json_extract(context,'$.method') IN ('updateGlobalInstructions','manageMcpServer','setProjectMcpDecision','saveRole','deleteRole','changeMemory','saveGitHubToken','deleteGitHubToken')) OR (json_extract(context,'$.endpoint')='skills' AND json_extract(context,'$.method') IN ('install','update','delete')) OR (json_extract(context,'$.endpoint')='setup' AND json_extract(context,'$.method')='discoverModels') OR (json_extract(context,'$.endpoint')='management' AND json_extract(context,'$.method') IN ('setEnabled','configure','configureBatch','installUrl','editComposition')) OR (json_extract(context,'$.endpoint')='authentication' AND json_extract(context,'$.method')='loginCredential') OR (json_extract(context,'$.endpoint')='web' AND json_extract(context,'$.method') IN ('save','saveKey','deleteKey','checkKey')))"
    };
}

/// One user attempt. Neither this observation nor its original reference grants access.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientOperation")]
pub struct Operation {
    pub id: Uuid,
    pub host: DeploymentRef,
    pub endpoint: String,
    pub method: String,
    pub session_id: Option<String>,
    pub correlation: Value,
    #[serde(default)]
    pub draft: Option<DraftReference>,
    #[serde(default)]
    pub upload: Option<UploadReference>,
    /// Durable fence proving that this attempt did not dispatch.
    pub abandoned: bool,
    /// Present only after original preparation has been durably recorded.
    pub reference: Option<RecoveryRef>,
    /// A terminal business outcome; absent is never proof that it did not run.
    pub receipt: Option<Receipt>,
}

/// Opened by the trusted launcher in the client's own data directory, never from guest input.
#[derive(Clone)]
pub struct Journal {
    pub(crate) pool: SqlitePool,
    writes: tokio::sync::mpsc::Sender<write::Pending>,
    path: std::path::PathBuf,
}

/// Stable product owner, independent of endpoint aliases, VM instances and UI nodes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientDraftKey")]
pub struct DraftKey {
    pub state_domain: String,
    pub deployment: Uuid,
    pub namespace: InstanceId,
    pub export: String,
    pub session_id: String,
    pub editor_id: String,
}
impl DraftKey {
    pub(crate) fn new(
        host: &DeploymentRef,
        namespace: &InstanceId,
        export: &str,
        session: &str,
        editor: &str,
    ) -> Result<Self> {
        if [session, editor]
            .iter()
            .any(|name| name.is_empty() || name.chars().any(char::is_control))
        {
            return Err("invalid draft session or editor identity".into());
        }
        Ok(Self {
            state_domain: host.state_domain.clone(),
            deployment: host.deployment,
            namespace: namespace.clone(),
            export: export.into(),
            session_id: session.into(),
            editor_id: editor.into(),
        })
    }
    pub(crate) fn matches(&self, original: &RecoveryRef) -> bool {
        self.state_domain == original.source.state_domain
            && self.deployment == original.source.deployment
            && self.namespace == original.namespace
            && self.export == original.export
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientDraft")]
pub struct Draft {
    pub revision: u64,
    pub text: String,
    pub attachments: Vec<DraftAttachment>,
    #[serde(default)]
    pub quotes: Vec<maka_agent_facts::input::QuoteRef>,
    #[serde(default)]
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_auto_mention: Option<String>,
}

// Older clients reject unknown fields in drafts.quotes and can update the row without
// touching forwarded. Bind the extra cards to the revision so those edits stay authoritative.
fn encode_quotes(quotes: &[QuoteRef], expected: Option<u64>) -> Result<(String, Option<String>)> {
    if !quotes.iter().any(|q| q.transcript.is_some()) {
        return Ok((serde_json::to_string(quotes).map_err(error)?, None));
    }
    let revision = expected
        .unwrap_or(0)
        .checked_add(1)
        .and_then(|value| i64::try_from(value).ok())
        .ok_or("invalid draft revision")?;
    let mut ordinary = Vec::new();
    let mut cards = Vec::new();
    for (index, quote) in quotes.iter().enumerate() {
        if quote.transcript.is_some() {
            cards.push((index, quote));
        } else {
            ordinary.push(quote);
        }
    }
    Ok((
        serde_json::to_string(&ordinary).map_err(error)?,
        Some(serde_json::to_string(&(revision, cards)).map_err(error)?),
    ))
}

fn decode_quotes(row: &SqliteRow) -> Result<Vec<QuoteRef>> {
    let mut quotes: Vec<QuoteRef> =
        serde_json::from_str(row.try_get("quotes").map_err(error)?).map_err(error)?;
    if let Some(json) = row.try_get::<Option<&str>, _>("forwarded").map_err(error)? {
        let (revision, cards): (i64, Vec<(usize, QuoteRef)>) =
            serde_json::from_str(json).map_err(error)?;
        if revision == row.try_get::<i64, _>("revision").map_err(error)? {
            let mut next = 0;
            for (index, card) in cards {
                if index < next || index > quotes.len() || card.transcript.is_none() {
                    return Err("invalid forwarded draft position".into());
                }
                quotes.insert(index, card);
                next = index + 1;
            }
            maka_agent_facts::input::validate_quotes(&quotes)?;
        }
    }
    Ok(quotes)
}

// Older clients can update drafts (for example switching reply_to from A to B)
// without touching reply_auto_mention. Bind the stored mention to the saved
// revision and reply target so older-client edits stay authoritative.
pub(crate) fn encode_reply_auto_mention(
    reply_to: Option<&str>,
    reply_auto_mention: Option<&str>,
    expected: Option<u64>,
) -> Result<Option<String>> {
    let (Some(reply_to), Some(mention)) = (
        reply_to.filter(|id| !id.is_empty()),
        reply_auto_mention.filter(|mention| !mention.is_empty()),
    ) else {
        return Ok(None);
    };
    let revision = expected
        .unwrap_or(0)
        .checked_add(1)
        .and_then(|value| i64::try_from(value).ok())
        .ok_or("invalid draft revision")?;
    Ok(Some(
        serde_json::to_string(&(revision, reply_to, mention)).map_err(error)?,
    ))
}

pub(crate) fn decode_reply_auto_mention(
    row: &SqliteRow,
    mentions: &[String],
) -> Result<Option<String>> {
    let Some(reply_to) = row
        .try_get::<Option<&str>, _>("reply_to")
        .map_err(error)?
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    let Some(raw) = row
        .try_get::<Option<&str>, _>("reply_auto_mention")
        .map_err(error)?
    else {
        return Ok(None);
    };
    let (saved_revision, saved_reply_to, mention): (i64, String, String) =
        serde_json::from_str(raw).map_err(error)?;
    if saved_revision != row.try_get::<i64, _>("revision").map_err(error)?
        || saved_reply_to != reply_to
        || mention.is_empty()
        || mentions.contains(&mention)
    {
        return Ok(None);
    }
    Ok(Some(mention))
}

/// A send owns this frozen content after the editor moves to its next draft.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SendSnapshot {
    pub draft: Draft,
    pub selection: Value,
}

/// Display metadata for an immutable Host upload in this exact draft owner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientDraftAttachment")]
pub struct DraftAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
}

/// One complete editor revision, including the upload receipts it has handled.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientDraftEdit")]
pub struct DraftEdit {
    pub text: String,
    /// Omit to preserve the quotes at the expected revision. An empty list clears them.
    pub quotes: Option<Vec<maka_agent_facts::input::QuoteRef>>,
    #[serde(default)]
    pub attachments: Vec<DraftAttachment>,
    #[serde(default)]
    pub settled_uploads: Vec<Uuid>,
    #[serde(default)]
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_auto_mention: Option<String>,
}
impl From<String> for DraftEdit {
    fn from(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }
}
impl From<&str> for DraftEdit {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientUploadReference")]
pub struct UploadReference {
    pub key: DraftKey,
    pub name: String,
    pub bytes: usize,
    pub digest: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ClientDraftReference")]
pub struct DraftReference {
    pub key: DraftKey,
    pub revision: u64,
}

mod model;
mod recovery;
mod workspaces;
mod write;
pub use model::RecentModel;
pub use workspaces::RecentWorkspace;

async fn enable_stable_query_plans(conn: &mut sqlx::SqliteConnection) -> sqlx::Result<()> {
    use libsqlite3_sys::{Error, SQLITE_DBCONFIG_ENABLE_QPSG, SQLITE_OK, sqlite3_db_config};
    use std::ffi::c_int;

    let mut handle = conn.lock_handle().await?;
    // SAFETY: the guard excludes SQLx's worker. ENABLE_QPSG takes an int
    // flag and an optional int output pointer.
    let rc = unsafe {
        sqlite3_db_config(
            handle.as_raw_handle().as_ptr(),
            SQLITE_DBCONFIG_ENABLE_QPSG,
            c_int::from(true),
            std::ptr::null_mut::<c_int>(),
        )
    };
    if rc != SQLITE_OK {
        return Err(sqlx::Error::Configuration(Box::new(Error::new(rc))));
    }
    Ok(())
}

impl Journal {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    async fn write(&self, command: write::Command) -> Result<write::Output> {
        let (reply, received) = tokio::sync::oneshot::channel();
        self.writes
            .send(write::Pending { command, reply })
            .await
            .map_err(|_| "client journal writer stopped".to_owned())?;
        received
            .await
            .map_err(|_| "client journal writer stopped before replying".to_owned())?
    }
    pub(crate) async fn save_draft(
        &self,
        key: &DraftKey,
        expected: Option<u64>,
        edit: DraftEdit,
    ) -> Result<Draft> {
        let write::Output::Draft(draft) = self
            .write(write::Command::SaveDraft {
                key: key.clone(),
                expected,
                edit,
            })
            .await?
        else {
            unreachable!("draft command returns a draft")
        };
        Ok(draft)
    }
    // The stable file coordinates preparation across independent shell processes.
    // Each lease opens its own descriptor; never replace or unlink this lock file.
    pub(crate) async fn preparation_lease(&self, exclusive: bool) -> Result<Option<std::fs::File>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let mut path = path.canonicalize().map_err(error)?.into_os_string();
            path.push(".preparations.lock");
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map_err(error)?;
            if exclusive {
                match file.try_lock() {
                    Ok(()) => {}
                    Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                    Err(std::fs::TryLockError::Error(cause)) => return Err(error(cause)),
                }
            } else {
                file.lock_shared().map_err(error)?;
            }
            Ok(Some(file))
        })
        .await
        .map_err(error)?
    }
    pub(crate) async fn reserve(&self, operation: &Operation) -> Result<()> {
        self.write(write::Command::Reserve(write::Reservation::new(operation)?))
            .await
            .map(|_| ())
    }
    pub(crate) async fn reserve_send(&self, operation: &Operation) -> Result<()> {
        let draft = operation
            .draft
            .clone()
            .ok_or("send requires a draft owner")?;
        self.write(write::Command::ReserveSend {
            reservation: write::Reservation::new(operation)?,
            draft,
        })
        .await
        .map(|_| ())
    }
    pub(crate) async fn retry_send(&self, original: Uuid, operation: &Operation) -> Result<()> {
        self.write(write::Command::RetrySend {
            original,
            reservation: write::Reservation::new(operation)?,
        })
        .await
        .map(|_| ())
    }
    pub(crate) async fn restore_send(
        &self,
        host: &DeploymentRef,
        key: &DraftKey,
        original: Uuid,
        expected: Option<u64>,
    ) -> Result<Draft> {
        let write::Output::Draft(draft) = self
            .write(write::Command::RestoreSend {
                host: host.clone(),
                key: key.clone(),
                original,
                expected,
            })
            .await?
        else {
            unreachable!("restore_send returns a draft")
        };
        Ok(draft)
    }
    pub(crate) async fn dismiss_send(&self, id: Uuid) -> Result<()> {
        self.write(write::Command::DismissSend(id))
            .await
            .map(|_| ())
    }
    pub(crate) async fn reserve_settings(&self, operation: &Operation) -> Result<()> {
        self.write(write::Command::ReserveSettings {
            reservation: write::Reservation::new(operation)?,
            correlation: operation.correlation.clone(),
        })
        .await
        .map(|_| ())
    }
    pub(crate) async fn prepared(&self, id: Uuid, reference: &RecoveryRef) -> Result<()> {
        self.write(write::Command::Prepared {
            id,
            reference: reference.clone(),
        })
        .await
        .map(|_| ())
    }
    pub(crate) async fn dismiss_control(&self, id: Uuid) -> Result<()> {
        self.write(write::Command::DismissControl(id))
            .await
            .map(|_| ())
    }
    pub(crate) async fn abandon(&self, host: &DeploymentRef, id: Uuid) -> Result<Operation> {
        let write::Output::Operation(operation) = self
            .write(write::Command::Abandon {
                host: host.clone(),
                id,
            })
            .await?
        else {
            unreachable!("abandon command returns an operation")
        };
        Ok(*operation)
    }
    pub(crate) async fn abandon_undispatched(
        &self,
        host: &DeploymentRef,
        id: Uuid,
        reference: &RecoveryRef,
    ) -> Result<()> {
        self.write(write::Command::AbandonUndispatched {
            host: host.clone(),
            id,
            reference: reference.clone(),
        })
        .await
        .map(|_| ())
    }
    pub(crate) async fn observe(&self, operation: &Operation, receipt: &Receipt) -> Result<()> {
        if !matches!(receipt, Receipt::Recorded { .. }) {
            return Ok(());
        }
        self.write(write::Command::Observe {
            id: operation.id,
            draft: operation.draft.clone(),
            receipt: receipt.clone(),
        })
        .await
        .map(|_| ())
    }

    pub async fn open(path: &Path) -> Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .command_buffer_size(write::COMMAND_BUFFER_SIZE)
            .synchronous(SqliteSynchronous::Full);
        let pool_options = SqlitePoolOptions::new()
            .max_connections(1)
            .after_connect(|conn, _| Box::pin(enable_stable_query_plans(conn)));
        // WAL admission shares the pool's existing startup budget. In-flight
        // SQLite calls and acknowledged cleanup may finish after that budget.
        let deadline = tokio::time::Instant::now() + pool_options.get_acquire_timeout();
        let pool = pool_options.connect_lazy_with(options);
        let mut connection = match pool.acquire().await {
            Ok(connection) => connection,
            Err(error) => {
                pool.close().await;
                return Err(format!("client journal opening SQLite connection: {error}"));
            }
        };
        let startup: Result<()> = async {
            // Mode changes precede the schema transaction and use SQLite's file
            // locks, including between independent client processes.
            loop {
                match sqlx::query_scalar::<_, String>("PRAGMA journal_mode=WAL")
                    .fetch_one(&mut *connection)
                    .await
                {
                    Ok(mode) if mode == "wal" => break,
                    Ok(mode) => return Err(format!("client journal enabling WAL: SQLite returned {mode}")),
                    Err(error) => {
                        let busy = error.as_database_error()
                            .and_then(|error| error.code())
                            .and_then(|code| code.parse::<i32>().ok())
                            .is_some_and(|code| code & 0xff == 5);

                        if busy {
                            tokio::task::yield_now().await;
                        }
                        if !busy || tokio::time::Instant::now() >= deadline {
                            return Err(format!("client journal enabling WAL: {error}"));
                        }
                    }
                }
            }
            // Serialize schema creation across independent client scopes.
            let mut transaction = sqlx::Connection::begin_with(&mut *connection, "BEGIN IMMEDIATE")
                .await
                .map_err(|error| format!("client journal beginning schema transaction: {error}"))?;
            sqlx::query("CREATE TABLE IF NOT EXISTS operations (id TEXT PRIMARY KEY, domain TEXT NOT NULL, deployment TEXT NOT NULL, context TEXT NOT NULL, draft_owner TEXT, reference TEXT, receipt TEXT, abandoned INTEGER NOT NULL DEFAULT 0, upload_adopted INTEGER NOT NULL DEFAULT 0)")
                .execute(&mut *transaction).await.map_err(|error| format!("client journal creating operations table: {error}"))?;
            sqlx::query("CREATE TABLE IF NOT EXISTS dismissed_controls (operation TEXT PRIMARY KEY REFERENCES operations(id))")
                .execute(&mut *transaction).await.map_err(|error| format!("client journal creating dismissed controls table: {error}"))?;
            sqlx::query("CREATE TABLE IF NOT EXISTS pending_sends (operation TEXT PRIMARY KEY REFERENCES operations(id), owner TEXT NOT NULL)")
                .execute(&mut *transaction).await.map_err(|error| format!("client journal creating pending sends table: {error}"))?;
            sqlx::query("CREATE INDEX IF NOT EXISTS pending_sends_owner ON pending_sends(owner)")
                .execute(&mut *transaction).await.map_err(|error| format!("client journal indexing pending sends: {error}"))?;
            for (name, index, remove) in recovery::INDEXES {
                let previous: Option<String> = sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE type='index' AND name=?")
                    .bind(name).fetch_optional(&mut *transaction).await.map_err(error)?;
                if previous.as_ref().is_some_and(|sql| *sql != index.replace(" IF NOT EXISTS", "")) {
                    sqlx::query(remove)
                        .execute(&mut *transaction).await.map_err(error)?;
                }
                sqlx::query(index).execute(&mut *transaction).await
                    .map_err(|error| format!("client journal creating recovery index: {error}"))?;
            }
            sqlx::query("CREATE TABLE IF NOT EXISTS drafts (owner TEXT PRIMARY KEY, revision INTEGER NOT NULL, text TEXT NOT NULL, consumed INTEGER NOT NULL DEFAULT 0, attachments TEXT NOT NULL DEFAULT '[]', mentions TEXT NOT NULL DEFAULT '[]', reply_to TEXT, reply_auto_mention TEXT, quotes TEXT NOT NULL DEFAULT '[]')")
                .execute(&mut *transaction).await.map_err(|error| format!("client journal creating drafts table: {error}"))?;
            for (column, add) in [
                ("mentions", "ALTER TABLE drafts ADD COLUMN mentions TEXT NOT NULL DEFAULT '[]'"),
                ("reply_to", "ALTER TABLE drafts ADD COLUMN reply_to TEXT"),
                ("reply_auto_mention", "ALTER TABLE drafts ADD COLUMN reply_auto_mention TEXT"),
                ("quotes", "ALTER TABLE drafts ADD COLUMN quotes TEXT NOT NULL DEFAULT '[]'"),
                ("forwarded", "ALTER TABLE drafts ADD COLUMN forwarded TEXT"),
            ] {
                let present: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info('drafts') WHERE name=?)")
                    .bind(column).fetch_one(&mut *transaction).await.map_err(error)?;
                if !present {
                    sqlx::query(add)
                        .execute(&mut *transaction).await.map_err(|error| format!("client journal adding drafts.{column}: {error}"))?;
                }
            }
            sqlx::query("CREATE TABLE IF NOT EXISTS recent_workspaces (owner TEXT PRIMARY KEY, value TEXT NOT NULL)")
                .execute(&mut *transaction).await.map_err(error)?;
            sqlx::query("CREATE TABLE IF NOT EXISTS recent_model (owner TEXT PRIMARY KEY, value TEXT NOT NULL)")
                .execute(&mut *transaction).await.map_err(error)?;
            // Retire unsettled legacy subagent preset RPCs removed in the Agent Roles upgrade.
            sqlx::query("UPDATE operations SET abandoned = 1 WHERE abandoned = 0 AND (receipt IS NULL OR json_extract(receipt,'$.outcome.kind') IN ('unresolved','unknown') OR json_extract(receipt,'$.cleanup.kind') != 'confirmed') AND json_extract(context,'$.endpoint')='agent' AND json_extract(context,'$.method') IN ('createPreset','updatePreset','deletePreset')")
                .execute(&mut *transaction).await.map_err(error)?;
            let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
                .fetch_one(&mut *transaction)
                .await
                .map_err(error)?;
            if user_version < DESKTOP_JOURNAL_SCHEMA_VERSION {
                migrate_bot_to_baka(&mut transaction).await?;
                sqlx::query("PRAGMA user_version = 1")
                    .execute(&mut *transaction)
                    .await
                    .map_err(error)?;
            }
            transaction
                .commit()
                .await
                .map_err(|error| format!("client journal committing schema transaction: {error}"))?;
            Ok(())
        }.await;
        if let Err(cause) = startup {
            let closed = connection.close().await;
            pool.close().await;
            return Err(match closed {
                Ok(()) => cause,
                Err(cleanup) => format!("{cause}; closing startup connection: {cleanup}"),
            });
        }
        drop(connection);
        let writes = write::start(pool.clone());
        Ok(Self {
            pool,
            writes,
            path: path.to_owned(),
        })
    }
    pub(crate) async fn load_draft(&self, key: &DraftKey) -> Result<Option<Draft>> {
        let row = sqlx::query("SELECT d.revision,CASE WHEN d.consumed=1 THEN '' ELSE d.text END AS text,CASE WHEN d.consumed=1 THEN '[]' ELSE d.attachments END AS attachments,CASE WHEN d.consumed=1 THEN '[]' ELSE d.mentions END AS mentions,CASE WHEN d.consumed=1 THEN NULL ELSE d.reply_to END AS reply_to,CASE WHEN d.consumed=1 OR d.reply_to IS NULL OR d.reply_to='' THEN NULL ELSE d.reply_auto_mention END AS reply_auto_mention,CASE WHEN d.consumed=1 THEN '[]' ELSE d.quotes END AS quotes,CASE WHEN d.consumed=0 THEN d.forwarded END AS forwarded FROM drafts d WHERE d.owner=?")
            .bind(serde_json::to_string(key).map_err(error)?)
            .fetch_optional(&self.pool)
            .await
            .map_err(error)?;
        row.map(|row| {
            let mentions: Vec<String> =
                serde_json::from_str(row.try_get("mentions").map_err(error)?).map_err(error)?;
            let reply_auto_mention = decode_reply_auto_mention(&row, &mentions)?;
            Ok(Draft {
                quotes: decode_quotes(&row)?,
                revision: row.try_get::<i64, _>("revision").map_err(error)? as u64,
                text: row.try_get("text").map_err(error)?,
                attachments: serde_json::from_str(row.try_get("attachments").map_err(error)?)
                    .map_err(error)?,
                mentions,
                reply_to: row.try_get("reply_to").map_err(error)?,
                reply_auto_mention,
            })
        })
        .transpose()
    }

    pub(crate) async fn load(&self, host: &DeploymentRef, id: Uuid) -> Result<Operation> {
        self.find(host, id)
            .await?
            .ok_or_else(|| "original client operation not found for this Host".into())
    }
    pub(crate) async fn find(&self, host: &DeploymentRef, id: Uuid) -> Result<Option<Operation>> {
        let row = sqlx::query("SELECT context,reference,receipt,abandoned FROM operations WHERE id=? AND domain=? AND deployment=?")
            .bind(id.to_string()).bind(&host.state_domain).bind(host.deployment.to_string())
            .fetch_optional(&self.pool).await.map_err(error)?;
        row.map(decode_operation).transpose()
    }

    pub(crate) async fn pending(
        &self,
        host: &DeploymentRef,
        key: &DraftKey,
    ) -> Result<Vec<Operation>> {
        let rows = sqlx::query(recovery::DRAFTS)
            .bind(&host.state_domain)
            .bind(host.deployment.to_string())
            .bind(serde_json::to_string(key).map_err(error)?)
            .fetch_all(&self.pool)
            .await
            .map_err(error)?;
        rows.into_iter().map(decode_operation).collect()
    }
    pub(crate) async fn pending_uploads(
        &self,
        host: &DeploymentRef,
        key: &DraftKey,
    ) -> Result<Vec<Operation>> {
        let rows = sqlx::query(recovery::UPLOADS)
            .bind(&host.state_domain)
            .bind(host.deployment.to_string())
            .bind(serde_json::to_string(key).map_err(error)?)
            .fetch_all(&self.pool)
            .await
            .map_err(error)?;
        let operations = rows
            .into_iter()
            .map(decode_operation)
            .collect::<Result<Vec<_>>>()?;
        for operation in &operations {
            validate_upload(operation, key)?;
        }
        Ok(operations)
    }
    pub(crate) async fn pending_controls(
        &self,
        host: &DeploymentRef,
        owner: &ServiceOwner,
    ) -> Result<Vec<Operation>> {
        let correlation = serde_json::json!({"kind": CONTROL_KIND, "owner": owner}).to_string();
        let rows = sqlx::query(recovery::CONTROLS)
            .bind(&host.state_domain)
            .bind(host.deployment.to_string())
            .bind(serde_json::to_string(&CONTROL_METHODS).map_err(error)?)
            .bind(&correlation)
            .fetch_all(&self.pool)
            .await
            .map_err(error)?;
        rows.into_iter().map(decode_operation).collect()
    }
    pub(crate) async fn pending_terminals(
        &self,
        host: &DeploymentRef,
        session: &str,
        owner: &ServiceOwner,
    ) -> Result<Vec<Operation>> {
        let rows = sqlx::query(recovery::TERMINALS)
            .bind(&host.state_domain)
            .bind(host.deployment.to_string())
            .bind(session)
            .bind(serde_json::json!({"kind":"terminal", "owner":owner}).to_string())
            .fetch_all(&self.pool)
            .await
            .map_err(error)?;
        rows.into_iter().map(decode_operation).collect()
    }
    pub(crate) async fn pending_ui(
        &self,
        host: &DeploymentRef,
        instance: &InstanceId,
    ) -> Result<Vec<Operation>> {
        let rows = sqlx::query("SELECT context,reference,receipt,abandoned FROM operations WHERE domain=? AND deployment=? AND json_extract(context,'$.correlation.kind')='ui' AND json_extract(context,'$.correlation.instance')=? AND (receipt IS NULL OR json_extract(receipt,'$.outcome.kind') IN ('unresolved','unknown') OR json_extract(receipt,'$.cleanup.kind') != 'confirmed') AND abandoned=0 ORDER BY rowid DESC")
            .bind(&host.state_domain)
            .bind(host.deployment.to_string())
            .bind(serde_json::to_string(instance).map_err(error)?)
            .fetch_all(&self.pool).await.map_err(error)?;
        rows.into_iter().map(decode_operation).collect()
    }
    pub(crate) async fn pending_settings(
        &self,
        host: &DeploymentRef,
        owners: &[ServiceOwner],
    ) -> Result<Vec<Operation>> {
        let correlations: Vec<_> = owners
            .iter()
            .map(|owner| serde_json::json!({"kind": SETTINGS_KIND, "owner": owner}))
            .collect();
        let rows = sqlx::query(recovery::SETTINGS)
            .bind(&host.state_domain)
            .bind(host.deployment.to_string())
            .bind(serde_json::to_string(&correlations).map_err(error)?)
            .bind(serde_json::to_string(&SETTINGS_METHODS).map_err(error)?)
            .fetch_all(&self.pool)
            .await
            .map_err(error)?;
        rows.into_iter().map(decode_operation).collect()
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextRef<'a> {
    id: Uuid,
    host: &'a DeploymentRef,
    endpoint: &'a str,
    method: &'a str,
    session_id: Option<&'a str>,
    correlation: &'a Value,
    draft: Option<&'a DraftReference>,
    upload: Option<&'a UploadReference>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredContext {
    id: Uuid,
    host: DeploymentRef,
    endpoint: String,
    method: String,
    session_id: Option<String>,
    correlation: Value,
    draft: Option<DraftReference>,
    upload: Option<UploadReference>,
}

fn encode_operation(operation: &Operation) -> Result<String> {
    if operation.id.is_nil()
        || operation
            .session_id
            .as_ref()
            .is_some_and(|id| id.is_empty())
    {
        return Err("invalid client operation identity".into());
    }
    maka_plugin_core::json::exact_numbers(&operation.correlation)?;
    serde_json::to_string(&ContextRef {
        id: operation.id,
        host: &operation.host,
        endpoint: &operation.endpoint,
        method: &operation.method,
        session_id: operation.session_id.as_deref(),
        correlation: &operation.correlation,
        draft: operation.draft.as_ref(),
        upload: operation.upload.as_ref(),
    })
    .map_err(error)
}
fn decode_operation(row: SqliteRow) -> Result<Operation> {
    let context: StoredContext =
        serde_json::from_str(row.try_get("context").map_err(error)?).map_err(error)?;
    let reference = row
        .try_get::<Option<&str>, _>("reference")
        .map_err(error)?
        .map(serde_json::from_str)
        .transpose()
        .map_err(error)?;
    let receipt = row
        .try_get::<Option<&str>, _>("receipt")
        .map_err(error)?
        .map(serde_json::from_str)
        .transpose()
        .map_err(error)?;
    let abandoned = row.try_get::<i64, _>("abandoned").map_err(error)? != 0;
    Ok(Operation {
        id: context.id,
        host: context.host,
        endpoint: context.endpoint,
        method: context.method,
        session_id: context.session_id,
        correlation: context.correlation,
        draft: context.draft,
        upload: context.upload,
        abandoned,
        reference,
        receipt,
    })
}
fn accepted_send(receipt: &Receipt, session: &str) -> bool {
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        ..
    } = receipt
    else {
        return false;
    };
    value.get("sessionId").and_then(Value::as_str) == Some(session)
        && value
            .get("messageId")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty())
        && match value.get("kind").and_then(Value::as_str) {
            Some("posted") => true,
            Some("started") => value
                .get("runId")
                .and_then(Value::as_str)
                .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|id| !id.is_nil())),
            Some("queued") => value
                .get("revision")
                .and_then(Value::as_u64)
                .is_some_and(|revision| revision <= 9_007_199_254_740_991),
            _ => false,
        }
}

pub(crate) fn queued_send(operation: &Operation) -> Option<(&str, u64)> {
    let receipt = operation.receipt.as_ref()?;
    if !accepted_send(receipt, operation.session_id.as_deref()?) {
        return None;
    }
    let Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        ..
    } = receipt
    else {
        return None;
    };
    (value["kind"] == "queued").then(|| {
        (
            value["messageId"]
                .as_str()
                .expect("accepted queued message identity"),
            value["revision"]
                .as_u64()
                .expect("accepted queued message revision"),
        )
    })
}

pub(crate) fn retryable_send(operation: &Operation) -> bool {
    operation.abandoned
        || matches!(
            &operation.receipt,
            Some(Receipt::Recorded {
                outcome: OperationOutcome::NotExecuted { .. },
                ..
            })
        )
        || matches!(&operation.receipt,
            Some(Receipt::Recorded {
                outcome: OperationOutcome::Returned { result: OperationResult::Success { value } }, ..
            }) if matches!(value.get("kind").and_then(Value::as_str), Some("rejected")))
}
fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(crate) fn validate_upload(operation: &Operation, key: &DraftKey) -> Result<()> {
    if operation.draft.is_some()
        || operation.endpoint != "agent"
        || operation.method != "uploadAttachment"
        || operation.session_id.as_deref() != Some(&key.session_id)
        || operation.upload.as_ref().map(|upload| &upload.key) != Some(key)
        || operation.host.state_domain != key.state_domain
        || operation.host.deployment != key.deployment
        || operation
            .reference
            .as_ref()
            .is_some_and(|reference| !key.matches(reference))
    {
        return Err("original attachment upload belongs to another draft owner".into());
    }
    Ok(())
}

pub(crate) fn uploaded_attachment(operation: &Operation) -> Result<Option<DraftAttachment>> {
    if operation.abandoned {
        return Ok(None);
    }
    if matches!(
        &operation.receipt,
        Some(Receipt::Recorded {
            outcome: OperationOutcome::Unknown { .. },
            ..
        })
    ) {
        return Ok(None);
    }
    match &operation.receipt {
        Some(Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Failure { diagnostic },
                },
            ..
        }) => return Err(format!("attachment upload failed: {diagnostic}")),
        Some(Receipt::Recorded {
            outcome: OperationOutcome::NotExecuted { .. },
            ..
        }) => return Ok(None),
        _ => {}
    }
    let Some(Receipt::Recorded {
        outcome:
            OperationOutcome::Returned {
                result: OperationResult::Success { value },
            },
        ..
    }) = &operation.receipt
    else {
        return Err("original attachment upload is unresolved; recover its receipt".into());
    };
    if value["kind"] == "rejected" {
        return Ok(None);
    }
    let upload = operation.upload.as_ref().ok_or("missing upload owner")?;
    let value = value
        .get("attachment")
        .filter(|_| value["kind"] == "uploaded")
        .ok_or("unexpected attachment upload result")?;
    if value["sessionId"] != upload.key.session_id {
        return Err("attachment upload returned another session".into());
    }
    let attachment: DraftAttachment = serde_json::from_value(serde_json::json!({
        "id":value["id"],"name":value["name"],"mimeType":value["mimeType"],"bytes":value["bytes"]
    }))
    .map_err(error)?;
    if attachment.id.is_empty() || attachment.bytes != upload.bytes as u64 {
        return Err("attachment upload receipt differs from the original file".into());
    }
    Ok(Some(attachment))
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

fn transform_quote_json(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            if let Some(Value::String(id)) = map.get("sourceMessageId")
                && let Some(next) = rewrite_legacy_bot_quote_id(id)
            {
                map.insert("sourceMessageId".to_owned(), Value::String(next));
                changed = true;
            }
            if let Some(transcript) = map.get_mut("transcript") {
                changed |= transform_quote_json(transcript);
            }
            if let Some(items) = map.get_mut("items") {
                changed |= transform_quote_json(items);
            }
            if let Some(quotes) = map.get_mut("quotes") {
                changed |= transform_quote_json(quotes);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= transform_quote_json(item);
            }
            changed
        }
        _ => false,
    }
}

fn transform_client_structured_payload(value: &mut Value) -> bool {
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
                changed |= transform_client_structured_payload(v);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= transform_client_structured_payload(item);
            }
            changed
        }
        _ => false,
    }
}

const DESKTOP_JOURNAL_SCHEMA_VERSION: i64 = 1;

async fn migrate_bot_to_baka(transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>) -> Result<()> {
    // One-time v0 -> v1 upgrade, gated by PRAGMA user_version inside the schema transaction.
    // operations.reference holds the immutable RecoveryRef shared with Host application_operations
    // and is intentionally preserved verbatim so in-flight receipt recovery never hits EventConflict.
    let mut after_op_rowid = 0i64;
    loop {
        let op_rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
            "SELECT rowid, id, context, receipt FROM operations
             WHERE rowid > ?
               AND (instr(context, 'Bot') > 0 OR instr(context, 'bot') > 0
                    OR (receipt IS NOT NULL AND (instr(receipt, 'Bot') > 0 OR instr(receipt, 'bot') > 0)))
             ORDER BY rowid LIMIT 500",
        )
        .bind(after_op_rowid)
        .fetch_all(&mut **transaction)
        .await
        .map_err(error)?;
        if op_rows.is_empty() {
            break;
        }
        for (rowid, id, ctx_raw, rec_raw) in op_rows {
            after_op_rowid = rowid;
            let mut changed = false;

            let mut ctx_val: Value = serde_json::from_str(&ctx_raw).map_err(error)?;
            if ctx_val.get("endpoint").and_then(Value::as_str) == Some("agent")
                && let Some(old_m) = ctx_val.get("method").and_then(Value::as_str)
                && let Some(new_m) = rename_legacy_agent_method(old_m)
            {
                ctx_val["method"] = Value::String(new_m.to_owned());
                changed = true;
            }
            if let Some(corr) = ctx_val.get_mut("correlation") {
                changed |= transform_client_structured_payload(corr);
            }

            let next_rec = match rec_raw {
                Some(raw) => {
                    let mut val: Value = serde_json::from_str(&raw).map_err(error)?;
                    if let Some(result_val) = val.pointer_mut("/outcome/result/value") {
                        changed |= transform_client_structured_payload(result_val);
                    }
                    Some(serde_json::to_string(&val).map_err(error)?)
                }
                None => None,
            };

            if changed {
                let next_ctx = serde_json::to_string(&ctx_val).map_err(error)?;
                sqlx::query("UPDATE operations SET context = ?, receipt = ? WHERE id = ?")
                    .bind(next_ctx)
                    .bind(next_rec)
                    .bind(id)
                    .execute(&mut **transaction)
                    .await
                    .map_err(error)?;
            }
        }
    }

    let mut after_draft_rowid = 0i64;
    loop {
        let draft_rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
            "SELECT rowid, owner, quotes, forwarded FROM drafts
             WHERE rowid > ?
               AND (instr(quotes, 'bot/') > 0
                    OR (forwarded IS NOT NULL AND instr(forwarded, 'bot/') > 0))
             ORDER BY rowid LIMIT 500",
        )
        .bind(after_draft_rowid)
        .fetch_all(&mut **transaction)
        .await
        .map_err(error)?;
        if draft_rows.is_empty() {
            break;
        }
        for (rowid, owner, quotes_raw, forwarded_raw) in draft_rows {
            after_draft_rowid = rowid;
            let mut changed = false;
            let mut quotes_val: Value = serde_json::from_str(&quotes_raw).map_err(error)?;
            changed |= transform_quote_json(&mut quotes_val);

            let next_forwarded = match forwarded_raw {
                Some(raw) => {
                    let mut val: Value = serde_json::from_str(&raw).map_err(error)?;
                    changed |= transform_quote_json(&mut val);
                    Some(serde_json::to_string(&val).map_err(error)?)
                }
                None => None,
            };

            if changed {
                let next_quotes = serde_json::to_string(&quotes_val).map_err(error)?;
                sqlx::query("UPDATE drafts SET quotes = ?, forwarded = ? WHERE owner = ?")
                    .bind(next_quotes)
                    .bind(next_forwarded)
                    .bind(owner)
                    .execute(&mut **transaction)
                    .await
                    .map_err(error)?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod v115_journal_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn desktop_journal_migrates_operations_and_draft_quotes_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.sqlite");

        let initial = Journal::open(&path).await.unwrap();
        let op_id = Uuid::new_v4();
        let dep_id = Uuid::new_v4();
        let context = json!({
            "id": op_id,
            "host": { "stateDomain": "root-1", "deployment": dep_id, "revision": 1 },
            "endpoint": "agent",
            "method": "respondBotChoice",
            "sessionId": "s-baka",
            "correlation": { "sourceMessageId": "bot/42", "text": "keep bot/42 in user prose" },
            "draft": null,
            "upload": null
        });
        let reference = json!({
            "source": { "stateDomain": "root-1", "deployment": dep_id, "revision": 1 },
            "namespace": [],
            "export": "agent",
            "method": "respondBotChoice",
            "operation": op_id,
            "fingerprint": format!("sha256-{}", "a".repeat(64)),
            "contract": { "name": "maka.agent.Agent", "version": 1, "transport": "remote", "digest": format!("sha256-{}", "b".repeat(64)) },
            "recovery": "journal_v1"
        });
        let receipt = json!({
            "kind": "recorded",
            "outcome": {
                "kind": "returned",
                "result": {
                    "kind": "success",
                    "value": { "isBot": true, "dismissedBy": "bot", "text": "bot prose untouched" }
                }
            },
            "cleanup": { "kind": "confirmed" }
        });
        sqlx::query("INSERT INTO operations(id, domain, deployment, context, reference, receipt, abandoned) VALUES (?, ?, ?, ?, ?, ?, 0)")
            .bind(op_id.to_string())
            .bind("root-1")
            .bind(dep_id.to_string())
            .bind(context.to_string())
            .bind(reference.to_string())
            .bind(receipt.to_string())
            .execute(&initial.pool)
            .await
            .unwrap();

        let quotes =
            json!([{ "sourceMessageId": "bot/9", "text": "bot/9 quoted body" }]).to_string();
        let forwarded =
            json!({ "sourceMessageId": "bot/12", "text": "forwarded bot/12 text" }).to_string();
        sqlx::query("INSERT INTO drafts(owner, revision, text, consumed, attachments, mentions, quotes, forwarded) VALUES ('owner-1', 1, 'bot/9 draft text', 0, '[]', '[]', ?, ?)")
            .bind(quotes)
            .bind(forwarded)
            .execute(&initial.pool)
            .await
            .unwrap();
        // Simulate a pre-cutover v0 journal DB before reopening.
        sqlx::query("PRAGMA user_version = 0")
            .execute(&initial.pool)
            .await
            .unwrap();
        drop(initial);

        let migrated = Journal::open(&path).await.unwrap();
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&migrated.pool)
            .await
            .unwrap();
        assert_eq!(version, DESKTOP_JOURNAL_SCHEMA_VERSION);
        let (ctx_s, ref_s, rec_s): (String, String, String) =
            sqlx::query_as("SELECT context, reference, receipt FROM operations WHERE id = ?")
                .bind(op_id.to_string())
                .fetch_one(&migrated.pool)
                .await
                .unwrap();
        let ctx_v: Value = serde_json::from_str(&ctx_s).unwrap();
        let ref_v: Value = serde_json::from_str(&ref_s).unwrap();
        let rec_v: Value = serde_json::from_str(&rec_s).unwrap();
        assert_eq!(ctx_v["method"], "respondBakaChoice");
        assert_eq!(ctx_v["correlation"]["sourceMessageId"], "baka/42");
        assert_eq!(ctx_v["correlation"]["text"], "keep bot/42 in user prose");
        // RecoveryRef identity evidence stays immutable so Host recovery matches contract_digest & fingerprint.
        assert_eq!(ref_v, reference);
        assert_eq!(rec_v["outcome"]["result"]["value"]["isBaka"], true);
        assert_eq!(rec_v["outcome"]["result"]["value"]["dismissedBy"], "baka");
        assert_eq!(
            rec_v["outcome"]["result"]["value"]["text"],
            "bot prose untouched"
        );

        let (text_s, quotes_s, fwd_s): (String, String, String) =
            sqlx::query_as("SELECT text, quotes, forwarded FROM drafts WHERE owner = 'owner-1'")
                .fetch_one(&migrated.pool)
                .await
                .unwrap();
        assert_eq!(text_s, "bot/9 draft text");
        let qv: Value = serde_json::from_str(&quotes_s).unwrap();
        let fv: Value = serde_json::from_str(&fwd_s).unwrap();
        assert_eq!(qv[0]["sourceMessageId"], "baka/9");
        assert_eq!(qv[0]["text"], "bot/9 quoted body");
        assert_eq!(fv["sourceMessageId"], "baka/12");
        assert_eq!(fv["text"], "forwarded bot/12 text");

        // Post-upgrade rows written at v1 must never be re-scanned or mutated on later opens.
        let post_quotes = json!([{ "sourceMessageId": "bot/99", "text": "post-v1" }]).to_string();
        sqlx::query("INSERT INTO drafts(owner, revision, text, consumed, attachments, mentions, quotes, forwarded) VALUES ('owner-post', 1, 'ok', 0, '[]', '[]', ?, NULL)")
            .bind(&post_quotes)
            .execute(&migrated.pool)
            .await
            .unwrap();
        drop(migrated);

        let reopened = Journal::open(&path).await.unwrap();
        let kept_quotes: String =
            sqlx::query_scalar("SELECT quotes FROM drafts WHERE owner = 'owner-post'")
                .fetch_one(&reopened.pool)
                .await
                .unwrap();
        assert_eq!(kept_quotes, post_quotes, "v1 migration must run once only");
    }

    #[tokio::test]
    async fn concurrent_relay_send_consumes_only_its_own_session_and_slot_once() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("relay.sqlite"))
            .await
            .unwrap();
        let host = DeploymentRef {
            state_domain: "local".into(),
            deployment: Uuid::new_v4(),
            revision: 1,
        };
        let relay = DraftKey {
            state_domain: host.state_domain.clone(),
            deployment: host.deployment,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
            export: "agent".into(),
            session_id: "a".into(),
            editor_id: "voice_relay".into(),
        };
        let a = DraftKey {
            editor_id: "composer".into(),
            ..relay.clone()
        };
        let b = DraftKey {
            session_id: "b".into(),
            ..a.clone()
        };
        let edit = |text: &str| DraftEdit {
            text: text.into(),
            ..Default::default()
        };
        let draft = journal
            .save_draft(&relay, None, edit("relay"))
            .await
            .unwrap();
        let send = Operation {
            id: Uuid::new_v4(),
            host,
            endpoint: "agent".into(),
            method: "send".into(),
            session_id: Some(relay.session_id.clone()),
            correlation: json!({"draft":draft,"selection":{"delivery":"steer"}}),
            draft: Some(DraftReference {
                key: relay.clone(),
                revision: draft.revision,
            }),
            upload: None,
            reference: None,
            receipt: None,
            abandoned: false,
        };
        let duplicate = Operation {
            id: Uuid::new_v4(),
            ..send.clone()
        };
        let (first, second, saved_a, saved_b) = tokio::join!(
            journal.reserve_send(&send),
            journal.reserve_send(&duplicate),
            journal.save_draft(&a, None, edit("A unfinished")),
            journal.save_draft(&b, None, edit("B unfinished")),
        );
        assert_ne!(first.is_ok(), second.is_ok());
        assert_eq!(journal.load_draft(&relay).await.unwrap().unwrap().text, "");
        let next = journal
            .save_draft(&relay, Some(draft.revision), edit("cancel me"))
            .await
            .unwrap();
        journal
            .save_draft(&relay, Some(next.revision), edit(""))
            .await
            .unwrap();
        for (key, saved) in [(a, saved_a.unwrap()), (b, saved_b.unwrap())] {
            let current = journal.load_draft(&key).await.unwrap().unwrap();
            assert_eq!(
                (current.text, current.revision),
                (saved.text, saved.revision)
            );
        }
    }

    #[tokio::test]
    async fn draft_preserves_reply_auto_mention_separately_across_save_load_and_restore_send() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft-reply-mentions.sqlite");
        let journal = Journal::open(&path).await.unwrap();
        let dep_id = Uuid::new_v4();
        let host = DeploymentRef {
            state_domain: "root-1".into(),
            deployment: dep_id,
            revision: 1,
        };
        let key = DraftKey {
            state_domain: "root-1".into(),
            deployment: dep_id,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
            export: "agent".into(),
            session_id: "room-1".into(),
            editor_id: "composer".into(),
        };

        // 1. Save a draft with manual mention C and reply auto-mention A.
        let saved = journal
            .save_draft(
                &key,
                None,
                DraftEdit {
                    text: "hello".into(),
                    mentions: vec!["agent-c".into()],
                    reply_to: Some("msg-a".into()),
                    reply_auto_mention: Some("agent-a".into()),
                    ..DraftEdit::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(saved.mentions, vec!["agent-c"]);
        assert_eq!(saved.reply_to.as_deref(), Some("msg-a"));
        assert_eq!(saved.reply_auto_mention.as_deref(), Some("agent-a"));

        let loaded = journal.load_draft(&key).await.unwrap().unwrap();
        assert_eq!(loaded.mentions, vec!["agent-c"]);
        assert_eq!(loaded.reply_auto_mention.as_deref(), Some("agent-a"));

        // 2. Reserve a send, mark it failed/retryable, then restore_send into an empty composer.
        let op_id = Uuid::new_v4();
        let snapshot = SendSnapshot {
            draft: loaded.clone(),
            selection: json!({ "delivery": "steer" }),
        };
        let operation = Operation {
            id: op_id,
            host: host.clone(),
            endpoint: "agent".into(),
            method: "send".into(),
            session_id: Some("room-1".into()),
            correlation: serde_json::to_value(&snapshot).unwrap(),
            draft: Some(DraftReference {
                key: key.clone(),
                revision: loaded.revision,
            }),
            upload: None,
            reference: None,
            receipt: None,
            abandoned: false,
        };
        journal.reserve_send(&operation).await.unwrap();
        // Consumed draft clears both reply_to and reply_auto_mention.
        let consumed = journal.load_draft(&key).await.unwrap().unwrap();
        assert!(consumed.mentions.is_empty());
        assert_eq!(consumed.reply_to, None);
        assert_eq!(consumed.reply_auto_mention, None);

        // Abandoning makes the operation retryable/restorable.
        sqlx::query("UPDATE operations SET abandoned = 1 WHERE id = ?")
            .bind(op_id.to_string())
            .execute(&journal.pool)
            .await
            .unwrap();
        let restored = journal
            .restore_send(&host, &key, op_id, Some(consumed.revision))
            .await
            .unwrap();
        assert_eq!(restored.mentions, vec!["agent-c"]);
        assert_eq!(restored.reply_to.as_deref(), Some("msg-a"));
        assert_eq!(restored.reply_auto_mention.as_deref(), Some("agent-a"));

        // 3. Clearing reply_to clears reply_auto_mention while preserving manual mention C,
        // and serialized Draft omits "replyAutoMention" when None (compat with historical capsules).
        let cleared = journal
            .save_draft(
                &key,
                Some(restored.revision),
                DraftEdit {
                    text: "hello".into(),
                    mentions: vec!["agent-c".into()],
                    reply_to: None,
                    reply_auto_mention: Some("agent-a".into()),
                    ..DraftEdit::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared.mentions, vec!["agent-c"]);
        assert_eq!(cleared.reply_to, None);
        assert_eq!(cleared.reply_auto_mention, None);
        let serialized_cleared = serde_json::to_value(&cleared).unwrap();
        assert!(
            serialized_cleared.get("replyAutoMention").is_none(),
            "Draft::reply_auto_mention = None must be omitted from JSON for upgrade_compat"
        );

        // 4. Legacy SendSnapshot JSON without "replyAutoMention" deserializes cleanly, and
        // restore_send preserves an active newer reply while respecting manual mention precedence.
        let legacy_snapshot_json = json!({
            "draft": {
                "revision": 1,
                "text": "failed msg",
                "attachments": [],
                "quotes": [],
                "mentions": ["agent-b"],
                "replyTo": "msg-old"
            },
            "selection": { "delivery": "steer" }
        });
        let legacy_snapshot: SendSnapshot = serde_json::from_value(legacy_snapshot_json).unwrap();
        assert_eq!(legacy_snapshot.draft.reply_auto_mention, None);

        let active_reply = journal
            .save_draft(
                &key,
                Some(cleared.revision),
                DraftEdit {
                    text: "new reply".into(),
                    mentions: vec![],
                    reply_to: Some("msg-new".into()),
                    reply_auto_mention: Some("agent-b".into()),
                    ..DraftEdit::default()
                },
            )
            .await
            .unwrap();
        let failed_op_id = Uuid::new_v4();
        let failed_op = Operation {
            id: failed_op_id,
            host: host.clone(),
            endpoint: "agent".into(),
            method: "send".into(),
            session_id: Some("room-1".into()),
            correlation: serde_json::to_value(&legacy_snapshot).unwrap(),
            draft: None,
            upload: None,
            reference: None,
            receipt: None,
            abandoned: true,
        };
        journal.reserve(&failed_op).await.unwrap();
        let owner = serde_json::to_string(&key).unwrap();
        sqlx::query("UPDATE operations SET draft_owner = ?, abandoned = 1 WHERE id = ?")
            .bind(&owner)
            .bind(failed_op_id.to_string())
            .execute(&journal.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO pending_sends(operation, owner) VALUES (?, ?)")
            .bind(failed_op_id.to_string())
            .bind(&owner)
            .execute(&journal.pool)
            .await
            .unwrap();
        // Restoring merges manual "agent-b" from the failed send, keeps active "msg-new",
        // and drops redundant reply_auto_mention "agent-b" since it is now manually mentioned.
        let merged_restore = journal
            .restore_send(&host, &key, failed_op_id, Some(active_reply.revision))
            .await
            .unwrap();
        assert_eq!(merged_restore.reply_to.as_deref(), Some("msg-new"));
        assert_eq!(merged_restore.mentions, vec!["agent-b"]);
        assert_eq!(merged_restore.reply_auto_mention, None);

        // 5. Send-boundary merge deduplicates manual mention + reply auto-mention cleanly,
        // and ignores orphaned reply_auto_mention when reply_to is absent/empty.
        assert_eq!(
            crate::merge_draft_send_mentions(
                vec!["agent-c".into()],
                Some("msg-a"),
                Some("agent-a".into()),
            ),
            vec!["agent-c", "agent-a"]
        );
        assert_eq!(
            crate::merge_draft_send_mentions(
                vec!["agent-a".into()],
                Some("msg-a"),
                Some("agent-a".into()),
            ),
            vec!["agent-a"]
        );
        assert_eq!(
            crate::merge_draft_send_mentions(vec!["agent-c".into()], None, Some("agent-a".into()),),
            vec!["agent-c"]
        );
    }

    #[tokio::test]
    async fn legacy_drafts_table_without_reply_auto_mention_migrates_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy-drafts.sqlite");
        let dep_id = Uuid::new_v4();
        let key = DraftKey {
            state_domain: "root-1".into(),
            deployment: dep_id,
            namespace: serde_json::from_value(json!([Uuid::new_v4()])).unwrap(),
            export: "agent".into(),
            session_id: "room-legacy".into(),
            editor_id: "composer".into(),
        };
        {
            use sqlx::Connection as _;

            let opts = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true);
            let mut conn = sqlx::SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("CREATE TABLE drafts (owner TEXT PRIMARY KEY, revision INTEGER NOT NULL, text TEXT NOT NULL, consumed INTEGER NOT NULL DEFAULT 0, attachments TEXT NOT NULL DEFAULT '[]', mentions TEXT NOT NULL DEFAULT '[]', reply_to TEXT, quotes TEXT NOT NULL DEFAULT '[]', forwarded TEXT)")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("INSERT INTO drafts(owner, revision, text, consumed, attachments, mentions, reply_to, quotes, forwarded) VALUES (?, 2, 'hi', 0, '[]', '[\"agent-x\"]', 'msg-1', '[]', NULL)")
                .bind(serde_json::to_string(&key).unwrap())
                .execute(&mut conn)
                .await
                .unwrap();
        }
        let journal = Journal::open(&path).await.unwrap();
        let loaded = journal.load_draft(&key).await.unwrap().unwrap();
        assert_eq!(loaded.mentions, vec!["agent-x"]);
        assert_eq!(loaded.reply_to.as_deref(), Some("msg-1"));
        assert_eq!(loaded.reply_auto_mention, None);

        // Save a reply to A with reply_auto_mention = agent-a, then simulate an older
        // client updating reply_to to B and bumping revision without touching the new column.
        let reply_a = journal
            .save_draft(
                &key,
                Some(loaded.revision),
                DraftEdit {
                    text: "reply A".into(),
                    mentions: vec!["agent-c".into()],
                    reply_to: Some("msg-a".into()),
                    reply_auto_mention: Some("agent-a".into()),
                    ..DraftEdit::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(reply_a.reply_auto_mention.as_deref(), Some("agent-a"));

        let owner = serde_json::to_string(&key).unwrap();
        sqlx::query(
            "UPDATE drafts SET text='reply B', mentions='[\"agent-b\"]', reply_to='msg-b', revision=revision+1 WHERE owner=?",
        )
        .bind(&owner)
        .execute(&journal.pool)
        .await
        .unwrap();

        let after_older_edit = journal.load_draft(&key).await.unwrap().unwrap();
        assert_eq!(after_older_edit.revision, reply_a.revision + 1);
        assert_eq!(after_older_edit.reply_to.as_deref(), Some("msg-b"));
        assert_eq!(after_older_edit.mentions, vec!["agent-b"]);
        assert_eq!(after_older_edit.reply_auto_mention, None);

        // Restoring an unsent draft on top of an older-client-edited active draft also
        // discards the stale reply_auto_mention instead of resurrecting agent-a.
        let host = DeploymentRef {
            state_domain: "root-1".into(),
            deployment: dep_id,
            revision: 1,
        };
        let failed_op_id = Uuid::new_v4();
        let snapshot = SendSnapshot {
            draft: Draft {
                revision: 1,
                text: "unsent".into(),
                attachments: vec![],
                quotes: vec![],
                mentions: vec![],
                reply_to: None,
                reply_auto_mention: None,
            },
            selection: json!({ "delivery": "steer" }),
        };
        journal
            .reserve(&Operation {
                id: failed_op_id,
                host: host.clone(),
                endpoint: "agent".into(),
                method: "send".into(),
                session_id: Some("room-legacy".into()),
                correlation: serde_json::to_value(&snapshot).unwrap(),
                draft: None,
                upload: None,
                reference: None,
                receipt: None,
                abandoned: true,
            })
            .await
            .unwrap();
        sqlx::query("UPDATE operations SET draft_owner = ?, abandoned = 1 WHERE id = ?")
            .bind(&owner)
            .bind(failed_op_id.to_string())
            .execute(&journal.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO pending_sends(operation, owner) VALUES (?, ?)")
            .bind(failed_op_id.to_string())
            .bind(&owner)
            .execute(&journal.pool)
            .await
            .unwrap();

        let restored = journal
            .restore_send(&host, &key, failed_op_id, Some(after_older_edit.revision))
            .await
            .unwrap();
        assert_eq!(restored.reply_to.as_deref(), Some("msg-b"));
        assert_eq!(restored.mentions, vec!["agent-b"]);
        assert_eq!(restored.reply_auto_mention, None);
    }
}
