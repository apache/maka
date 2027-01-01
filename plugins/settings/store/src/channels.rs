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

pub use crate::channel_media::{
    ChannelAttachmentKind, ChannelAttachmentRef, ChannelMediaCapabilities, ChannelMediaGetResult,
    ChannelMediaPutResult, MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE, MAX_CHANNEL_MEDIA_BYTES,
    format_degraded_attachment_notice,
};
use crate::channel_media::{
    collect_media_ids_from_query, delete_account_media, delete_stale_generation_media,
    delete_unreferenced_media, parse_attachments_json, strip_stale_generation_attachments,
    unlink_media_files_async,
};
use crate::{ConfigError, ConfigurationStore, Result, TransactionMode};
use maka_plugin_core::composition::InstanceId;
use rusqlite::{Connection, OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const VAULT_PACKAGE: &str = "maka.host.channels";
const VAULT_KEY: &str = "credentials";
const CONFIG_LIMIT_BYTES: usize = 16 * 1024;
pub const PAYLOAD_LIMIT_BYTES: usize = 64 * 1024;
const MAX_OUTBOX_CHUNKS: usize = 16;
const TRUNCATED_SUFFIX: &str = "\n...[truncated]";
const SECRET_LIMIT_BYTES: usize = 256 * 1024;
const DETAIL_LIMIT_BYTES: usize = 1024;
const MAX_PAIRINGS_PER_ACCOUNT: i64 = 1000;
const MAX_PENDING_INBOX: i64 = 1024;
pub const MAX_RETAINED_TERMINAL_INBOX: i64 = 512;
pub const MAX_RETAINED_REJECTED_INBOX: i64 = 512;
pub const MAX_UNACKED_TERMINAL_FEEDBACK: i64 = 32;
pub const MAX_RETAINED_TERMINAL_OUTBOX: i64 = 512;
pub const MAX_PENDING_PROACTIVE_MESSAGES: i64 = 32;
pub const MAX_PENDING_INTERACTION_MESSAGES: i64 = 32;
pub const MAX_OUTBOX_ATTEMPTS: u32 = 8;
const RETRY_BASE_DELAY_MS: i64 = 2_000;
const RETRY_MAX_DELAY_MS: i64 = 60_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelKindSummary")]
pub struct ChannelKindSummary {
    pub channel_kind: String,
    pub account_count: u64,
    pub enabled_count: u64,
    pub connected_count: u64,
    pub pending_pairings_count: u64,
    pub approved_pairings_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelsSummary")]
pub struct ChannelsSummary {
    pub configured: bool,
    pub total_accounts: u64,
    pub enabled_accounts: u64,
    pub connected_accounts: u64,
    pub pending_pairings: u64,
    pub approved_pairings: u64,
    pub by_kind: Vec<ChannelKindSummary>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannel")]
pub struct Channel {
    pub id: Uuid,
    pub revision: u64,
    pub generation: u64,
    pub installation_id: InstanceId,
    pub provider_package: String,
    pub channel_kind: String,
    pub enabled: bool,
    pub config: Value,
    pub credential_configured: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    pub updated_at: u64,
    pub pairings: Vec<Pairing>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelPairing")]
pub struct Pairing {
    pub conversation_id: String,
    pub sender_id: String,
    pub decision: PairingDecision,
    pub generation: u64,
    pub reply_delivered: bool,
    #[serde(default)]
    pub proactive_enabled: bool,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsChannelPairingDecision")]
pub enum PairingDecision {
    Pending,
    Approved,
    Denied,
}

impl PairingDecision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "denied" => Ok(Self::Denied),
            _ => Err(invalid()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelSave")]
pub struct Save {
    pub id: Uuid,
    pub expected_revision: u64,
    pub installation_id: InstanceId,
    pub provider_package: String,
    pub channel_kind: String,
    pub enabled: bool,
    pub config: Value,
    pub credential: CredentialAction,
    #[serde(default)]
    pub reset_generation: bool,
    #[serde(default)]
    pub reset_pairings: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "SettingsChannelCredentialAction")]
pub enum CredentialAction {
    Keep,
    Replace,
    Delete,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelRemove")]
pub struct Remove {
    pub id: Uuid,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelPair")]
pub struct Pair {
    pub id: Uuid,
    pub expected_revision: u64,
    pub conversation_id: String,
    pub sender_id: String,
    pub decision: PairingDecision,
    #[serde(default)]
    pub proactive_enabled: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "SettingsChannelBumpGeneration")]
pub struct BumpGeneration {
    pub id: Uuid,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "SettingsChannelUpdated")]
pub enum Updated {
    Applied { revision: u64, generation: u64 },
    Conflict,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelWorkerAccount")]
pub struct WorkerAccount {
    pub id: Uuid,
    pub revision: u64,
    pub generation: u64,
    pub installation_id: InstanceId,
    pub provider_package: String,
    pub channel_kind: String,
    pub config: Value,
    pub credential_configured: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ChannelFeedbackStage")]
pub enum FeedbackStage {
    Accepted,
    Typing,
    Completed,
    Failed,
}

impl FeedbackStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Typing => "typing",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "accepted" => Ok(Self::Accepted),
            "typing" => Ok(Self::Typing),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            _ => Err(invalid()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxFinalStatus {
    Completed,
    Failed,
    Rejected,
}

impl InboxFinalStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
        }
    }

    fn feedback_stage(self) -> FeedbackStage {
        match self {
            Self::Completed => FeedbackStage::Completed,
            Self::Failed | Self::Rejected => FeedbackStage::Failed,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Incoming {
    pub conversation_id: String,
    pub sender_id: String,
    pub external_message_id: String,
    pub text: String,
    pub attachments: Vec<ChannelAttachmentRef>,
    pub reply_target: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelAdmission")]
pub enum Admission {
    Accepted {
        sequence: i64,
        feedback_stage: FeedbackStage,
    },
    Duplicate,
    PairingRequired,
    Denied,
    Backpressure,
    Revoked,
    StaleGeneration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInboxOrigin {
    pub channel_kind: String,
    pub conversation_id: String,
    pub sender_id: String,
    pub reply_target: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingInbox {
    pub sequence: i64,
    pub account_id: Uuid,
    pub generation: u64,
    pub conversation_id: String,
    pub sender_id: String,
    pub text: String,
    pub attachments: Vec<ChannelAttachmentRef>,
    pub reply_target: Value,
    pub operation_id: Uuid,
    pub session_id: Option<String>,
    pub submitted: Option<(String, String)>,
    pub outbox_cursor: u64,
    pub feedback_stage: FeedbackStage,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProactiveTargets {
    pub unanchored: usize,
    pub min_cursor: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProactiveRecipient {
    pub conversation_id: String,
    pub sender_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionEnqueueResult {
    Enqueued,
    AlreadyExists,
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionDelivery {
    Pending { updated_at: u64 },
    Delivered { delivered_at: u64 },
    FailedTerminal,
}

pub fn derive_respond_operation_id(
    inbox_operation_id: Uuid,
    session_id: &str,
    request_id: &str,
) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"maka.channel.respond.v1\0");
    hasher.update(inbox_operation_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(session_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(request_id.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelOutboxItem")]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: Uuid,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_sequence: Option<i64>,
    pub baka_outbox_sequence: u64,
    pub chunk_index: u32,
    pub conversation_id: String,
    pub sender_id: String,
    pub reply_target: Value,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChannelAttachmentRef>,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelFeedbackSnapshot")]
pub struct FeedbackSnapshot {
    pub sequence: i64,
    pub conversation_id: String,
    pub sender_id: String,
    pub reply_target: Value,
    pub stage: FeedbackStage,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ChannelOutboxAckOutcome")]
pub enum OutboxAckOutcome {
    Delivered,
    RetryableFailure,
    TerminalFailure,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelRuntimeFenceResult")]
pub enum FenceResult {
    Applied,
    StaleGeneration,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelCredentialReadResult")]
pub enum CredentialReadResult {
    Found {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
        generation: u64,
    },
    StaleGeneration,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelOutboxPullResult")]
pub enum OutboxPullResult {
    Ready {
        items: Vec<OutboxItem>,
        feedback: Vec<FeedbackSnapshot>,
    },
    StaleGeneration,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelOutboxAckResult")]
pub enum OutboxAckResult {
    Updated {
        status: String,
        attempts: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_attempt_at: Option<u64>,
    },
    NotFound,
    StaleGeneration,
    Revoked,
}

pub(crate) enum AccountFence {
    Active { generation: u64 },
    StaleGeneration,
    Revoked,
}

fn invalid() -> ConfigError {
    ConfigError::Invalid("invalid channel configuration".into())
}

pub(crate) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn identifier(v: &str) -> bool {
    !v.is_empty() && v.len() <= 512 && !v.chars().any(char::is_control)
}

fn valid_kind(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 128
        && v.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
}

pub(crate) fn valid_package_id(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 128
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn valid_detail(v: &Option<String>) -> bool {
    v.as_deref()
        .is_none_or(|t| t.len() <= DETAIL_LIMIT_BYTES && !t.chars().any(char::is_control))
}

fn floor_char_boundary(s: &str, max: usize) -> usize {
    if max >= s.len() {
        return s.len();
    }
    let mut i = max;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn split_utf8_chunks(text: &str, max_bytes: usize, max_chunks: usize) -> Vec<String> {
    if text.is_empty() || max_bytes == 0 || max_chunks == 0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut rest = text;
    while !rest.is_empty() && chunks.len() < max_chunks {
        if rest.len() <= max_bytes {
            chunks.push(rest.to_owned());
            break;
        }
        if chunks.len() + 1 == max_chunks {
            let budget = max_bytes.saturating_sub(TRUNCATED_SUFFIX.len());
            let cut = floor_char_boundary(rest, budget);
            let mut out = String::with_capacity(cut + TRUNCATED_SUFFIX.len());
            out.push_str(&rest[..cut]);
            out.push_str(TRUNCATED_SUFFIX);
            chunks.push(out);
            break;
        }
        let mut cut = floor_char_boundary(rest, max_bytes);
        if cut == 0 {
            cut = rest.chars().next().map_or(0, char::len_utf8);
        }
        chunks.push(rest[..cut].to_owned());
        rest = &rest[cut..];
    }
    chunks
}

fn retry_backoff_ms(outbox_id: i64, attempt: u32, now: i64) -> i64 {
    let shift = attempt.saturating_sub(1).min(10);
    let base = RETRY_BASE_DELAY_MS
        .saturating_mul(1_i64 << shift)
        .min(RETRY_MAX_DELAY_MS);
    let jitter_span = (base / 4).max(1);
    let mix = (outbox_id as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(u64::from(attempt).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .wrapping_add(now as u64);
    let jitter = (mix % (jitter_span as u64)) as i64;
    base.saturating_add(jitter)
}

fn current_meta(tx: &Connection, dep: Uuid, id: Uuid) -> Result<Option<(u64, u64)>> {
    tx.query_row(
        "SELECT revision, generation FROM channel_accounts WHERE id = ? AND deployment = ? AND deleted = 0",
        params![id.to_string(), dep.to_string()],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )
    .optional()?
    .map(|(rev, generation)| {
        Ok((
            crate::database::unsigned(rev)?,
            crate::database::unsigned(generation)?,
        ))
    })
    .transpose()
}

pub(crate) fn check_fence(
    tx: &Connection,
    deployment: Uuid,
    provider_package: Option<&str>,
    id: Uuid,
    generation: u64,
) -> Result<AccountFence> {
    let row: Option<(i64, bool, bool, String)> = tx
        .query_row(
            "SELECT generation, enabled, deleted, provider_package
             FROM channel_accounts WHERE id = ? AND deployment = ?",
            params![id.to_string(), deployment.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((db_gen, enabled, deleted, db_provider)) = row else {
        return Ok(AccountFence::Revoked);
    };
    if deleted || !enabled {
        return Ok(AccountFence::Revoked);
    }
    if provider_package.is_some_and(|expected| expected != db_provider) {
        return Ok(AccountFence::Revoked);
    }
    let db_gen = crate::database::unsigned(db_gen)?;
    if db_gen != generation {
        return Ok(AccountFence::StaleGeneration);
    }
    Ok(AccountFence::Active { generation: db_gen })
}

pub(crate) fn is_active(
    tx: &Connection,
    deployment: Uuid,
    id: Uuid,
    generation: u64,
) -> Result<bool> {
    Ok(matches!(
        check_fence(tx, deployment, None, id, generation)?,
        AccountFence::Active { .. }
    ))
}

fn resolve_staged_attachments(
    tx: &Connection,
    account_id: &str,
    generation: u64,
    direction: &str,
    input: &[ChannelAttachmentRef],
) -> Result<Vec<ChannelAttachmentRef>> {
    if input.len() > MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE {
        return Err(invalid());
    }
    let mut resolved = Vec::with_capacity(input.len());
    let mut seen = std::collections::HashSet::with_capacity(input.len());
    let mut stmt = tx.prepare_cached(
        "SELECT name, mime_type, bytes, kind
         FROM channel_media
         WHERE id = ? AND account_id = ? AND generation = ? AND direction = ?",
    )?;
    for att in input {
        if !seen.insert(att.media_id) {
            return Err(invalid());
        }
        let row = stmt
            .query_row(
                params![
                    att.media_id.to_string(),
                    account_id,
                    generation as i64,
                    direction
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((name, mime_type, bytes, kind)) = row else {
            return Err(invalid());
        };
        resolved.push(ChannelAttachmentRef {
            media_id: att.media_id,
            name,
            mime_type,
            bytes: crate::database::unsigned(bytes)?,
            kind: ChannelAttachmentKind::parse(&kind)?,
        });
    }
    Ok(resolved)
}

fn media_ids_from_json(raw: &str) -> Vec<Uuid> {
    parse_attachments_json(raw)
        .map(|items| items.into_iter().map(|a| a.media_id).collect())
        .unwrap_or_default()
}

fn read_secret(tx: &Connection, id: Uuid) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT secret FROM plugin_credentials WHERE package_id = ? AND scope_id = ? AND key = ?",
            params![VAULT_PACKAGE, id.to_string(), VAULT_KEY],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

fn telegram_bot_id(raw: &str) -> Option<u128> {
    #[derive(Deserialize)]
    struct Credential {
        token: String,
    }
    let credential: Credential;
    let token = if raw.trim_start().starts_with('{') {
        credential = serde_json::from_str(raw).ok()?;
        &credential.token
    } else {
        raw
    };
    let (id, secret) = token.trim().split_once(':')?;
    if !(1..=20).contains(&id.len())
        || !id.bytes().all(|b| b.is_ascii_digit())
        || !(16..=256).contains(&secret.len())
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    id.parse().ok()
}

fn telegram_bot_changed(
    tx: &Connection,
    provider: &str,
    id: Uuid,
    replacement: Option<&str>,
) -> Result<bool> {
    let ("maka.channel.telegram", Some(raw)) = (provider, replacement) else {
        return Ok(false);
    };
    let Some(next) = telegram_bot_id(raw) else {
        return Ok(true);
    };
    Ok(read_secret(tx, id)?.as_deref().and_then(telegram_bot_id) != Some(next))
}

fn has_secret(tx: &Connection, id: Uuid) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM plugin_credentials WHERE package_id = ? AND scope_id = ? AND key = ? AND secret IS NOT NULL)",
        params![VAULT_PACKAGE, id.to_string(), VAULT_KEY],
        |r| r.get(0),
    )?)
}

fn write_secret(tx: &Connection, id: Uuid, secret: Option<&str>) -> Result<()> {
    match secret {
        Some(value) => tx.execute(
            "INSERT INTO plugin_credentials(package_id, scope_id, key, revision, secret) VALUES(?, ?, ?, 1, ?)
             ON CONFLICT(package_id, scope_id, key) DO UPDATE SET revision = revision + 1, secret = excluded.secret",
            params![VAULT_PACKAGE, id.to_string(), VAULT_KEY, value],
        )?,
        None => tx.execute(
            "DELETE FROM plugin_credentials WHERE package_id = ? AND scope_id = ? AND key = ?",
            params![VAULT_PACKAGE, id.to_string(), VAULT_KEY],
        )?,
    };
    crate::vault::advance(tx)?;
    Ok(())
}

fn map_worker(tx: &Connection, r: &Row<'_>) -> Result<WorkerAccount> {
    let id = Uuid::parse_str(&r.get::<_, String>(0)?).map_err(|_| invalid())?;
    Ok(WorkerAccount {
        id,
        revision: crate::database::unsigned(r.get::<_, i64>(1)?)?,
        generation: crate::database::unsigned(r.get::<_, i64>(2)?)?,
        installation_id: serde_json::from_str(&r.get::<_, String>(3)?)?,
        provider_package: r.get(4)?,
        channel_kind: r.get(5)?,
        config: serde_json::from_str(&r.get::<_, String>(6)?)?,
        credential_configured: has_secret(tx, id)?,
        status: r.get(7)?,
        status_detail: r.get(8)?,
        updated_at: crate::database::unsigned(r.get::<_, i64>(9)?)?,
    })
}

fn prune_terminal_outbox(tx: &Connection, id: Uuid) -> Result<()> {
    let id_str = id.to_string();
    let cutoff: Option<i64> = tx
        .query_row(
            "SELECT id FROM channel_outbox
             WHERE account_id = ? AND status IN ('delivered', 'failed_terminal')
             ORDER BY id DESC LIMIT 1 OFFSET ?",
            params![&id_str, MAX_RETAINED_TERMINAL_OUTBOX],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(cutoff) = cutoff {
        tx.execute(
            "DELETE FROM channel_outbox
             WHERE account_id = ? AND status IN ('delivered', 'failed_terminal') AND id <= ?",
            params![&id_str, cutoff],
        )?;
    }
    Ok(())
}

fn expire_excess_unacked_feedback(tx: &Connection, id_str: &str, now: i64) -> Result<()> {
    let cutoff: Option<i64> = tx
        .query_row(
            "SELECT sequence FROM channel_inbox
             WHERE account_id = ?
               AND feedback_acked = 0
               AND status IN ('completed', 'failed')
             ORDER BY sequence DESC LIMIT 1 OFFSET ?",
            params![id_str, MAX_UNACKED_TERMINAL_FEEDBACK],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(cutoff) = cutoff {
        tx.execute(
            "UPDATE channel_inbox
             SET feedback_acked = 1, reply_target = '{}', updated_at = ?
             WHERE account_id = ?
               AND feedback_acked = 0
               AND status IN ('completed', 'failed')
               AND sequence <= ?",
            params![now, id_str, cutoff],
        )?;
    }
    Ok(())
}

fn prune_rejected_inbox(tx: &Connection, id: Uuid) -> Result<()> {
    let id_str = id.to_string();
    // Repeating the partial-index predicate lets SQLite prove index eligibility.
    let cutoff: Option<i64> = tx
        .query_row(
            "SELECT sequence FROM channel_inbox
             WHERE account_id = ?
               AND status IN ('completed', 'failed', 'rejected')
               AND status = 'rejected'
             ORDER BY sequence DESC LIMIT 1 OFFSET ?",
            params![&id_str, MAX_RETAINED_REJECTED_INBOX],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(cutoff) = cutoff {
        tx.execute(
            "DELETE FROM channel_inbox
             WHERE account_id = ?
               AND status IN ('completed', 'failed', 'rejected')
               AND status = 'rejected'
               AND feedback_acked = 1
               AND sequence <= ?
               AND NOT EXISTS (
                   SELECT 1 FROM channel_outbox o WHERE o.inbox_sequence = channel_inbox.sequence
               )",
            params![&id_str, cutoff],
        )?;
    }
    Ok(())
}

fn prune_terminal_inbox(tx: &Connection, id: Uuid, now: i64) -> Result<()> {
    let id_str = id.to_string();
    expire_excess_unacked_feedback(tx, &id_str, now)?;
    let cutoff: Option<i64> = tx
        .query_row(
            "SELECT sequence FROM channel_inbox
             WHERE account_id = ?
               AND status IN ('completed', 'failed', 'rejected')
               AND status <> 'rejected'
             ORDER BY sequence DESC LIMIT 1 OFFSET ?",
            params![&id_str, MAX_RETAINED_TERMINAL_INBOX],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(cutoff) = cutoff {
        tx.execute(
            "DELETE FROM channel_inbox
             WHERE account_id = ?
               AND status IN ('completed', 'failed', 'rejected')
               AND status <> 'rejected'
               AND feedback_acked = 1
               AND sequence <= ?
               AND NOT EXISTS (
                   SELECT 1 FROM channel_outbox o WHERE o.inbox_sequence = channel_inbox.sequence
               )",
            params![&id_str, cutoff],
        )?;
    }
    prune_rejected_inbox(tx, id)
}

fn prune_terminal_history(tx: &Connection, id: Uuid, now: i64) -> Result<()> {
    prune_terminal_outbox(tx, id)?;
    prune_terminal_inbox(tx, id, now)
}

fn advance_pending_pairings(tx: &Connection, account: &str, generation: u64) -> Result<()> {
    tx.execute(
        "UPDATE channel_pairings SET generation = ?1
         WHERE account_id = ?2 AND decision = 'pending' AND generation = ?1 - 1",
        params![generation as i64, account],
    )?;
    Ok(())
}

fn close_pending(tx: &Connection, id: Uuid, now: i64) -> Result<Vec<Uuid>> {
    let id_str = id.to_string();
    let mut media_ids = collect_media_ids_from_query(
        tx,
        "SELECT attachments_json FROM channel_inbox
         WHERE account_id = ? AND status IN ('queued', 'dispatched') AND attachments_json != '[]'",
        [&id_str],
    )?;
    media_ids.extend(collect_media_ids_from_query(
        tx,
        "SELECT attachments_json FROM channel_outbox
         WHERE account_id = ? AND status = 'pending' AND attachments_json != '[]'",
        [&id_str],
    )?);
    tx.execute(
        "UPDATE channel_inbox SET text = '', attachments_json = '[]', reply_target = '{}', status = 'rejected',
         feedback_stage = 'failed', feedback_acked = 1, updated_at = ?
         WHERE account_id = ? AND status IN ('queued', 'dispatched')",
        params![now, &id_str],
    )?;
    tx.execute(
        "UPDATE channel_outbox SET text = '', attachments_json = '[]', status = 'failed_terminal',
         last_error = COALESCE(last_error, 'account_reset'), next_attempt_at = ?, updated_at = ?
         WHERE account_id = ? AND status = 'pending'",
        params![now, now, &id_str],
    )?;
    prune_terminal_history(tx, id, now)?;
    delete_unreferenced_media(tx, &id_str, &media_ids)
}

const INTERACTION_TURN_OUTBOX_PREFIX: &str = "interaction:turn:";

fn reset_proactive(
    tx: &Connection,
    id_str: &str,
    pairing: Option<(&str, &str)>,
    reason: &str,
    clear_active_turn_interactions: bool,
    now: i64,
) -> Result<Vec<Uuid>> {
    let (conv, sender) = pairing.unzip();
    let media_ids = if clear_active_turn_interactions {
        let ids = collect_media_ids_from_query(
            tx,
            "SELECT attachments_json FROM channel_outbox
             WHERE account_id = ?1 AND inbox_sequence IS NULL AND status = 'pending'
               AND attachments_json != '[]'
               AND (?2 IS NULL OR (conversation_id = ?2 AND sender_id = ?3))",
            params![id_str, conv, sender],
        )?;
        tx.execute(
            "UPDATE channel_outbox SET text = '', attachments_json = '[]', status = 'failed_terminal',
             last_error = COALESCE(last_error, ?1), next_attempt_at = ?2, updated_at = ?2
             WHERE account_id = ?3 AND inbox_sequence IS NULL AND status = 'pending'
               AND (?4 IS NULL OR (conversation_id = ?4 AND sender_id = ?5))",
            params![reason, now, id_str, conv, sender],
        )?;
        ids
    } else {
        let interaction_pattern = format!("{INTERACTION_TURN_OUTBOX_PREFIX}%");
        let ids = collect_media_ids_from_query(
            tx,
            "SELECT attachments_json FROM channel_outbox
             WHERE account_id = ?1 AND inbox_sequence IS NULL AND status = 'pending'
               AND attachments_json != '[]'
               AND baka_session_id NOT LIKE ?4
               AND (?2 IS NULL OR (conversation_id = ?2 AND sender_id = ?3))",
            params![id_str, conv, sender, &interaction_pattern],
        )?;
        tx.execute(
            "UPDATE channel_outbox SET text = '', attachments_json = '[]', status = 'failed_terminal',
             last_error = COALESCE(last_error, ?1), next_attempt_at = ?2, updated_at = ?2
             WHERE account_id = ?3 AND inbox_sequence IS NULL AND status = 'pending'
               AND baka_session_id NOT LIKE ?6
               AND (?4 IS NULL OR (conversation_id = ?4 AND sender_id = ?5))",
            params![reason, now, id_str, conv, sender, &interaction_pattern],
        )?;
        ids
    };
    tx.execute(
        "UPDATE channel_pairings SET proactive_session_id = NULL, proactive_outbox_cursor = NULL
         WHERE account_id = ?1
           AND (?2 IS NULL OR (conversation_id = ?2 AND sender_id = ?3))
           AND (proactive_session_id IS NOT NULL OR proactive_outbox_cursor IS NOT NULL)",
        params![id_str, conv, sender],
    )?;
    Ok(media_ids)
}

const INTERACTION_OUTBOX_PREFIX: &str = "interaction:";

fn evict_excess_proactive(
    tx: &Connection,
    id_str: &str,
    conv: &str,
    sender: &str,
    now: i64,
) -> Result<(usize, Vec<Uuid>)> {
    let media_ids = collect_media_ids_from_query(
        tx,
        "SELECT attachments_json FROM channel_outbox
         WHERE account_id = ?1 AND conversation_id = ?2 AND sender_id = ?3
           AND inbox_sequence IS NULL AND status = 'pending'
           AND attachments_json != '[]'
           AND baka_session_id NOT LIKE 'interaction:%'
           AND id < (
               SELECT MIN(first_id) FROM (
                   SELECT MIN(id) AS first_id FROM channel_outbox
                   WHERE account_id = ?1 AND conversation_id = ?2 AND sender_id = ?3
                     AND inbox_sequence IS NULL AND status = 'pending'
                     AND baka_session_id NOT LIKE 'interaction:%'
                   GROUP BY baka_session_id, baka_outbox_sequence
                   ORDER BY first_id DESC LIMIT ?4
               )
           )",
        params![id_str, conv, sender, MAX_PENDING_PROACTIVE_MESSAGES],
    )?;
    let evicted = tx.execute(
        "UPDATE channel_outbox SET text = '', attachments_json = '[]', status = 'failed_terminal',
         last_error = COALESCE(last_error, 'proactive_superseded'), next_attempt_at = ?1, updated_at = ?1
         WHERE account_id = ?2 AND conversation_id = ?3 AND sender_id = ?4
           AND inbox_sequence IS NULL AND status = 'pending'
           AND baka_session_id NOT LIKE 'interaction:%'
           AND id < (
               SELECT MIN(first_id) FROM (
                   SELECT MIN(id) AS first_id FROM channel_outbox
                   WHERE account_id = ?2 AND conversation_id = ?3 AND sender_id = ?4
                     AND inbox_sequence IS NULL AND status = 'pending'
                     AND baka_session_id NOT LIKE 'interaction:%'
                   GROUP BY baka_session_id, baka_outbox_sequence
                   ORDER BY first_id DESC LIMIT ?5
               )
           )",
        params![now, id_str, conv, sender, MAX_PENDING_PROACTIVE_MESSAGES],
    )?;
    Ok((evicted, media_ids))
}

fn evict_excess_interactions(
    tx: &Connection,
    id_str: &str,
    conv: &str,
    sender: &str,
    now: i64,
) -> Result<usize> {
    Ok(tx.execute(
        "UPDATE channel_outbox SET text = '', status = 'failed_terminal',
         last_error = COALESCE(last_error, 'interaction_superseded'), next_attempt_at = ?1, updated_at = ?1
         WHERE account_id = ?2 AND conversation_id = ?3 AND sender_id = ?4
           AND inbox_sequence IS NULL AND status = 'pending'
           AND baka_session_id LIKE 'interaction:%'
           AND id < (
               SELECT MIN(first_id) FROM (
                   SELECT MIN(id) AS first_id FROM channel_outbox
                   WHERE account_id = ?2 AND conversation_id = ?3 AND sender_id = ?4
                     AND inbox_sequence IS NULL AND status = 'pending'
                     AND baka_session_id LIKE 'interaction:%'
                   GROUP BY baka_session_id, baka_outbox_sequence
                   ORDER BY first_id DESC LIMIT ?5
               )
           )",
        params![now, id_str, conv, sender, MAX_PENDING_INTERACTION_MESSAGES],
    )?)
}

fn insert_rejected_inbox(
    tx: &Connection,
    id: Uuid,
    generation: u64,
    input: &Incoming,
    now: i64,
) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO channel_inbox(account_id, generation, conversation_id, sender_id, external_message_id,
         text, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at)
         VALUES(?, ?, ?, ?, ?, '', '{}', ?, 'rejected', 'failed', 1, ?)",
        params![
            id.to_string(),
            generation as i64,
            &input.conversation_id,
            &input.sender_id,
            &input.external_message_id,
            Uuid::new_v4().to_string(),
            now,
        ],
    )?;
    prune_rejected_inbox(tx, id)
}

impl ConfigurationStore {
    pub async fn channels_summary(&self, deployment: Uuid) -> Result<ChannelsSummary> {
        let deployment = deployment.to_string();
        self.transaction(TransactionMode::Deferred, move |tx| {
            let mut accounts_stmt = tx.prepare_cached(
                "SELECT channel_kind,
                        COUNT(*),
                        COALESCE(SUM(CASE WHEN enabled = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN enabled = 1 AND status = 'connected' THEN 1 ELSE 0 END), 0)
                 FROM channel_accounts
                 WHERE deployment = ? AND deleted = 0
                 GROUP BY channel_kind
                 ORDER BY channel_kind",
            )?;
            let mut by_kind = BTreeMap::new();
            let mut account_rows = accounts_stmt.query([&deployment])?;
            while let Some(row) = account_rows.next()? {
                let channel_kind: String = row.get(0)?;
                let account_count = crate::database::unsigned(row.get::<_, i64>(1)?)?;
                let enabled_count = crate::database::unsigned(row.get::<_, i64>(2)?)?;
                let connected_count = crate::database::unsigned(row.get::<_, i64>(3)?)?;
                by_kind.insert(
                    channel_kind.clone(),
                    ChannelKindSummary {
                        channel_kind,
                        account_count,
                        enabled_count,
                        connected_count,
                        pending_pairings_count: 0,
                        approved_pairings_count: 0,
                    },
                );
            }

            if by_kind.values().any(|entry| entry.enabled_count > 0) {
                let mut pairings_stmt = tx.prepare_cached(
                    "SELECT a.channel_kind,
                            COALESCE(SUM(CASE WHEN p.decision = 'pending' THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN p.decision = 'approved' THEN 1 ELSE 0 END), 0)
                     FROM channel_accounts a
                     INNER JOIN channel_pairings p ON p.account_id = a.id
                     WHERE a.deployment = ? AND a.deleted = 0 AND a.enabled = 1
                     GROUP BY a.channel_kind",
                )?;
                let mut pairing_rows = pairings_stmt.query([&deployment])?;
                while let Some(row) = pairing_rows.next()? {
                    let channel_kind: String = row.get(0)?;
                    let pending_pairings_count =
                        crate::database::unsigned(row.get::<_, i64>(1)?)?;
                    let approved_pairings_count =
                        crate::database::unsigned(row.get::<_, i64>(2)?)?;
                    if let Some(entry) = by_kind.get_mut(&channel_kind) {
                        entry.pending_pairings_count = pending_pairings_count;
                        entry.approved_pairings_count = approved_pairings_count;
                    }
                }
            }

            let mut summary = ChannelsSummary {
                by_kind: by_kind.into_values().collect(),
                ..ChannelsSummary::default()
            };
            for kind in &summary.by_kind {
                summary.total_accounts = summary.total_accounts.saturating_add(kind.account_count);
                summary.enabled_accounts =
                    summary.enabled_accounts.saturating_add(kind.enabled_count);
                summary.connected_accounts =
                    summary.connected_accounts.saturating_add(kind.connected_count);
                summary.pending_pairings =
                    summary.pending_pairings.saturating_add(kind.pending_pairings_count);
                summary.approved_pairings =
                    summary.approved_pairings.saturating_add(kind.approved_pairings_count);
            }
            summary.configured = summary.total_accounts > 0;
            Ok(summary)
        })
        .await
    }

    pub async fn channels(
        &self,
        deployment: Uuid,
        channel_kind: Option<String>,
    ) -> Result<Vec<Channel>> {
        if channel_kind.as_deref().is_some_and(|k| !valid_kind(k)) {
            return Err(invalid());
        }
        self.transaction(TransactionMode::Deferred, move |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT id, revision, generation, installation, provider_package, channel_kind, config, status, status_detail, updated_at, enabled
                 FROM channel_accounts WHERE deployment = ? AND deleted = 0 AND (? IS NULL OR channel_kind = ?) ORDER BY id",
            )?;
            let mut rows = stmt.query(params![
                deployment.to_string(),
                channel_kind.as_deref(),
                channel_kind.as_deref()
            ])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                let w = map_worker(tx, row)?;
                let enabled: bool = row.get(10)?;
                let mut ps = tx.prepare_cached(
                    "SELECT conversation_id, sender_id, decision, generation, reply_delivered, proactive_enabled, updated_at
                     FROM channel_pairings WHERE account_id = ? ORDER BY conversation_id, sender_id",
                )?;
                let mut pr = ps.query([w.id.to_string()])?;
                let mut pairings = Vec::new();
                while let Some(r) = pr.next()? {
                    pairings.push(Pairing {
                        conversation_id: r.get(0)?,
                        sender_id: r.get(1)?,
                        decision: PairingDecision::parse(&r.get::<_, String>(2)?)?,
                        generation: crate::database::unsigned(r.get::<_, i64>(3)?)?,
                        reply_delivered: r.get(4)?,
                        proactive_enabled: r.get(5)?,
                        updated_at: crate::database::unsigned(r.get::<_, i64>(6)?)?,
                    });
                }
                out.push(Channel {
                    id: w.id,
                    revision: w.revision,
                    generation: w.generation,
                    installation_id: w.installation_id,
                    provider_package: w.provider_package,
                    channel_kind: w.channel_kind,
                    enabled,
                    config: w.config,
                    credential_configured: w.credential_configured,
                    status: w.status,
                    status_detail: w.status_detail,
                    updated_at: w.updated_at,
                    pairings,
                });
            }
            Ok(out)
        })
        .await
    }

    pub async fn save_channel(
        &self,
        deployment: Uuid,
        input: Save,
        credential: Option<String>,
    ) -> Result<Updated> {
        if input.id.is_nil()
            || input.installation_id.validate().is_err()
            || !valid_package_id(&input.provider_package)
            || !valid_kind(&input.channel_kind)
            || !input.config.is_object()
            || serde_json::to_vec(&input.config)?.len() > CONFIG_LIMIT_BYTES
            || !matches!(
                (input.credential, &credential),
                (CredentialAction::Keep | CredentialAction::Delete, None)
                    | (CredentialAction::Replace, Some(_))
            )
            || credential
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > SECRET_LIMIT_BYTES)
        {
            return Ok(Updated::Rejected);
        }
        let now = now_millis();
        let (updated, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let current = current_meta(tx, deployment, input.id)?;
                if current.map_or(0, |(rev, _)| rev) != input.expected_revision {
                    return Ok((Updated::Conflict, Vec::new()));
                }
                if current.is_none()
                    && tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM channel_accounts WHERE id = ?)",
                        [input.id.to_string()],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    return Ok((Updated::Conflict, Vec::new()));
                }
                let next_rev = crate::catalog::next_revision(input.expected_revision)?;
                let installation = serde_json::to_string(&input.installation_id)?;
                let config = serde_json::to_string(&input.config)?;
                let prev: Option<(String, String, String, String, i64, bool)> = tx
                    .query_row(
                        "SELECT installation, provider_package, channel_kind, config, generation, enabled
                         FROM channel_accounts WHERE id = ? AND deployment = ?",
                        params![input.id.to_string(), deployment.to_string()],
                        |r| {
                            Ok((
                                r.get(0)?,
                                r.get(1)?,
                                r.get(2)?,
                                r.get(3)?,
                                r.get(4)?,
                                r.get(5)?,
                            ))
                        },
                    )
                    .optional()?;
                if prev
                    .as_ref()
                    .is_some_and(|(_, provider, _, _, _, _)| provider != &input.provider_package)
                {
                    return Ok((Updated::Rejected, Vec::new()));
                }
            let id_changed = prev
                .as_ref()
                .is_some_and(|(i, _, k, _, _, _)| i != &installation || k != &input.channel_kind);
            let reset_pairings = id_changed || input.reset_pairings
                || (prev.is_some()
                    && telegram_bot_changed(tx, &input.provider_package, input.id, credential.as_deref())?);
            let cfg_changed = prev.as_ref().is_some_and(|(_, _, _, c, _, _)| c != &config);
            let cred_changed = matches!(
                input.credential,
                CredentialAction::Replace | CredentialAction::Delete
            );
            let enabled_changed = prev
                .as_ref()
                .is_some_and(|(_, _, _, _, _, was_enabled)| *was_enabled != input.enabled);
            let bump = prev.is_none()
                || id_changed
                || cfg_changed
                || cred_changed
                || enabled_changed
                || input.reset_generation;
            let next_gen = match prev {
                None => 1,
                Some((_, _, _, _, old, _)) => {
                    let old = crate::database::unsigned(old)?;
                    if bump {
                        crate::catalog::next_revision(old)?
                    } else {
                        old
                    }
                }
            };
            let reset_status = bump || !input.enabled;
            tx.execute(
                "INSERT INTO channel_accounts(id, deployment, installation, provider_package, revision, generation, channel_kind, enabled, config, deleted, status, status_detail, updated_at)
                 VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 'stopped', NULL, ?)
                 ON CONFLICT(id) DO UPDATE SET
                    installation = excluded.installation, revision = excluded.revision, generation = excluded.generation,
                    channel_kind = excluded.channel_kind, enabled = excluded.enabled, config = excluded.config,
                    status = CASE WHEN ? THEN 'stopped' ELSE status END,
                    status_detail = CASE WHEN ? THEN NULL ELSE status_detail END, updated_at = excluded.updated_at",
                params![
                    input.id.to_string(),
                    deployment.to_string(),
                    installation,
                    input.provider_package,
                    next_rev as i64,
                    next_gen as i64,
                    input.channel_kind,
                    input.enabled,
                    config,
                    now,
                    reset_status,
                    reset_status,
                ],
            )?;
            if reset_pairings {
                tx.execute(
                    "DELETE FROM channel_pairings WHERE account_id = ?",
                    [input.id.to_string()],
                )?;
            } else if !input.enabled {
                tx.execute(
                    "UPDATE channel_pairings
                     SET proactive_session_id = NULL, proactive_outbox_cursor = NULL
                     WHERE account_id = ?
                       AND (proactive_session_id IS NOT NULL OR proactive_outbox_cursor IS NOT NULL)",
                    [input.id.to_string()],
                )?;
            }
            let id_str = input.id.to_string();
            let mut deleted_media = Vec::new();
            if reset_pairings || cfg_changed || !input.enabled {
                deleted_media.extend(close_pending(tx, input.id, now)?);
            }
            if bump {
                advance_pending_pairings(tx, &id_str, next_gen)?;
                strip_stale_generation_attachments(tx, &id_str, next_gen, now)?;
                deleted_media.extend(delete_stale_generation_media(tx, &id_str, next_gen)?);
                prune_terminal_history(tx, input.id, now)?;
            }
            match input.credential {
                CredentialAction::Keep => {}
                CredentialAction::Replace => write_secret(tx, input.id, credential.as_deref())?,
                CredentialAction::Delete => write_secret(tx, input.id, None)?,
            }
            Ok((
                Updated::Applied {
                    revision: next_rev,
                    generation: next_gen,
                },
                deleted_media,
            ))
        })
        .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(updated)
    }

    pub async fn bump_channel_generation(
        &self,
        deployment: Uuid,
        input: BumpGeneration,
    ) -> Result<Updated> {
        let now = now_millis();
        let (updated, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let Some((rev, generation)) = current_meta(tx, deployment, input.id)?
                    .filter(|(r, _)| *r == input.expected_revision)
                else {
                    return Ok((Updated::Conflict, Vec::new()));
                };
                let (next_rev, next_gen) = (
                    crate::catalog::next_revision(rev)?,
                    crate::catalog::next_revision(generation)?,
                );
                let id_str = input.id.to_string();
                tx.execute(
                    "UPDATE channel_accounts SET revision = ?, generation = ?, status = 'reconnecting', status_detail = NULL, updated_at = ? WHERE id = ? AND deployment = ?",
                    params![
                        next_rev as i64,
                        next_gen as i64,
                        now,
                        &id_str,
                        deployment.to_string()
                    ],
                )?;
                advance_pending_pairings(tx, &id_str, next_gen)?;
                strip_stale_generation_attachments(tx, &id_str, next_gen, now)?;
                let deleted_media = delete_stale_generation_media(tx, &id_str, next_gen)?;
                prune_terminal_history(tx, input.id, now)?;
                Ok((
                    Updated::Applied {
                        revision: next_rev,
                        generation: next_gen,
                    },
                    deleted_media,
                ))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(updated)
    }

    pub async fn remove_channel(&self, deployment: Uuid, input: Remove) -> Result<Updated> {
        let now = now_millis();
        let (updated, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let Some((rev, generation)) = current_meta(tx, deployment, input.id)?
                    .filter(|(r, _)| *r == input.expected_revision)
                else {
                    return Ok((Updated::Conflict, Vec::new()));
                };
                let (next_rev, next_gen) = (
                    crate::catalog::next_revision(rev)?,
                    crate::catalog::next_revision(generation)?,
                );
                let id_str = input.id.to_string();
                tx.execute(
                    "UPDATE channel_accounts SET deleted = 1, enabled = 0, revision = ?, generation = ?, status = 'stopped', status_detail = NULL, updated_at = ? WHERE id = ? AND deployment = ?",
                    params![next_rev as i64, next_gen as i64, now, &id_str, deployment.to_string()],
                )?;
                write_secret(tx, input.id, None)?;
                tx.execute(
                    "DELETE FROM channel_pairings WHERE account_id = ?",
                    [&id_str],
                )?;
                tx.execute(
                    "DELETE FROM channel_outbox WHERE account_id = ?",
                    [&id_str],
                )?;
                tx.execute(
                    "DELETE FROM channel_inbox WHERE account_id = ?",
                    [&id_str],
                )?;
                let deleted_media = delete_account_media(tx, &id_str)?;
                Ok((
                    Updated::Applied {
                        revision: next_rev,
                        generation: next_gen,
                    },
                    deleted_media,
                ))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(updated)
    }

    pub async fn pair_channel(&self, deployment: Uuid, input: Pair) -> Result<Updated> {
        if !identifier(&input.conversation_id)
            || !identifier(&input.sender_id)
            || input.decision == PairingDecision::Pending
            || (input.decision == PairingDecision::Denied && input.proactive_enabled == Some(true))
        {
            return Ok(Updated::Rejected);
        }
        let now = now_millis();
        let (updated, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let Some((rev, generation)) = current_meta(tx, deployment, input.id)?
                    .filter(|(r, _)| *r == input.expected_revision)
                else {
                    return Ok((Updated::Conflict, Vec::new()));
                };
                let next_rev = crate::catalog::next_revision(rev)?;
                let id_str = input.id.to_string();
                let previous: Option<bool> = tx
                    .query_row(
                        "SELECT proactive_enabled FROM channel_pairings WHERE account_id = ? AND conversation_id = ? AND sender_id = ?",
                        params![&id_str, &input.conversation_id, &input.sender_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                let proactive = input.decision == PairingDecision::Approved
                    && input
                        .proactive_enabled
                        .unwrap_or(previous.unwrap_or(false));
                if previous.is_none() {
                    let count: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM channel_pairings WHERE account_id = ?",
                        [&id_str],
                        |r| r.get(0),
                    )?;
                    if count >= MAX_PAIRINGS_PER_ACCOUNT {
                        return Ok((Updated::Rejected, Vec::new()));
                    }
                }
                tx.execute(
                    "INSERT INTO channel_pairings(account_id, conversation_id, sender_id, decision, generation, reply_delivered, proactive_enabled, updated_at)
                     VALUES(?, ?, ?, ?, ?, 0, ?, ?)
                     ON CONFLICT(account_id, conversation_id, sender_id) DO UPDATE SET
                        decision = excluded.decision, generation = excluded.generation,
                        reply_delivered = CASE WHEN excluded.decision = 'approved' THEN channel_pairings.reply_delivered ELSE 0 END,
                        reply_target = CASE WHEN excluded.decision = 'approved' THEN channel_pairings.reply_target ELSE NULL END,
                        proactive_enabled = excluded.proactive_enabled,
                        updated_at = CASE WHEN channel_pairings.decision = excluded.decision THEN channel_pairings.updated_at ELSE excluded.updated_at END",
                    params![
                        &id_str,
                        &input.conversation_id,
                        &input.sender_id,
                        input.decision.as_str(),
                        generation as i64,
                        proactive,
                        now
                    ],
                )?;
                let denied = input.decision == PairingDecision::Denied;
                let mut affected_media = Vec::new();
                if denied {
                    affected_media.extend(collect_media_ids_from_query(
                        tx,
                        "SELECT attachments_json FROM channel_inbox
                         WHERE account_id = ? AND conversation_id = ? AND sender_id = ?
                           AND status IN ('queued', 'dispatched') AND attachments_json != '[]'",
                        params![&id_str, &input.conversation_id, &input.sender_id],
                    )?);
                    affected_media.extend(collect_media_ids_from_query(
                        tx,
                        "SELECT attachments_json FROM channel_outbox
                         WHERE account_id = ? AND conversation_id = ? AND sender_id = ?
                           AND status = 'pending' AND attachments_json != '[]'",
                        params![&id_str, &input.conversation_id, &input.sender_id],
                    )?);
                    tx.execute(
                        "UPDATE channel_inbox SET text = '', attachments_json = '[]', reply_target = '{}', status = 'rejected',
                         feedback_stage = 'failed', feedback_acked = 1, updated_at = ?
                         WHERE account_id = ? AND conversation_id = ? AND sender_id = ?
                           AND status IN ('queued', 'dispatched')",
                        params![now, &id_str, &input.conversation_id, &input.sender_id],
                    )?;
                    tx.execute(
                        "UPDATE channel_outbox SET text = '', attachments_json = '[]', status = 'failed_terminal',
                         last_error = COALESCE(last_error, 'sender_denied'), next_attempt_at = ?, updated_at = ?
                         WHERE account_id = ? AND conversation_id = ? AND sender_id = ?
                           AND status = 'pending'",
                        params![now, now, &id_str, &input.conversation_id, &input.sender_id],
                    )?;
                }
                let proactive_changed = previous.unwrap_or(false) != proactive;
                let mut deleted_media = Vec::new();
                if denied || proactive_changed {
                    affected_media.extend(reset_proactive(
                        tx,
                        &id_str,
                        Some((&input.conversation_id, &input.sender_id)),
                        "proactive_disabled",
                        false,
                        now,
                    )?);
                    deleted_media = delete_unreferenced_media(tx, &id_str, &affected_media)?;
                    prune_terminal_history(tx, input.id, now)?;
                }
                tx.execute(
                    "UPDATE channel_accounts SET revision = ?, updated_at = ? WHERE id = ? AND deployment = ?",
                    params![next_rev as i64, now, &id_str, deployment.to_string()],
                )?;
                Ok((
                    Updated::Applied {
                        revision: next_rev,
                        generation,
                    },
                    deleted_media,
                ))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(updated)
    }

    pub async fn channel_worker_accounts(
        &self,
        deployment: Uuid,
        provider_package: Option<String>,
        channel_kind: Option<String>,
        installation_id: Option<InstanceId>,
    ) -> Result<Vec<WorkerAccount>> {
        if provider_package
            .as_deref()
            .is_some_and(|p| !valid_package_id(p))
            || channel_kind.as_deref().is_some_and(|k| !valid_kind(k))
        {
            return Err(invalid());
        }
        let inst = installation_id
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        self.transaction(TransactionMode::Deferred, move |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT id, revision, generation, installation, provider_package, channel_kind, config, status, status_detail, updated_at
                 FROM channel_accounts WHERE deployment = ? AND deleted = 0 AND enabled = 1
                   AND (? IS NULL OR provider_package = ?)
                   AND (? IS NULL OR channel_kind = ?)
                   AND (? IS NULL OR installation = ?) ORDER BY id",
            )?;
            let mut rows = stmt.query(params![
                deployment.to_string(),
                provider_package.as_deref(),
                provider_package.as_deref(),
                channel_kind.as_deref(),
                channel_kind.as_deref(),
                inst.as_deref(),
                inst.as_deref(),
            ])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(map_worker(tx, r)?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn channel_credential_read(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
    ) -> Result<CredentialReadResult> {
        if !valid_package_id(&provider_package) {
            return Err(invalid());
        }
        self.transaction(TransactionMode::Deferred, move |tx| {
            match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                AccountFence::Active { generation } => Ok(CredentialReadResult::Found {
                    secret: read_secret(tx, id)?,
                    generation,
                }),
                AccountFence::StaleGeneration => Ok(CredentialReadResult::StaleGeneration),
                AccountFence::Revoked => Ok(CredentialReadResult::Revoked),
            }
        })
        .await
    }

    pub async fn channel_credential_write(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        secret: Option<String>,
    ) -> Result<FenceResult> {
        if !valid_package_id(&provider_package)
            || secret
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > SECRET_LIMIT_BYTES)
        {
            return Err(invalid());
        }
        let now = now_millis();
        let (result, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                    AccountFence::Active { .. } => {
                        let id_str = id.to_string();
                        if telegram_bot_changed(tx, &provider_package, id, secret.as_deref())? {
                            return Err(invalid());
                        }
                        write_secret(tx, id, secret.as_deref())?;
                        let affected =
                            reset_proactive(tx, &id_str, None, "credential_replaced", true, now)?;
                        let deleted = delete_unreferenced_media(tx, &id_str, &affected)?;
                        prune_terminal_outbox(tx, id)?;
                        Ok((FenceResult::Applied, deleted))
                    }
                    AccountFence::StaleGeneration => Ok((FenceResult::StaleGeneration, Vec::new())),
                    AccountFence::Revoked => Ok((FenceResult::Revoked, Vec::new())),
                }
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(result)
    }

    pub async fn channel_status_report(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        status: String,
        detail: Option<String>,
    ) -> Result<FenceResult> {
        if !valid_package_id(&provider_package) || !identifier(&status) || !valid_detail(&detail) {
            return Err(invalid());
        }
        let now = now_millis();
        self.transaction(TransactionMode::Immediate, move |tx| {
            match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                AccountFence::Active { .. } => {
                    tx.execute(
                        "UPDATE channel_accounts SET status = ?, status_detail = ?, updated_at = ? WHERE id = ? AND deployment = ? AND generation = ?",
                        params![
                            status,
                            detail,
                            now,
                            id.to_string(),
                            deployment.to_string(),
                            generation as i64
                        ],
                    )?;
                    Ok(FenceResult::Applied)
                }
                AccountFence::StaleGeneration => Ok(FenceResult::StaleGeneration),
                AccountFence::Revoked => Ok(FenceResult::Revoked),
            }
        })
        .await
    }

    pub async fn channel_admit(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        input: Incoming,
    ) -> Result<Admission> {
        if !valid_package_id(&provider_package)
            || !identifier(&input.conversation_id)
            || !identifier(&input.sender_id)
            || !identifier(&input.external_message_id)
            || input.text.len() > PAYLOAD_LIMIT_BYTES
            || (input.text.trim().is_empty() && input.attachments.is_empty())
            || input.attachments.len() > MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE
            || serde_json::to_vec(&input.reply_target)?.len() > PAYLOAD_LIMIT_BYTES
        {
            return Err(invalid());
        }
        let now = now_millis();
        let (admission, cleanup_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let id_str = id.to_string();
                let submitted_ids: Vec<Uuid> =
                    input.attachments.iter().map(|att| att.media_id).collect();
                match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                    AccountFence::StaleGeneration => {
                        return Ok((Admission::StaleGeneration, Vec::new()));
                    }
                    AccountFence::Revoked => {
                        return Ok((Admission::Revoked, Vec::new()));
                    }
                    AccountFence::Active { .. } => {}
                }
                let dup: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM channel_inbox WHERE account_id = ? AND external_message_id = ?)",
                    params![&id_str, &input.external_message_id],
                    |r| r.get(0),
                )?;
                if dup {
                    let deleted = delete_unreferenced_media(tx, &id_str, &submitted_ids)?;
                    return Ok((Admission::Duplicate, deleted));
                }
                let decision: Option<String> = tx
                    .query_row(
                        "SELECT decision FROM channel_pairings WHERE account_id = ? AND conversation_id = ? AND sender_id = ?",
                        params![&id_str, &input.conversation_id, &input.sender_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                match decision.as_deref() {
                    Some("approved") => {}
                    Some("denied") => {
                        insert_rejected_inbox(tx, id, generation, &input, now)?;
                        let deleted = delete_unreferenced_media(tx, &id_str, &submitted_ids)?;
                        return Ok((Admission::Denied, deleted));
                    }
                    _ => {
                        if decision.is_some() {
                            tx.execute(
                                "UPDATE channel_pairings SET generation = ?, updated_at = ?
                                 WHERE account_id = ? AND conversation_id = ? AND sender_id = ?
                                   AND decision = 'pending' AND generation < ?",
                                params![generation as i64, now, &id_str, &input.conversation_id, &input.sender_id, generation as i64],
                            )?;
                        } else {
                            tx.execute(
                                "INSERT INTO channel_pairings(account_id, conversation_id, sender_id, decision, generation, reply_delivered, updated_at)
                                 SELECT ?, ?, ?, 'pending', ?, 0, ? WHERE (SELECT COUNT(*) FROM channel_pairings WHERE account_id = ?) < ?",
                                params![
                                    &id_str,
                                    &input.conversation_id,
                                    &input.sender_id,
                                    generation as i64,
                                    now,
                                    &id_str,
                                    MAX_PAIRINGS_PER_ACCOUNT
                                ],
                            )?;
                        }
                        insert_rejected_inbox(tx, id, generation, &input, now)?;
                        let deleted = delete_unreferenced_media(tx, &id_str, &submitted_ids)?;
                        return Ok((Admission::PairingRequired, deleted));
                    }
                }
                let pending: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM (SELECT 1 FROM channel_inbox WHERE account_id = ? AND status IN ('queued', 'dispatched') LIMIT ?)",
                    params![&id_str, MAX_PENDING_INBOX],
                    |r| r.get(0),
                )?;
                if pending >= MAX_PENDING_INBOX {
                    let deleted = delete_unreferenced_media(tx, &id_str, &submitted_ids)?;
                    return Ok((Admission::Backpressure, deleted));
                }
                let resolved_attachments = resolve_staged_attachments(
                    tx,
                    &id_str,
                    generation,
                    "inbound",
                    &input.attachments,
                )?;
                let attachments_json = serde_json::to_string(&resolved_attachments)?;
                if input.text.len().saturating_add(attachments_json.len()) > PAYLOAD_LIMIT_BYTES {
                    return Err(invalid());
                }
                let target_json = serde_json::to_string(&input.reply_target)?;
                tx.execute(
                    "INSERT INTO channel_inbox(account_id, generation, conversation_id, sender_id, external_message_id,
                     text, attachments_json, reply_target, operation_id, status, feedback_stage, feedback_acked, updated_at)
                     VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, 'queued', 'accepted', 0, ?)",
                    params![
                        &id_str,
                        generation as i64,
                        &input.conversation_id,
                        &input.sender_id,
                        &input.external_message_id,
                        &input.text,
                        &attachments_json,
                        &target_json,
                        Uuid::new_v4().to_string(),
                        now,
                    ],
                )?;
                let sequence = tx.last_insert_rowid();
                tx.execute(
                    "UPDATE channel_pairings SET reply_target = ?, updated_at = ?
                     WHERE account_id = ? AND conversation_id = ? AND sender_id = ? AND decision = 'approved'",
                    params![
                        &target_json,
                        now,
                        &id_str,
                        &input.conversation_id,
                        &input.sender_id,
                    ],
                )?;
                Ok((
                    Admission::Accepted {
                        sequence,
                        feedback_stage: FeedbackStage::Accepted,
                    },
                    Vec::new(),
                ))
            })
            .await?;
        if !cleanup_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, cleanup_media).await;
        }
        Ok(admission)
    }

    pub async fn channel_authorized(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        conversation_id: String,
        sender_id: String,
    ) -> Result<bool> {
        self.transaction(TransactionMode::Deferred, move |tx| {
            Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM channel_accounts c JOIN channel_pairings p ON p.account_id = c.id
                 WHERE c.id = ? AND c.deployment = ? AND c.generation = ? AND c.enabled = 1 AND c.deleted = 0
                   AND p.conversation_id = ? AND p.sender_id = ? AND p.decision = 'approved')",
                params![
                    id.to_string(),
                    deployment.to_string(),
                    generation as i64,
                    conversation_id,
                    sender_id
                ],
                |r| r.get(0),
            )?)
        })
        .await
    }

    pub async fn channel_pending_inbox(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
    ) -> Result<Option<PendingInbox>> {
        self.transaction(TransactionMode::Deferred, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(None);
            }
            let mut stmt = tx.prepare_cached(
                "SELECT sequence, conversation_id, sender_id, text, attachments_json, reply_target, operation_id,
                        session_id, agent_message_id, outbox_cursor, feedback_stage, updated_at
                 FROM channel_inbox WHERE account_id = ? AND status IN ('queued', 'dispatched') ORDER BY sequence ASC LIMIT 1",
            )?;
            let mut rows = stmt.query([id.to_string()])?;
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            let session_id: Option<String> = r.get(7)?;
            let agent_message_id: Option<String> = r.get(8)?;
            Ok(Some(PendingInbox {
                sequence: r.get(0)?,
                account_id: id,
                generation,
                conversation_id: r.get(1)?,
                sender_id: r.get(2)?,
                text: r.get(3)?,
                attachments: parse_attachments_json(&r.get::<_, String>(4)?)?,
                reply_target: serde_json::from_str(&r.get::<_, String>(5)?)?,
                operation_id: Uuid::parse_str(&r.get::<_, String>(6)?).map_err(|_| invalid())?,
                submitted: session_id.clone().zip(agent_message_id),
                session_id,
                outbox_cursor: crate::database::unsigned(r.get::<_, i64>(9)?)?,
                feedback_stage: FeedbackStage::parse(&r.get::<_, String>(10)?)?,
                updated_at: crate::database::unsigned(r.get::<_, i64>(11)?)?,
            }))
        })
        .await
    }

    pub async fn channel_inbox_feedback(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        sequence: i64,
        stage: FeedbackStage,
    ) -> Result<bool> {
        let now = now_millis();
        self.transaction(TransactionMode::Immediate, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(false);
            }
            Ok(tx.execute(
                "UPDATE channel_inbox SET feedback_stage = ?, updated_at = ?
                 WHERE sequence = ? AND account_id = ? AND status IN ('queued', 'dispatched') AND feedback_stage <> ?",
                params![stage.as_str(), now, sequence, id.to_string(), stage.as_str()],
            )? == 1)
        })
        .await
    }

    pub async fn channel_inbox_prepare(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        sequence: i64,
        session_id: String,
        outbox_cursor: u64,
    ) -> Result<bool> {
        if !identifier(&session_id) {
            return Err(invalid());
        }
        let cursor = i64::try_from(outbox_cursor).map_err(|_| invalid())?;
        let now = now_millis();
        self.transaction(TransactionMode::Immediate, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(false);
            }
            let id_str = id.to_string();
            let changed = tx.execute(
                "UPDATE channel_inbox SET session_id = ?, outbox_cursor = ?, updated_at = ?
                 WHERE sequence = ? AND account_id = ? AND session_id IS NULL AND status IN ('queued', 'dispatched')",
                params![&session_id, cursor, now, sequence, &id_str],
            )?;
            if changed == 1 {
                tx.execute(
                    "UPDATE channel_pairings
                     SET proactive_session_id = ?, proactive_outbox_cursor = ?
                     WHERE account_id = ?
                       AND (conversation_id, sender_id) IN (
                           SELECT conversation_id, sender_id
                           FROM channel_inbox
                           WHERE sequence = ? AND account_id = ?
                       )
                       AND decision = 'approved'
                       AND proactive_enabled = 1
                       AND reply_target <> '{}'
                       AND (proactive_session_id IS NULL OR proactive_session_id <> ? OR proactive_outbox_cursor IS NULL)",
                    params![&session_id, cursor, &id_str, sequence, &id_str, &session_id],
                )?;
            }
            Ok(changed == 1)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn channel_inbox_submitted(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        sequence: i64,
        session_id: String,
        agent_message_id: String,
        outbox_cursor: u64,
    ) -> Result<bool> {
        let cursor = i64::try_from(outbox_cursor).map_err(|_| invalid())?;
        let now = now_millis();
        let (updated, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                if !is_active(tx, deployment, id, generation)? {
                    return Ok((false, Vec::new()));
                }
                let id_str = id.to_string();
                let prior_attachments: Option<String> = tx
                    .query_row(
                        "SELECT attachments_json FROM channel_inbox
                         WHERE sequence = ? AND account_id = ? AND agent_message_id IS NULL AND status IN ('queued', 'dispatched')",
                        params![sequence, &id_str],
                        |r| r.get(0),
                    )
                    .optional()?;
                let changed = tx.execute(
                    "UPDATE channel_inbox SET session_id = ?, agent_message_id = ?, outbox_cursor = MAX(outbox_cursor, ?),
                     status = 'dispatched', attachments_json = '[]', updated_at = ?
                     WHERE sequence = ? AND account_id = ? AND agent_message_id IS NULL AND status IN ('queued', 'dispatched')",
                    params![session_id, agent_message_id, cursor, now, sequence, &id_str],
                )?;
                let deleted = if changed == 1
                    && let Some(raw) = prior_attachments
                {
                    let ids = media_ids_from_json(&raw);
                    delete_unreferenced_media(tx, &id_str, &ids)?
                } else {
                    Vec::new()
                };
                Ok((changed == 1, deleted))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(updated)
    }

    pub async fn channel_queued_inbox(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        after_sequence: i64,
        limit: usize,
    ) -> Result<Vec<PendingInbox>> {
        let limit = limit.clamp(1, 64) as i64;
        self.transaction(TransactionMode::Deferred, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(Vec::new());
            }
            let mut stmt = tx.prepare_cached(
                "SELECT sequence, conversation_id, sender_id, text, attachments_json, reply_target, operation_id,
                        session_id, agent_message_id, outbox_cursor, feedback_stage, updated_at
                 FROM channel_inbox
                 WHERE account_id = ? AND status = 'queued' AND sequence > ?
                 ORDER BY sequence ASC LIMIT ?",
            )?;
            let mut rows = stmt.query(params![id.to_string(), after_sequence, limit])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                let session_id: Option<String> = r.get(7)?;
                let agent_message_id: Option<String> = r.get(8)?;
                items.push(PendingInbox {
                    sequence: r.get(0)?,
                    account_id: id,
                    generation,
                    conversation_id: r.get(1)?,
                    sender_id: r.get(2)?,
                    text: r.get(3)?,
                    attachments: parse_attachments_json(&r.get::<_, String>(4)?)?,
                    reply_target: serde_json::from_str(&r.get::<_, String>(5)?)?,
                    operation_id: Uuid::parse_str(&r.get::<_, String>(6)?)
                        .map_err(|_| invalid())?,
                    submitted: session_id.clone().zip(agent_message_id),
                    session_id,
                    outbox_cursor: crate::database::unsigned(r.get::<_, i64>(9)?)?,
                    feedback_stage: FeedbackStage::parse(&r.get::<_, String>(10)?)?,
                    updated_at: crate::database::unsigned(r.get::<_, i64>(11)?)?,
                });
            }
            Ok(items)
        })
        .await
    }

    pub async fn channel_dispatched_inboxes(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        after_sequence: i64,
        limit: usize,
    ) -> Result<Vec<PendingInbox>> {
        let limit = limit.clamp(1, 64) as i64;
        self.transaction(TransactionMode::Deferred, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(Vec::new());
            }
            let mut stmt = tx.prepare_cached(
                "SELECT sequence, conversation_id, sender_id, text, attachments_json, reply_target, operation_id,
                        session_id, agent_message_id, outbox_cursor, feedback_stage, updated_at
                 FROM channel_inbox
                 WHERE account_id = ?
                   AND status = 'dispatched'
                   AND agent_message_id IS NOT NULL
                   AND sequence > ?
                 ORDER BY sequence ASC LIMIT ?",
            )?;
            let mut rows = stmt.query(params![id.to_string(), after_sequence, limit])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                let session_id: Option<String> = r.get(7)?;
                let agent_message_id: Option<String> = r.get(8)?;
                items.push(PendingInbox {
                    sequence: r.get(0)?,
                    account_id: id,
                    generation,
                    conversation_id: r.get(1)?,
                    sender_id: r.get(2)?,
                    text: r.get(3)?,
                    attachments: parse_attachments_json(&r.get::<_, String>(4)?)?,
                    reply_target: serde_json::from_str(&r.get::<_, String>(5)?)?,
                    operation_id: Uuid::parse_str(&r.get::<_, String>(6)?)
                        .map_err(|_| invalid())?,
                    submitted: session_id.clone().zip(agent_message_id),
                    session_id,
                    outbox_cursor: crate::database::unsigned(r.get::<_, i64>(9)?)?,
                    feedback_stage: FeedbackStage::parse(&r.get::<_, String>(10)?)?,
                    updated_at: crate::database::unsigned(r.get::<_, i64>(11)?)?,
                });
            }
            Ok(items)
        })
        .await
    }

    pub async fn channel_inbox_contains_operation(&self, operation_id: Uuid) -> Result<bool> {
        let operation_id = operation_id.to_string();
        self.transaction(TransactionMode::Deferred, move |tx| {
            Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM channel_inbox WHERE operation_id = ?)",
                [operation_id],
                |r| r.get(0),
            )?)
        })
        .await
    }

    pub async fn channel_inbox_origin_for_operation(
        &self,
        operation_id: Uuid,
    ) -> Result<Option<ChannelInboxOrigin>> {
        let operation_id = operation_id.to_string();
        self.transaction(TransactionMode::Deferred, move |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT a.channel_kind, i.conversation_id, i.sender_id, i.reply_target
                 FROM channel_inbox i
                 JOIN channel_accounts a ON a.id = i.account_id
                 WHERE i.operation_id = ?",
            )?;
            let mut rows = stmt.query([operation_id])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let reply_target_raw: String = row.get(3)?;
            let reply_target: Value = serde_json::from_str(&reply_target_raw)
                .unwrap_or(Value::Object(Default::default()));
            Ok(Some(ChannelInboxOrigin {
                channel_kind: row.get(0)?,
                conversation_id: row.get(1)?,
                sender_id: row.get(2)?,
                reply_target,
            }))
        })
        .await
    }

    pub async fn channel_inbox_authorized_respond_operation(
        &self,
        deployment: Uuid,
        session_id: String,
        request_id: String,
        operation_id: Uuid,
    ) -> Result<bool> {
        if !identifier(&session_id) || !identifier(&request_id) {
            return Ok(false);
        }
        let deployment_str = deployment.to_string();
        self.transaction(TransactionMode::Deferred, move |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT i.operation_id
                 FROM channel_inbox i
                 JOIN channel_accounts a
                   ON a.id = i.account_id
                  AND a.deployment = ?1
                  AND a.deleted = 0
                  AND a.enabled = 1
                  AND a.generation = i.generation
                 JOIN channel_pairings p
                   ON p.account_id = i.account_id
                  AND p.conversation_id = i.conversation_id
                  AND p.sender_id = i.sender_id
                  AND p.decision = 'approved'
                 WHERE i.status IN ('queued', 'dispatched')",
            )?;
            let mut rows = stmt.query([deployment_str])?;
            while let Some(row) = rows.next()? {
                let raw: String = row.get(0)?;
                if let Ok(inbox_op) = Uuid::parse_str(&raw)
                    && derive_respond_operation_id(inbox_op, &session_id, &request_id)
                        == operation_id
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn channel_outbox_enqueue(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        inbox_sequence: i64,
        baka_outbox_sequence: u64,
        text: String,
        attachments: Vec<ChannelAttachmentRef>,
    ) -> Result<bool> {
        if (text.is_empty() && attachments.is_empty())
            || attachments.len() > MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE
        {
            return Err(invalid());
        }
        let baka_seq = i64::try_from(baka_outbox_sequence).map_err(|_| invalid())?;
        if baka_seq <= 0 {
            return Err(invalid());
        }
        let chunks = if text.is_empty() {
            vec![String::new()]
        } else {
            split_utf8_chunks(&text, PAYLOAD_LIMIT_BYTES, MAX_OUTBOX_CHUNKS)
        };
        if chunks.is_empty() {
            return Err(invalid());
        }
        let now = now_millis();
        let (enqueued, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let id_str = id.to_string();
                let submitted_ids: Vec<Uuid> = attachments.iter().map(|a| a.media_id).collect();
                if !is_active(tx, deployment, id, generation)? {
                    return Ok((false, Vec::new()));
                }
                let resolved_attachments = resolve_staged_attachments(
                    tx,
                    &id_str,
                    generation,
                    "outbound",
                    &attachments,
                )?;
                let attachments_json = serde_json::to_string(&resolved_attachments)?;
                if attachments_json.len() > PAYLOAD_LIMIT_BYTES {
                    return Err(invalid());
                }
                let Some((conv, sender, target, inbox_session, inbox_message)) = tx
                    .query_row(
                        "SELECT i.conversation_id, i.sender_id, COALESCE(NULLIF(p.reply_target, '{}'), i.reply_target),
                                i.session_id, i.agent_message_id
                         FROM channel_inbox i
                         JOIN channel_pairings p
                           ON p.account_id = i.account_id
                          AND p.conversation_id = i.conversation_id
                          AND p.sender_id = i.sender_id
                         WHERE i.sequence = ? AND i.account_id = ? AND i.status IN ('queued', 'dispatched')
                           AND p.decision = 'approved'",
                        params![inbox_sequence, &id_str],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, Option<String>>(4)?,
                            ))
                        },
                    )
                    .optional()?
                else {
                    let deleted = delete_unreferenced_media(tx, &id_str, &submitted_ids)?;
                    return Ok((false, deleted));
                };
                // Delivery-fact idempotency: for submitted Baka outbox chunks (agent_message_id IS NOT NULL),
                // deliver each (account, conversation, sender, session, baka_outbox_sequence) at most once
                // regardless of inbox_sequence order (e.g. steered choices or Steer-now promotion).
                // Synthetic interactive notices (agent_message_id IS NULL) keep per-inbox semantics.
                if let (Some(baka_session), Some(_)) =
                    (inbox_session.as_deref(), inbox_message.as_deref())
                {
                    let already_delivered: bool = tx.query_row(
                        "SELECT EXISTS(
                             SELECT 1
                             FROM channel_outbox o
                             LEFT JOIN channel_inbox i2
                               ON i2.sequence = o.inbox_sequence
                              AND i2.account_id = o.account_id
                             WHERE o.account_id = ?1
                               AND o.conversation_id = ?2
                               AND o.sender_id = ?3
                               AND o.baka_outbox_sequence = ?4
                               AND (
                                   (o.inbox_sequence IS NOT NULL
                                    AND o.inbox_sequence <> ?5
                                    AND i2.session_id = ?6
                                    AND i2.agent_message_id IS NOT NULL)
                                   OR (o.inbox_sequence IS NULL
                                       AND o.baka_session_id = ?6)
                               )
                         )",
                        params![
                            &id_str,
                            &conv,
                            &sender,
                            baka_seq,
                            inbox_sequence,
                            baka_session,
                        ],
                        |r| r.get(0),
                    )?;
                    if already_delivered {
                        tx.execute(
                            "UPDATE channel_inbox SET outbox_cursor = MAX(outbox_cursor, ?), updated_at = ? WHERE sequence = ? AND account_id = ?",
                            params![baka_seq, now, inbox_sequence, &id_str],
                        )?;
                        let deleted = if !submitted_ids.is_empty() {
                            delete_unreferenced_media(tx, &id_str, &submitted_ids)?
                        } else {
                            Vec::new()
                        };
                        return Ok((true, deleted));
                    }
                }
                let mut stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO channel_outbox(account_id, generation, inbox_sequence, baka_outbox_sequence,
                     chunk_index, conversation_id, sender_id, reply_target, text, attachments_json, status, attempts, next_attempt_at, updated_at)
                     VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, 0, ?)",
                )?;
                let mut inserted_chunk0 = 0usize;
                for (index, chunk) in chunks.into_iter().enumerate() {
                    let row_attachments = if index == 0 {
                        attachments_json.as_str()
                    } else {
                        "[]"
                    };
                    let changed = stmt.execute(params![
                        &id_str,
                        generation as i64,
                        inbox_sequence,
                        baka_seq,
                        index as i64,
                        &conv,
                        &sender,
                        &target,
                        chunk,
                        row_attachments,
                        now
                    ])?;
                    if index == 0 {
                        inserted_chunk0 += changed;
                    }
                }
                drop(stmt);
                tx.execute(
                    "UPDATE channel_inbox SET outbox_cursor = MAX(outbox_cursor, ?), updated_at = ? WHERE sequence = ? AND account_id = ?",
                    params![baka_seq, now, inbox_sequence, &id_str],
                )?;
                let deleted = if inserted_chunk0 == 0 && !submitted_ids.is_empty() {
                    delete_unreferenced_media(tx, &id_str, &submitted_ids)?
                } else {
                    Vec::new()
                };
                Ok((true, deleted))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(enqueued)
    }

    pub async fn channel_inbox_advance(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        sequence: i64,
        outbox_cursor: u64,
        final_status: Option<InboxFinalStatus>,
    ) -> Result<bool> {
        let cursor = i64::try_from(outbox_cursor).map_err(|_| invalid())?;
        let now = now_millis();
        let (updated, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                if !is_active(tx, deployment, id, generation)? {
                    return Ok((false, Vec::new()));
                }
                let id_str = id.to_string();
                let prior_attachments: Option<String> = if final_status.is_some() {
                    tx.query_row(
                        "SELECT attachments_json FROM channel_inbox
                         WHERE sequence = ? AND account_id = ? AND status IN ('queued', 'dispatched')",
                        params![sequence, &id_str],
                        |r| r.get(0),
                    )
                    .optional()?
                } else {
                    None
                };
                let changed = match final_status {
                    Some(InboxFinalStatus::Rejected) => tx.execute(
                        "UPDATE channel_inbox SET outbox_cursor = MAX(outbox_cursor, ?), status = 'rejected',
                         feedback_stage = 'failed', feedback_acked = 1, text = '', attachments_json = '[]', reply_target = '{}', updated_at = ?
                         WHERE sequence = ? AND account_id = ? AND status IN ('queued', 'dispatched')",
                        params![cursor, now, sequence, &id_str],
                    )?,
                    Some(st) => tx.execute(
                        "UPDATE channel_inbox SET outbox_cursor = MAX(outbox_cursor, ?), status = ?,
                         feedback_stage = ?, feedback_acked = 0, text = '', attachments_json = '[]', updated_at = ?
                         WHERE sequence = ? AND account_id = ? AND status IN ('queued', 'dispatched')",
                        params![
                            cursor,
                            st.as_str(),
                            st.feedback_stage().as_str(),
                            now,
                            sequence,
                            &id_str
                        ],
                    )?,
                    None => tx.execute(
                        "UPDATE channel_inbox SET outbox_cursor = MAX(outbox_cursor, ?), updated_at = ?
                         WHERE sequence = ? AND account_id = ? AND status IN ('queued', 'dispatched')",
                        params![cursor, now, sequence, &id_str],
                    )?,
                };
                let mut deleted = Vec::new();
                if changed == 1 && final_status.is_some() {
                    if let Some(raw) = prior_attachments {
                        let ids = media_ids_from_json(&raw);
                        deleted = delete_unreferenced_media(tx, &id_str, &ids)?;
                    }
                    prune_terminal_inbox(tx, id, now)?;
                }
                Ok((changed == 1, deleted))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(updated)
    }

    pub async fn channel_outbox_pull(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        limit: usize,
    ) -> Result<OutboxPullResult> {
        if !valid_package_id(&provider_package) {
            return Err(invalid());
        }
        let limit = limit.clamp(1, 100) as i64;
        let now = now_millis();
        self.transaction(TransactionMode::Deferred, move |tx| {
            match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                AccountFence::StaleGeneration => return Ok(OutboxPullResult::StaleGeneration),
                AccountFence::Revoked => return Ok(OutboxPullResult::Revoked),
                AccountFence::Active { .. } => {}
            }
            let mut stmt = tx.prepare_cached(
                "SELECT o.id, o.generation, o.inbox_sequence, o.baka_outbox_sequence, o.chunk_index,
                        o.conversation_id, o.sender_id, o.reply_target, o.text, o.attachments_json, o.attempts, o.last_error, o.updated_at
                 FROM channel_outbox o
                 JOIN channel_pairings p
                   ON p.account_id = o.account_id
                  AND p.conversation_id = o.conversation_id
                  AND p.sender_id = o.sender_id
                 WHERE o.account_id = ?
                   AND o.status = 'pending'
                   AND o.next_attempt_at <= ?
                   AND p.decision = 'approved'
                 ORDER BY o.id ASC LIMIT ?",
            )?;
            let mut rows = stmt.query(params![id.to_string(), now, limit])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(OutboxItem {
                    id: r.get(0)?,
                    account_id: id,
                    generation: crate::database::unsigned(r.get::<_, i64>(1)?)?,
                    inbox_sequence: r.get(2)?,
                    baka_outbox_sequence: crate::database::unsigned(r.get::<_, i64>(3)?)?,
                    chunk_index: u32::try_from(r.get::<_, i64>(4)?).map_err(|_| invalid())?,
                    conversation_id: r.get(5)?,
                    sender_id: r.get(6)?,
                    reply_target: serde_json::from_str(&r.get::<_, String>(7)?)?,
                    text: r.get(8)?,
                    attachments: parse_attachments_json(&r.get::<_, String>(9)?)?,
                    attempts: u32::try_from(r.get::<_, i64>(10)?).map_err(|_| invalid())?,
                    last_error: r.get(11)?,
                    updated_at: crate::database::unsigned(r.get::<_, i64>(12)?)?,
                });
            }
            let mut fb_stmt = tx.prepare_cached(
                "SELECT sequence, conversation_id, sender_id, reply_target, feedback_stage, updated_at
                 FROM channel_inbox
                 WHERE account_id = ? AND feedback_acked = 0
                 ORDER BY sequence DESC LIMIT 32",
            )?;
            let mut fb_rows = fb_stmt.query([id.to_string()])?;
            let mut feedback = Vec::new();
            while let Some(r) = fb_rows.next()? {
                feedback.push(FeedbackSnapshot {
                    sequence: r.get(0)?,
                    conversation_id: r.get(1)?,
                    sender_id: r.get(2)?,
                    reply_target: serde_json::from_str(&r.get::<_, String>(3)?)?,
                    stage: FeedbackStage::parse(&r.get::<_, String>(4)?)?,
                    updated_at: crate::database::unsigned(r.get::<_, i64>(5)?)?,
                });
            }
            feedback.reverse();
            Ok(OutboxPullResult::Ready { items, feedback })
        })
        .await
    }

    pub async fn channel_feedback_ack(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        through_sequence: i64,
    ) -> Result<FenceResult> {
        if !valid_package_id(&provider_package) || through_sequence <= 0 {
            return Err(invalid());
        }
        let now = now_millis();
        self.transaction(TransactionMode::Immediate, move |tx| {
            match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                AccountFence::StaleGeneration => return Ok(FenceResult::StaleGeneration),
                AccountFence::Revoked => return Ok(FenceResult::Revoked),
                AccountFence::Active { .. } => {}
            }
            tx.execute(
                "UPDATE channel_inbox
                 SET feedback_acked = 1, reply_target = '{}', updated_at = ?
                 WHERE account_id = ?
                   AND sequence <= ?
                   AND feedback_acked = 0
                   AND status IN ('completed', 'failed', 'rejected')",
                params![now, id.to_string(), through_sequence],
            )?;
            prune_terminal_inbox(tx, id, now)?;
            Ok(FenceResult::Applied)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn channel_outbox_ack(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        outbox_id: i64,
        outcome: OutboxAckOutcome,
        error: Option<String>,
        next_reply_target: Option<Value>,
    ) -> Result<OutboxAckResult> {
        if !valid_package_id(&provider_package) || !valid_detail(&error) {
            return Err(invalid());
        }
        let target_json = next_reply_target
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        if target_json
            .as_ref()
            .is_some_and(|raw| raw.len() > PAYLOAD_LIMIT_BYTES)
        {
            return Err(invalid());
        }
        let now = now_millis();
        let (ack_result, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                    AccountFence::StaleGeneration => {
                        return Ok((OutboxAckResult::StaleGeneration, Vec::new()));
                    }
                    AccountFence::Revoked => return Ok((OutboxAckResult::Revoked, Vec::new())),
                    AccountFence::Active { .. } => {}
                }
                let id_str = id.to_string();
                let Some((conv, sender, attempts, attachments_raw)) = tx
                    .query_row(
                        "SELECT conversation_id, sender_id, attempts, attachments_json FROM channel_outbox WHERE id = ? AND account_id = ? AND status = 'pending'",
                        params![outbox_id, &id_str],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        },
                    )
                    .optional()?
                else {
                    return Ok((OutboxAckResult::NotFound, Vec::new()));
                };
                let current = u32::try_from(attempts).map_err(|_| invalid())?;
                let (status, next_attempts, clear_text, stored_err, next_attempt_at) = match outcome
                {
                    OutboxAckOutcome::Delivered => ("delivered", current, true, None, None),
                    OutboxAckOutcome::TerminalFailure => (
                        "failed_terminal",
                        current.saturating_add(1),
                        true,
                        error,
                        None,
                    ),
                    OutboxAckOutcome::RetryableFailure => {
                        let next = current.saturating_add(1);
                        if next >= MAX_OUTBOX_ATTEMPTS {
                            ("failed_terminal", next, true, error, None)
                        } else {
                            let retry_at =
                                now.saturating_add(retry_backoff_ms(outbox_id, next, now));
                            ("pending", next, false, error, Some(retry_at))
                        }
                    }
                };
                tx.execute(
                    "UPDATE channel_outbox SET status = ?, attempts = ?, last_error = ?, next_attempt_at = ?,
                     text = CASE WHEN ? THEN '' ELSE text END,
                     attachments_json = CASE WHEN ? THEN '[]' ELSE attachments_json END,
                     reply_target = COALESCE(?, reply_target), updated_at = ?
                     WHERE id = ? AND account_id = ?",
                    params![
                        status,
                        next_attempts as i64,
                        stored_err,
                        next_attempt_at.unwrap_or(now),
                        clear_text,
                        clear_text,
                        target_json,
                        now,
                        outbox_id,
                        &id_str
                    ],
                )?;
                if outcome == OutboxAckOutcome::Delivered {
                    tx.execute(
                        "UPDATE channel_pairings
                         SET reply_delivered = 1,
                             reply_target = COALESCE(?, reply_target),
                             updated_at = ?
                         WHERE account_id = ? AND conversation_id = ? AND sender_id = ? AND decision = 'approved'",
                        params![target_json.as_deref(), now, &id_str, &conv, &sender],
                    )?;
                    if let Some(target) = target_json.as_deref() {
                        tx.execute(
                            "UPDATE channel_outbox SET reply_target = ?, updated_at = ?
                             WHERE account_id = ? AND conversation_id = ? AND sender_id = ? AND status = 'pending'",
                            params![target, now, &id_str, &conv, &sender],
                        )?;
                    }
                }
                let mut deleted = Vec::new();
                if status != "pending" {
                    let ids = media_ids_from_json(&attachments_raw);
                    deleted = delete_unreferenced_media(tx, &id_str, &ids)?;
                    prune_terminal_history(tx, id, now)?;
                }
                let next_attempt_at = next_attempt_at
                    .map(crate::database::unsigned)
                    .transpose()?;
                Ok((
                    OutboxAckResult::Updated {
                        status: status.into(),
                        attempts: next_attempts,
                        next_attempt_at,
                    },
                    deleted,
                ))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(ack_result)
    }

    pub async fn channel_proactive_targets(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        baka_session_id: String,
    ) -> Result<Option<ProactiveTargets>> {
        if !identifier(&baka_session_id) {
            return Err(invalid());
        }
        self.transaction(TransactionMode::Deferred, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(None);
            }
            let (unanchored, min_cursor): (i64, Option<i64>) = tx.query_row(
                "SELECT
                     COALESCE(SUM(CASE
                         WHEN proactive_session_id IS NULL
                           OR proactive_session_id <> ?
                           OR proactive_outbox_cursor IS NULL
                         THEN 1 ELSE 0
                     END), 0),
                     MIN(CASE
                         WHEN proactive_session_id = ?
                          AND proactive_outbox_cursor IS NOT NULL
                         THEN proactive_outbox_cursor
                         ELSE NULL
                     END)
                 FROM channel_pairings
                 WHERE account_id = ?
                   AND decision = 'approved'
                   AND proactive_enabled = 1
                   AND reply_target <> '{}'",
                params![&baka_session_id, &baka_session_id, id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let unanchored = usize::try_from(unanchored).map_err(|_| invalid())?;
            let min_cursor = min_cursor.map(crate::database::unsigned).transpose()?;
            Ok(Some(ProactiveTargets {
                unanchored,
                min_cursor,
            }))
        })
        .await
    }

    pub async fn channel_proactive_anchor(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        baka_session_id: String,
        cursor: u64,
    ) -> Result<Option<u64>> {
        if !identifier(&baka_session_id) {
            return Err(invalid());
        }
        let cursor = i64::try_from(cursor).map_err(|_| invalid())?;
        self.transaction(TransactionMode::Immediate, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(None);
            }
            let id_str = id.to_string();
            tx.execute(
                "UPDATE channel_pairings
                 SET proactive_session_id = ?, proactive_outbox_cursor = ?
                 WHERE account_id = ?
                   AND decision = 'approved'
                   AND proactive_enabled = 1
                   AND reply_target <> '{}'
                   AND (proactive_session_id IS NULL OR proactive_session_id <> ? OR proactive_outbox_cursor IS NULL)",
                params![&baka_session_id, cursor, &id_str, &baka_session_id],
            )?;
            let min_cursor: Option<i64> = tx.query_row(
                "SELECT MIN(proactive_outbox_cursor)
                 FROM channel_pairings
                 WHERE account_id = ?
                   AND decision = 'approved'
                   AND proactive_enabled = 1
                   AND reply_target <> '{}'
                   AND proactive_session_id = ?
                   AND proactive_outbox_cursor IS NOT NULL",
                params![&id_str, &baka_session_id],
                |r| r.get(0),
            )?;
            min_cursor.map(crate::database::unsigned).transpose()
        })
        .await
    }

    pub async fn channel_proactive_advance(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        baka_session_id: String,
        baka_outbox_sequence: u64,
    ) -> Result<bool> {
        if !identifier(&baka_session_id) {
            return Err(invalid());
        }
        let baka_seq = i64::try_from(baka_outbox_sequence).map_err(|_| invalid())?;
        if baka_seq <= 0 {
            return Err(invalid());
        }
        self.transaction(TransactionMode::Immediate, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(false);
            }
            tx.execute(
                "UPDATE channel_pairings
                 SET proactive_outbox_cursor = MAX(proactive_outbox_cursor, ?)
                 WHERE account_id = ?
                   AND decision = 'approved'
                   AND proactive_enabled = 1
                   AND reply_target <> '{}'
                   AND proactive_session_id = ?
                   AND proactive_outbox_cursor IS NOT NULL
                   AND proactive_outbox_cursor < ?",
                params![baka_seq, id.to_string(), &baka_session_id, baka_seq],
            )?;
            Ok(true)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn channel_proactive_enqueue(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        baka_session_id: String,
        baka_outbox_sequence: u64,
        text: String,
        attachments: Vec<ChannelAttachmentRef>,
    ) -> Result<bool> {
        if !identifier(&baka_session_id)
            || (text.is_empty() && attachments.is_empty())
            || attachments.len() > MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE
        {
            return Err(invalid());
        }
        let baka_seq = i64::try_from(baka_outbox_sequence).map_err(|_| invalid())?;
        if baka_seq <= 0 {
            return Err(invalid());
        }
        let chunks = if text.is_empty() {
            vec![String::new()]
        } else {
            split_utf8_chunks(&text, PAYLOAD_LIMIT_BYTES, MAX_OUTBOX_CHUNKS)
        };
        if chunks.is_empty() {
            return Err(invalid());
        }
        let now = now_millis();
        let (enqueued, deleted_media) = self
            .transaction(TransactionMode::Immediate, move |tx| {
                let id_str = id.to_string();
                let submitted_ids: Vec<Uuid> = attachments.iter().map(|a| a.media_id).collect();
                if !is_active(tx, deployment, id, generation)? {
                    return Ok((false, Vec::new()));
                }
                let resolved_attachments = resolve_staged_attachments(
                    tx,
                    &id_str,
                    generation,
                    "outbound",
                    &attachments,
                )?;
                let attachments_json = serde_json::to_string(&resolved_attachments)?;
                if attachments_json.len() > PAYLOAD_LIMIT_BYTES {
                    return Err(invalid());
                }
                let mut target_stmt = tx.prepare_cached(
                    "SELECT conversation_id, sender_id, reply_target
                     FROM channel_pairings
                     WHERE account_id = ?
                       AND decision = 'approved'
                       AND proactive_enabled = 1
                       AND reply_target <> '{}'
                       AND proactive_session_id = ?
                       AND proactive_outbox_cursor IS NOT NULL
                       AND proactive_outbox_cursor < ?
                     ORDER BY conversation_id, sender_id",
                )?;
                let mut rows = target_stmt.query(params![&id_str, &baka_session_id, baka_seq])?;
                let mut targets = Vec::new();
                while let Some(r) = rows.next()? {
                    targets.push((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ));
                }
                drop(rows);
                drop(target_stmt);
                if targets.is_empty() {
                    let deleted = delete_unreferenced_media(tx, &id_str, &submitted_ids)?;
                    return Ok((true, deleted));
                }
                let mut delivered_stmt = tx.prepare_cached(
                    "SELECT EXISTS(
                         SELECT 1
                         FROM channel_outbox o
                         JOIN channel_inbox i
                           ON i.sequence = o.inbox_sequence
                          AND i.account_id = o.account_id
                         WHERE o.account_id = ?1
                           AND o.conversation_id = ?2
                           AND o.sender_id = ?3
                           AND o.baka_outbox_sequence = ?4
                           AND o.inbox_sequence IS NOT NULL
                           AND i.session_id = ?5
                           AND i.agent_message_id IS NOT NULL
                     )",
                )?;
                let mut insert_stmt = tx.prepare_cached(
                    "INSERT OR IGNORE INTO channel_outbox(
                         account_id, generation, inbox_sequence, baka_session_id, baka_outbox_sequence,
                         chunk_index, conversation_id, sender_id, reply_target, text, attachments_json,
                         status, attempts, next_attempt_at, updated_at
                     )
                     VALUES(?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, 0, ?)",
                )?;
                let mut advance_stmt = tx.prepare_cached(
                    "UPDATE channel_pairings
                     SET proactive_outbox_cursor = MAX(proactive_outbox_cursor, ?)
                     WHERE account_id = ?
                       AND conversation_id = ?
                       AND sender_id = ?
                       AND proactive_session_id = ?",
                )?;
                let mut evicted = 0;
                let mut evicted_media = Vec::new();
                let mut inserted_chunk0 = 0usize;
                for (conv, sender, target) in targets {
                    let already_delivered: bool = delivered_stmt.query_row(
                        params![&id_str, &conv, &sender, baka_seq, &baka_session_id],
                        |r| r.get(0),
                    )?;
                    if !already_delivered {
                        for (index, chunk) in chunks.iter().enumerate() {
                            let row_attachments = if index == 0 {
                                attachments_json.as_str()
                            } else {
                                "[]"
                            };
                            let changed = insert_stmt.execute(params![
                                &id_str,
                                generation as i64,
                                &baka_session_id,
                                baka_seq,
                                index as i64,
                                &conv,
                                &sender,
                                &target,
                                chunk,
                                row_attachments,
                                now,
                            ])?;
                            if index == 0 {
                                inserted_chunk0 += changed;
                            }
                        }
                    }
                    advance_stmt.execute(params![
                        baka_seq,
                        &id_str,
                        &conv,
                        &sender,
                        &baka_session_id
                    ])?;
                    if !already_delivered {
                        let (count, ids) =
                            evict_excess_proactive(tx, &id_str, &conv, &sender, now)?;
                        evicted += count;
                        evicted_media.extend(ids);
                    }
                }
                drop(delivered_stmt);
                drop(insert_stmt);
                drop(advance_stmt);
                if inserted_chunk0 == 0 && !submitted_ids.is_empty() {
                    evicted_media.extend(submitted_ids);
                }
                let deleted = delete_unreferenced_media(tx, &id_str, &evicted_media)?;
                if evicted > 0 {
                    prune_terminal_outbox(tx, id)?;
                }
                Ok((true, deleted))
            })
            .await?;
        if !deleted_media.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted_media).await;
        }
        Ok(enqueued)
    }

    pub async fn channel_interaction_targets(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
    ) -> Result<Vec<ProactiveRecipient>> {
        self.transaction(TransactionMode::Deferred, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(Vec::new());
            }
            let mut stmt = tx.prepare_cached(
                "SELECT conversation_id, sender_id
                 FROM channel_pairings
                 WHERE account_id = ?
                   AND decision = 'approved'
                   AND proactive_enabled = 1
                   AND reply_target IS NOT NULL
                   AND reply_target <> '{}'
                 ORDER BY conversation_id, sender_id",
            )?;
            let mut rows = stmt.query([id.to_string()])?;
            let mut targets = Vec::new();
            while let Some(r) = rows.next()? {
                targets.push(ProactiveRecipient {
                    conversation_id: r.get(0)?,
                    sender_id: r.get(1)?,
                });
            }
            Ok(targets)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn channel_interaction_enqueue(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        conversation_id: String,
        sender_id: String,
        interaction_key: String,
        text: String,
    ) -> Result<InteractionEnqueueResult> {
        if !identifier(&conversation_id)
            || !identifier(&sender_id)
            || !interaction_key.starts_with(INTERACTION_OUTBOX_PREFIX)
            || interaction_key.len() <= INTERACTION_OUTBOX_PREFIX.len()
            || !identifier(&interaction_key)
            || text.is_empty()
        {
            return Err(invalid());
        }
        let chunks = split_utf8_chunks(&text, PAYLOAD_LIMIT_BYTES, MAX_OUTBOX_CHUNKS);
        if chunks.is_empty() {
            return Err(invalid());
        }
        let now = now_millis();
        self.transaction(TransactionMode::Immediate, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(InteractionEnqueueResult::Skipped);
            }
            let id_str = id.to_string();
            let Some(target): Option<String> = tx
                .query_row(
                    "SELECT reply_target
                     FROM channel_pairings
                     WHERE account_id = ?
                       AND conversation_id = ?
                       AND sender_id = ?
                       AND decision = 'approved'
                       AND reply_target IS NOT NULL
                       AND reply_target <> '{}'",
                    params![&id_str, &conversation_id, &sender_id],
                    |r| r.get(0),
                )
                .optional()?
            else {
                return Ok(InteractionEnqueueResult::Skipped);
            };
            let existing: Option<(String, i64, Option<String>)> = tx
                .query_row(
                    "SELECT status, generation, last_error
                     FROM channel_outbox
                     WHERE account_id = ?
                       AND conversation_id = ?
                       AND sender_id = ?
                       AND inbox_sequence IS NULL
                       AND baka_session_id = ?
                       AND baka_outbox_sequence = 1
                       AND chunk_index = 0",
                    params![&id_str, &conversation_id, &sender_id, &interaction_key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((status, existing_gen, last_error)) = existing {
                let recoverable_reset = status == "failed_terminal"
                    && (existing_gen < generation as i64
                        || matches!(
                            last_error.as_deref(),
                            Some(
                                "account_reset"
                                    | "sender_denied"
                                    | "proactive_disabled"
                                    | "credential_replaced"
                                    | "interaction_superseded"
                            )
                        ));
                if !recoverable_reset {
                    return Ok(InteractionEnqueueResult::AlreadyExists);
                }
                tx.execute(
                    "DELETE FROM channel_outbox
                     WHERE account_id = ?
                       AND conversation_id = ?
                       AND sender_id = ?
                       AND inbox_sequence IS NULL
                       AND baka_session_id = ?
                       AND baka_outbox_sequence = 1",
                    params![&id_str, &conversation_id, &sender_id, &interaction_key],
                )?;
            }
            let mut stmt = tx.prepare_cached(
                "INSERT INTO channel_outbox(
                     account_id, generation, inbox_sequence, baka_session_id, baka_outbox_sequence,
                     chunk_index, conversation_id, sender_id, reply_target, text,
                     status, attempts, next_attempt_at, updated_at
                 )
                 VALUES(?, ?, NULL, ?, 1, ?, ?, ?, ?, ?, 'pending', 0, 0, ?)",
            )?;
            for (index, chunk) in chunks.into_iter().enumerate() {
                stmt.execute(params![
                    &id_str,
                    generation as i64,
                    &interaction_key,
                    index as i64,
                    &conversation_id,
                    &sender_id,
                    &target,
                    chunk,
                    now,
                ])?;
            }
            drop(stmt);
            let evicted =
                evict_excess_interactions(tx, &id_str, &conversation_id, &sender_id, now)?;
            if evicted > 0 {
                prune_terminal_outbox(tx, id)?;
            }
            Ok(InteractionEnqueueResult::Enqueued)
        })
        .await
    }

    pub async fn channel_interaction_delivery_status(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        conversation_id: String,
        sender_id: String,
        interaction_key: String,
    ) -> Result<Option<InteractionDelivery>> {
        if !identifier(&conversation_id)
            || !identifier(&sender_id)
            || !interaction_key.starts_with(INTERACTION_OUTBOX_PREFIX)
            || !identifier(&interaction_key)
        {
            return Err(invalid());
        }
        self.transaction(TransactionMode::Deferred, move |tx| {
            if !is_active(tx, deployment, id, generation)? {
                return Ok(None);
            }
            let (total, delivered, failed, max_updated): (i64, i64, i64, Option<i64>) = tx
                .query_row(
                    "SELECT
                         COUNT(*),
                         COALESCE(SUM(CASE WHEN status = 'delivered' THEN 1 ELSE 0 END), 0),
                         COALESCE(SUM(CASE WHEN status = 'failed_terminal' THEN 1 ELSE 0 END), 0),
                         MAX(updated_at)
                     FROM channel_outbox
                     WHERE account_id = ?
                       AND conversation_id = ?
                       AND sender_id = ?
                       AND inbox_sequence IS NULL
                       AND baka_session_id = ?
                       AND baka_outbox_sequence = 1",
                    params![
                        id.to_string(),
                        &conversation_id,
                        &sender_id,
                        &interaction_key
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?;
            if total == 0 {
                return Ok(None);
            }
            let ts = crate::database::unsigned(max_updated.unwrap_or(0))?;
            Ok(Some(if failed > 0 {
                InteractionDelivery::FailedTerminal
            } else if delivered == total {
                InteractionDelivery::Delivered { delivered_at: ts }
            } else {
                InteractionDelivery::Pending { updated_at: ts }
            }))
        })
        .await
    }
}
