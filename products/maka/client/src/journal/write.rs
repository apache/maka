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

//! Serial durable journal writes, grouped without changing their commit boundaries.
use super::{
    Draft, DraftAttachment, DraftEdit, DraftKey, DraftReference, Operation, accepted_send,
    decode_operation, encode_operation, error, uploaded_attachment, validate_upload,
};
use crate::{Result, SETTINGS_METHODS};
use maka_plugin_core::operation::OperationResult;
use maka_plugin_core::{
    deployment::DeploymentRef,
    operation::{OperationCleanup, OperationOutcome, Receipt, RecoveryRef},
};
use serde_json::Value;
use sqlx::{Row, SqliteConnection, SqlitePool};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub(super) struct Reservation {
    id: String,
    domain: String,
    deployment: String,
    context: String,
    draft_owner: Option<String>,
}
impl Reservation {
    pub(super) fn new(operation: &Operation) -> Result<Self> {
        let context = encode_operation(operation)?;
        let draft_owner = operation
            .draft
            .as_ref()
            .map(|draft| &draft.key)
            .or_else(|| operation.upload.as_ref().map(|upload| &upload.key))
            .map(serde_json::to_string)
            .transpose()
            .map_err(error)?;
        Ok(Self {
            id: operation.id.to_string(),
            domain: operation.host.state_domain.clone(),
            deployment: operation.host.deployment.to_string(),
            context,
            draft_owner,
        })
    }
}

pub(super) enum Command {
    SetRecentWorkspace {
        owner: String,
        path: String,
    },
    SetRecentModel {
        owner: String,
        model: super::RecentModel,
    },
    SaveDraft {
        key: DraftKey,
        expected: Option<u64>,
        edit: DraftEdit,
    },
    Reserve(Reservation),
    ReserveSend {
        reservation: Reservation,
        draft: DraftReference,
    },
    RetrySend {
        original: Uuid,
        reservation: Reservation,
    },
    RestoreSend {
        host: DeploymentRef,
        key: DraftKey,
        original: Uuid,
        expected: Option<u64>,
    },
    DismissSend(Uuid),
    ReserveSettings {
        reservation: Reservation,
        correlation: Value,
    },
    Prepared {
        id: Uuid,
        reference: RecoveryRef,
    },
    DismissControl(Uuid),
    Abandon {
        host: DeploymentRef,
        id: Uuid,
    },
    AbandonUndispatched {
        host: DeploymentRef,
        id: Uuid,
        reference: RecoveryRef,
    },
    Observe {
        id: Uuid,
        draft: Option<DraftReference>,
        receipt: Receipt,
    },
}
pub(super) enum Output {
    Unit,
    RecentWorkspaces(Vec<super::RecentWorkspace>),
    RecentModel(super::RecentModel),
    Draft(Draft),
    Operation(Box<Operation>),
}
pub(super) struct Pending {
    pub command: Command,
    pub reply: oneshot::Sender<Result<Output>>,
}
impl Command {
    async fn execute(self, connection: &mut SqliteConnection) -> Result<Output> {
        match self {
            Self::SetRecentWorkspace { owner, path } => {
                super::workspaces::set(connection, owner, path)
                    .await
                    .map(Output::RecentWorkspaces)
            }
            Self::SetRecentModel { owner, model } => super::model::set(connection, owner, model)
                .await
                .map(Output::RecentModel),
            Self::SaveDraft {
                key,
                expected,
                edit,
            } => save_draft(connection, &key, expected, edit)
                .await
                .map(Output::Draft),
            Self::Reserve(reservation) => reserve(connection, reservation)
                .await
                .map(|()| Output::Unit),
            Self::ReserveSend { reservation, draft } => {
                reserve_send(connection, reservation, &draft).await?;
                Ok(Output::Unit)
            }
            Self::RetrySend {
                original,
                reservation,
            } => {
                retry_send(connection, original, reservation).await?;
                Ok(Output::Unit)
            }
            Self::RestoreSend {
                host,
                key,
                original,
                expected,
            } => restore_send(connection, &host, &key, original, expected)
                .await
                .map(Output::Draft),
            Self::DismissSend(id) => {
                dismiss_send(connection, id).await?;
                Ok(Output::Unit)
            }
            Self::ReserveSettings {
                reservation,
                correlation,
            } => reserve_settings(connection, reservation, correlation)
                .await
                .map(|()| Output::Unit),
            Self::Prepared { id, reference } => prepared(connection, id, &reference)
                .await
                .map(|()| Output::Unit),
            Self::DismissControl(id) => {
                sqlx::query(
                    "INSERT INTO dismissed_controls(operation) VALUES(?) ON CONFLICT DO NOTHING",
                )
                .bind(id.to_string())
                .execute(&mut *connection)
                .await
                .map_err(error)?;
                Ok(Output::Unit)
            }
            Self::Abandon { host, id } => abandon(connection, &host, id)
                .await
                .map(|operation| Output::Operation(Box::new(operation))),
            Self::AbandonUndispatched {
                host,
                id,
                reference,
            } => abandon_undispatched(connection, &host, id, &reference)
                .await
                .map(|()| Output::Unit),
            Self::Observe { id, draft, receipt } => {
                observe(connection, id, draft.as_ref(), &receipt)
                    .await
                    .map(|()| Output::Unit)
            }
        }
    }
}
// Match SQLx SQLite's existing default worker command budget. Waiting callers
// retain ownership until handoff; accepted commands survive observer cancellation.
pub(super) const COMMAND_BUFFER_SIZE: usize = 50;

pub(super) fn start(pool: SqlitePool) -> mpsc::Sender<Pending> {
    let (sender, receiver) = mpsc::channel(COMMAND_BUFFER_SIZE);
    tokio::spawn(run(pool, receiver));
    sender
}
async fn run(pool: SqlitePool, mut receiver: mpsc::Receiver<Pending>) {
    while let Some(first) = receiver.recv().await {
        // Freeze the ready queue: continuous arrival must not postpone commit.
        let ready = receiver.len();
        let mut batch = Vec::with_capacity(ready + 1);
        batch.push(first);
        for _ in 0..ready {
            if let Ok(pending) = receiver.try_recv() {
                batch.push(pending);
            }
        }
        commit_batch(&pool, batch).await;
    }
}
async fn commit_batch(pool: &SqlitePool, batch: Vec<Pending>) {
    let (commands, replies): (Vec<_>, Vec<_>) = batch
        .into_iter()
        .map(|pending| (pending.command, pending.reply))
        .unzip();
    let mut prepared = Vec::with_capacity(commands.len());
    let result: Result<()> = async {
        let mut connection = pool.acquire().await.map_err(error)?;
        let mut transaction = sqlx::Connection::begin_with(&mut *connection, "BEGIN IMMEDIATE")
            .await
            .map_err(error)?;
        let writing: Result<()> = async {
            for command in commands {
                sqlx::query("SAVEPOINT journal_command")
                    .execute(&mut *transaction)
                    .await
                    .map_err(error)?;
                let result = command.execute(&mut transaction).await;
                if let Err(cause) = &result {
                    sqlx::query("ROLLBACK TO journal_command")
                        .execute(&mut *transaction)
                        .await
                        .map_err(|rollback| {
                            format!("{cause}; rolling back journal command: {rollback}")
                        })?;
                }
                sqlx::query("RELEASE journal_command")
                    .execute(&mut *transaction)
                    .await
                    .map_err(error)?;
                prepared.push(result);
            }
            Ok(())
        }
        .await;
        if let Err(cause) = writing {
            return match transaction.rollback().await {
                Ok(()) => Err(cause),
                Err(rollback) => Err(format!("{cause}; rolling back journal writes: {rollback}")),
            };
        }
        transaction
            .commit()
            .await
            .map_err(|cause| format!("client journal committing writes: {cause}"))
    }
    .await;
    match result {
        Ok(()) => {
            for (reply, value) in replies.into_iter().zip(prepared) {
                let _ = reply.send(value);
            }
        }
        Err(cause) => {
            for reply in replies {
                let _ = reply.send(Err(cause.clone()));
            }
        }
    }
}

async fn save_draft(
    connection: &mut SqliteConnection,
    key: &DraftKey,
    expected: Option<u64>,
    edit: DraftEdit,
) -> Result<Draft> {
    if expected.is_some_and(|revision| revision == 0 || revision >= 9_007_199_254_740_991) {
        return Err("invalid draft revision".into());
    }
    let attachments = serde_json::to_string(&edit.attachments).map_err(error)?;
    let mentions = serde_json::to_string(&edit.mentions).map_err(error)?;
    if edit
        .attachments
        .iter()
        .any(|attachment| attachment.id.is_empty() || attachment.name.is_empty())
        || edit
            .attachments
            .iter()
            .enumerate()
            .any(|(index, attachment)| {
                edit.attachments[..index]
                    .iter()
                    .any(|other| other.id == attachment.id)
            })
    {
        return Err("invalid draft attachments".into());
    }
    let encoded_key = serde_json::to_string(key).map_err(error)?;
    let previous =
        sqlx::query("SELECT revision, attachments, quotes, forwarded FROM drafts WHERE owner=?")
            .bind(&encoded_key)
            .fetch_optional(&mut *connection)
            .await
            .map_err(error)?;
    let quotes = match (edit.quotes, expected) {
        (Some(quotes), _) => {
            maka_agent_facts::input::validate_quotes(&quotes)?;
            quotes
        }
        (None, Some(_)) => previous
            .as_ref()
            .map(super::decode_quotes)
            .transpose()?
            .unwrap_or_default(),
        (None, None) => Vec::new(),
    };
    // A save queued before a send receipt may still follow its consumption
    // at this same revision, as text edits already can. Keep its verified
    // metadata available for that CAS; consumed load still returns [].
    let mut admitted: Vec<DraftAttachment> = previous
        .as_ref()
        .map(|row| serde_json::from_str(row.try_get("attachments").map_err(error)?).map_err(error))
        .transpose()?
        .unwrap_or_default();
    for id in &edit.settled_uploads {
        let row = sqlx::query("SELECT context,reference,receipt,abandoned FROM operations WHERE id=? AND domain=? AND deployment=? AND draft_owner=?")
                .bind(id.to_string()).bind(&key.state_domain).bind(key.deployment.to_string())
                .bind(&encoded_key).fetch_optional(&mut *connection).await.map_err(error)?
                .ok_or("original attachment upload not found for this draft")?;
        let original = decode_operation(row)?;
        validate_upload(&original, key)?;
        let attachment = uploaded_attachment(&original)?;
        if let Some(attachment) = attachment {
            admitted.push(attachment);
        }
        sqlx::query("UPDATE operations SET upload_adopted=1 WHERE id=?")
            .bind(id.to_string())
            .execute(&mut *connection)
            .await
            .map_err(error)?;
    }
    if edit
        .attachments
        .iter()
        .any(|attachment| !admitted.contains(attachment))
    {
        return Err("draft attachment differs from its original upload receipt".into());
    }
    let reply_auto_mention = if edit.reply_to.as_deref().is_some_and(|id| !id.is_empty()) {
        edit.reply_auto_mention
            .filter(|mention| !mention.is_empty() && !edit.mentions.contains(mention))
    } else {
        None
    };
    let encoded_reply_auto_mention = super::encode_reply_auto_mention(
        edit.reply_to.as_deref(),
        reply_auto_mention.as_deref(),
        expected,
    )?;
    let (encoded_quotes, forwarded) = super::encode_quotes(&quotes, expected)?;
    let row = if let Some(revision) = expected {
            sqlx::query("UPDATE drafts SET revision=revision+1,text=?,attachments=?,mentions=?,reply_to=?,reply_auto_mention=?,quotes=?,forwarded=?,consumed=0 WHERE owner=? AND revision=? RETURNING revision,text,attachments,mentions,reply_to,reply_auto_mention")
                .bind(edit.text).bind(attachments).bind(mentions).bind(edit.reply_to).bind(encoded_reply_auto_mention).bind(encoded_quotes).bind(forwarded).bind(&encoded_key).bind(revision as i64)
                .fetch_optional(&mut *connection).await.map_err(error)?
        } else {
            sqlx::query("INSERT INTO drafts (owner,revision,text,attachments,mentions,reply_to,reply_auto_mention,quotes,forwarded) VALUES (?,1,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING RETURNING revision,text,attachments,mentions,reply_to,reply_auto_mention")
                .bind(&encoded_key).bind(edit.text).bind(attachments).bind(mentions).bind(edit.reply_to).bind(encoded_reply_auto_mention).bind(encoded_quotes).bind(forwarded)
                .fetch_optional(&mut *connection).await.map_err(error)?
        }.ok_or("draft revision conflicts with a newer saved value")?;
    let saved_mentions: Vec<String> =
        serde_json::from_str(row.try_get("mentions").map_err(error)?).map_err(error)?;
    let saved_reply_auto_mention = super::decode_reply_auto_mention(&row, &saved_mentions)?;
    Ok(Draft {
        quotes,
        revision: row.try_get::<i64, _>("revision").map_err(error)? as u64,
        text: row.try_get("text").map_err(error)?,
        attachments: serde_json::from_str(row.try_get("attachments").map_err(error)?)
            .map_err(error)?,
        mentions: saved_mentions,
        reply_to: row.try_get("reply_to").map_err(error)?,
        reply_auto_mention: saved_reply_auto_mention,
    })
}

async fn reserve(connection: &mut SqliteConnection, reservation: Reservation) -> Result<()> {
    let inserted = sqlx::query(
            "INSERT OR IGNORE INTO operations (id,domain,deployment,context,draft_owner) VALUES (?,?,?,?,?)",
        )
        .bind(reservation.id)
        .bind(&reservation.domain)
        .bind(&reservation.deployment)
        .bind(reservation.context)
        .bind(reservation.draft_owner)
        .execute(&mut *connection)
        .await
        .map_err(error)?;
    if inserted.rows_affected() != 1 {
        return Err("client operation already exists; recover the original attempt".into());
    }
    Ok(())
}

async fn reserve_send(
    connection: &mut SqliteConnection,
    reservation: Reservation,
    draft: &DraftReference,
) -> Result<()> {
    let id = reservation.id.clone();
    let owner = serde_json::to_string(&draft.key).map_err(error)?;
    reserve(connection, reservation).await?;
    let consumed = sqlx::query(
        "UPDATE drafts SET consumed=1,text='',attachments='[]',mentions='[]',reply_to=NULL,reply_auto_mention=NULL,quotes='[]',forwarded=NULL WHERE owner=? AND revision=? AND consumed=0",
    )
    .bind(&owner)
    .bind(draft.revision as i64)
    .execute(&mut *connection)
    .await
    .map_err(error)?;
    if consumed.rows_affected() != 1 {
        return Err("saved draft revision changed before sending".into());
    }
    pending_send(connection, &id, &owner).await?;
    Ok(())
}

async fn retry_send(
    connection: &mut SqliteConnection,
    original: Uuid,
    reservation: Reservation,
) -> Result<()> {
    let row = sqlx::query(
        "SELECT context,reference,receipt,abandoned FROM operations WHERE id=? AND domain=? AND deployment=? AND draft_owner=? AND EXISTS (SELECT 1 FROM pending_sends WHERE operation=operations.id)",
    )
    .bind(original.to_string())
    .bind(&reservation.domain)
    .bind(&reservation.deployment)
    .bind(&reservation.draft_owner)
    .fetch_optional(&mut *connection)
    .await
    .map_err(error)?
    .ok_or("original send is no longer available for retry")?;
    let previous = decode_operation(row)?;
    if !super::retryable_send(&previous) && super::queued_send(&previous).is_none() {
        return Err("original send must be confirmed unsent before retrying".into());
    }
    let id = reservation.id.clone();
    let owner = reservation
        .draft_owner
        .clone()
        .ok_or("send requires a draft owner")?;
    reserve(connection, reservation).await?;
    pending_send(connection, &id, &owner).await?;
    dismiss_send(connection, original).await
}

async fn restore_send(
    connection: &mut SqliteConnection,
    host: &DeploymentRef,
    key: &DraftKey,
    original: Uuid,
    expected: Option<u64>,
) -> Result<Draft> {
    if expected.is_some_and(|revision| revision == 0 || revision >= 9_007_199_254_740_991) {
        return Err("invalid draft revision".into());
    }
    let owner = serde_json::to_string(key).map_err(error)?;
    let row = sqlx::query(
        "SELECT context,reference,receipt,abandoned FROM operations WHERE id=? AND domain=? AND deployment=? AND draft_owner=? AND EXISTS (SELECT 1 FROM pending_sends WHERE operation=operations.id AND owner=?)",
    )
    .bind(original.to_string())
    .bind(&host.state_domain)
    .bind(host.deployment.to_string())
    .bind(&owner)
    .bind(&owner)
    .fetch_optional(&mut *connection)
    .await
    .map_err(error)?
    .ok_or("original send is no longer pending for this draft")?;
    let previous = decode_operation(row)?;
    if previous.method != "send"
        || (!super::retryable_send(&previous) && super::queued_send(&previous).is_none())
    {
        return Err("original send must be confirmed unsent before restoring".into());
    }
    let snapshot: super::SendSnapshot =
        serde_json::from_value(previous.correlation).map_err(error)?;

    let current = sqlx::query(
        "SELECT revision,consumed,text,attachments,mentions,reply_to,reply_auto_mention,quotes,forwarded FROM drafts WHERE owner=?",
    )
    .bind(&owner)
    .fetch_optional(&mut *connection)
    .await
    .map_err(error)?;
    let actual_revision = current
        .as_ref()
        .map(|row| row.try_get::<i64, _>("revision").map(|value| value as u64))
        .transpose()
        .map_err(error)?;
    if actual_revision != expected {
        return Err("draft revision conflicts with a newer saved value".into());
    }
    let (
        existing_text,
        mut next_attachments,
        mut next_mentions,
        existing_reply_to,
        existing_reply_auto_mention,
        mut quotes,
    ) = match current {
        Some(row) if row.try_get::<i64, _>("consumed").map_err(error)? == 0 => {
            let existing_mentions: Vec<String> =
                serde_json::from_str(row.try_get("mentions").map_err(error)?).map_err(error)?;
            let existing_reply_auto_mention =
                super::decode_reply_auto_mention(&row, &existing_mentions)?;
            (
                row.try_get::<String, _>("text").map_err(error)?,
                serde_json::from_str::<Vec<DraftAttachment>>(
                    row.try_get("attachments").map_err(error)?,
                )
                .map_err(error)?,
                existing_mentions,
                row.try_get::<Option<String>, _>("reply_to")
                    .map_err(error)?,
                existing_reply_auto_mention,
                super::decode_quotes(&row)?,
            )
        }
        _ => (
            String::new(),
            Vec::new(),
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    };

    let restored_text = snapshot.draft.text;
    let next_text = if restored_text.is_empty() {
        existing_text
    } else if existing_text.trim().is_empty() || existing_text == restored_text {
        restored_text
    } else {
        format!("{existing_text}\n\n{restored_text}")
    };
    for attachment in snapshot.draft.attachments {
        if !next_attachments
            .iter()
            .any(|existing| existing.id == attachment.id)
        {
            next_attachments.push(attachment);
        }
    }
    for mention in snapshot.draft.mentions {
        if !next_mentions.contains(&mention) {
            next_mentions.push(mention);
        }
    }
    for quote in snapshot.draft.quotes {
        if quote.is_reply {
            if !quotes.iter().any(|existing| existing.is_reply) {
                quotes.insert(0, quote);
            }
            continue;
        }
        let present = match &quote.transcript {
            Some(card) => quotes
                .iter()
                .any(|q| q.transcript.as_ref().is_some_and(|t| t.id == card.id)),
            None => quotes.contains(&quote),
        };
        if !present {
            quotes.push(quote);
        }
    }
    maka_agent_facts::input::validate_quotes(&quotes)?;
    let (encoded_quotes, forwarded) = super::encode_quotes(&quotes, expected)?;
    let (next_reply_to, next_reply_auto_mention) = if existing_reply_to
        .as_deref()
        .is_some_and(|id| !id.is_empty())
    {
        (existing_reply_to, existing_reply_auto_mention)
    } else {
        (snapshot.draft.reply_to, snapshot.draft.reply_auto_mention)
    };
    let next_reply_auto_mention = if next_reply_to.as_deref().is_some_and(|id| !id.is_empty()) {
        next_reply_auto_mention
            .filter(|mention| !mention.is_empty() && !next_mentions.contains(mention))
    } else {
        None
    };
    let encoded_reply_auto_mention = super::encode_reply_auto_mention(
        next_reply_to.as_deref(),
        next_reply_auto_mention.as_deref(),
        expected,
    )?;
    let encoded_attachments = serde_json::to_string(&next_attachments).map_err(error)?;
    let encoded_mentions = serde_json::to_string(&next_mentions).map_err(error)?;

    let saved = if let Some(revision) = expected {
        sqlx::query(
            "UPDATE drafts SET revision=revision+1,text=?,attachments=?,mentions=?,reply_to=?,reply_auto_mention=?,quotes=?,forwarded=?,consumed=0 WHERE owner=? AND revision=? RETURNING revision,text,attachments,mentions,reply_to,reply_auto_mention",
        )
        .bind(&next_text)
        .bind(&encoded_attachments)
        .bind(&encoded_mentions)
        .bind(&next_reply_to)
        .bind(&encoded_reply_auto_mention)
        .bind(&encoded_quotes)
        .bind(&forwarded)
        .bind(&owner)
        .bind(revision as i64)
        .fetch_optional(&mut *connection)
        .await
        .map_err(error)?
    } else {
        sqlx::query(
            "INSERT INTO drafts (owner,revision,text,attachments,mentions,reply_to,reply_auto_mention,quotes,forwarded) VALUES (?,1,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING RETURNING revision,text,attachments,mentions,reply_to,reply_auto_mention",
        )
        .bind(&owner)
        .bind(&next_text)
        .bind(&encoded_attachments)
        .bind(&encoded_mentions)
        .bind(&next_reply_to)
        .bind(&encoded_reply_auto_mention)
        .bind(&encoded_quotes)
        .bind(&forwarded)
        .fetch_optional(&mut *connection)
        .await
        .map_err(error)?
    }
    .ok_or("draft revision conflicts with a newer saved value")?;

    dismiss_send(connection, original).await?;

    let saved_mentions: Vec<String> =
        serde_json::from_str(saved.try_get("mentions").map_err(error)?).map_err(error)?;
    let saved_reply_auto_mention = super::decode_reply_auto_mention(&saved, &saved_mentions)?;
    Ok(Draft {
        quotes,
        revision: saved.try_get::<i64, _>("revision").map_err(error)? as u64,
        text: saved.try_get("text").map_err(error)?,
        attachments: serde_json::from_str(saved.try_get("attachments").map_err(error)?)
            .map_err(error)?,
        mentions: saved_mentions,
        reply_to: saved.try_get("reply_to").map_err(error)?,
        reply_auto_mention: saved_reply_auto_mention,
    })
}

async fn dismiss_send(connection: &mut SqliteConnection, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM pending_sends WHERE operation=?")
        .bind(id.to_string())
        .execute(&mut *connection)
        .await
        .map_err(error)?;
    Ok(())
}

async fn pending_send(connection: &mut SqliteConnection, id: &str, owner: &str) -> Result<()> {
    sqlx::query("INSERT INTO pending_sends(operation,owner) VALUES(?,?)")
        .bind(id)
        .bind(owner)
        .execute(&mut *connection)
        .await
        .map_err(error)?;
    Ok(())
}

async fn reserve_settings(
    connection: &mut SqliteConnection,
    reservation: Reservation,
    correlation: Value,
) -> Result<()> {
    let inserted = sqlx::query(concat!(
            "INSERT OR IGNORE INTO operations (id,domain,deployment,context,draft_owner) SELECT ?,?,?,?,NULL WHERE NOT EXISTS (SELECT 1 FROM operations WHERE domain=? AND deployment=? AND ",
            settings_owner_sql!(),
            " AND (receipt IS NULL OR json_extract(receipt,'$.outcome.kind') IN ('unresolved','unknown') OR json_extract(receipt,'$.cleanup.kind') != 'confirmed') AND abandoned=0)"
        ))
            .bind(reservation.id)
            .bind(&reservation.domain)
            .bind(&reservation.deployment)
            .bind(reservation.context)
            .bind(&reservation.domain)
            .bind(&reservation.deployment)
            .bind(serde_json::to_string(&[correlation]).map_err(error)?)
            .bind(serde_json::to_string(&SETTINGS_METHODS).map_err(error)?)
            .execute(&mut *connection)
            .await
            .map_err(error)?;
    if inserted.rows_affected() != 1 {
        return Err("settings operation already exists or has an unresolved original".into());
    }
    Ok(())
}

async fn prepared(
    connection: &mut SqliteConnection,
    id: Uuid,
    reference: &RecoveryRef,
) -> Result<()> {
    let encoded = serde_json::to_string(reference).map_err(error)?;
    let updated = sqlx::query(
        "UPDATE operations SET reference=? WHERE id=? AND reference IS NULL AND abandoned=0",
    )
    .bind(encoded)
    .bind(id.to_string())
    .execute(&mut *connection)
    .await
    .map_err(error)?;
    if updated.rows_affected() != 1 {
        return Err("original client preparation was already recorded or is unavailable".into());
    }
    Ok(())
}

async fn abandon(
    connection: &mut SqliteConnection,
    host: &DeploymentRef,
    id: Uuid,
) -> Result<Operation> {
    sqlx::query("UPDATE operations SET abandoned=1 WHERE id=? AND domain=? AND deployment=? AND reference IS NULL AND receipt IS NULL")
            .bind(id.to_string()).bind(&host.state_domain).bind(host.deployment.to_string())
            .execute(&mut *connection).await.map_err(error)?;
    let row = sqlx::query("SELECT context,reference,receipt,abandoned FROM operations WHERE id=? AND domain=? AND deployment=?")
            .bind(id.to_string()).bind(&host.state_domain).bind(host.deployment.to_string())
            .fetch_optional(&mut *connection).await.map_err(error)?
            .ok_or("original client operation not found for this Host")?;
    decode_operation(row)
}

async fn abandon_undispatched(
    connection: &mut SqliteConnection,
    host: &DeploymentRef,
    id: Uuid,
    reference: &RecoveryRef,
) -> Result<()> {
    // The prepare observer may have disappeared before its reference write.
    // This same fence also rejects that write if it arrives after the abort.
    let updated = sqlx::query("UPDATE operations SET abandoned=1 WHERE id=? AND domain=? AND deployment=? AND (reference IS NULL OR reference=?) AND receipt IS NULL")
            .bind(id.to_string()).bind(&host.state_domain).bind(host.deployment.to_string())
            .bind(serde_json::to_string(reference).map_err(error)?)
            .execute(&mut *connection).await.map_err(error)?;
    if updated.rows_affected() != 1 {
        return Err("original undispatched preparation is unavailable".into());
    }
    Ok(())
}

async fn observe(
    connection: &mut SqliteConnection,
    id: Uuid,
    draft: Option<&DraftReference>,
    receipt: &Receipt,
) -> Result<()> {
    let Receipt::Recorded { .. } = receipt else {
        // Transport observations cannot erase provider knowledge.
        return Ok(());
    };
    let row = sqlx::query("SELECT receipt FROM operations WHERE id=?")
        .bind(id.to_string())
        .fetch_one(&mut *connection)
        .await
        .map_err(error)?;
    let previous: Option<Receipt> = row
        .try_get::<Option<&str>, _>("receipt")
        .map_err(error)?
        .map(serde_json::from_str)
        .transpose()
        .map_err(error)?;
    let mut next = receipt.clone();
    if let Some(Receipt::Recorded {
        outcome: before,
        cleanup: previous_cleanup,
    }) = previous
    {
        let Receipt::Recorded { outcome, cleanup } = &mut next else {
            unreachable!()
        };
        match (&before, &*outcome) {
            (old, new) if old == new => {}
            (OperationOutcome::Unresolved, _)
            | (
                OperationOutcome::Unknown { .. },
                OperationOutcome::Returned { .. } | OperationOutcome::NotExecuted { .. },
            ) => {}
            // Delayed snapshots may not erase newer knowledge, but may still
            // carry an independent cleanup confirmation.
            (_, OperationOutcome::Unresolved)
            | (
                OperationOutcome::Returned { .. } | OperationOutcome::NotExecuted { .. },
                OperationOutcome::Unknown { .. },
            ) => *outcome = before,
            _ => return Err("original operation returned conflicting receipts".into()),
        }
        match (&previous_cleanup, &*cleanup) {
            (old, new) if old == new => {}
            (OperationCleanup::Unconfirmed, _)
            | (OperationCleanup::Failed { .. }, OperationCleanup::Confirmed) => {}
            (OperationCleanup::Confirmed, _)
            | (OperationCleanup::Failed { .. }, OperationCleanup::Unconfirmed) => {
                *cleanup = previous_cleanup
            }
            _ => return Err("original operation returned conflicting cleanup evidence".into()),
        }
    }
    sqlx::query("UPDATE operations SET receipt=? WHERE id=?")
        .bind(serde_json::to_string(&next).map_err(error)?)
        .bind(id.to_string())
        .execute(&mut *connection)
        .await
        .map_err(error)?;
    if let Some(draft) = draft
        && accepted_send(&next, &draft.key.session_id)
        && matches!(&next, Receipt::Recorded { outcome: OperationOutcome::Returned { result: OperationResult::Success { value } }, .. } if matches!(value["kind"].as_str(), Some("started" | "posted")))
    {
        dismiss_send(connection, id).await?;
    }
    Ok(())
}
