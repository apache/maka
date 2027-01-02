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

use crate::{
    ConfigError, ConfigurationStore, Result, TransactionMode,
    channels::{AccountFence, check_fence, is_active, now_millis, valid_package_id},
};
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_CHANNEL_MEDIA_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_CHANNEL_ATTACHMENTS_PER_MESSAGE: usize = 10;
const MAX_STAGED_MEDIA_PER_ACCOUNT: i64 = 256;
const STAGED_MEDIA_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_NAME_BYTES: usize = 255;
const MAX_MIME_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ChannelAttachmentKind")]
pub enum ChannelAttachmentKind {
    Image,
    Audio,
    Video,
    File,
}

impl ChannelAttachmentKind {
    pub fn from_mime(mime: &str) -> Self {
        let lower = mime.trim().to_ascii_lowercase();
        if lower.starts_with("image/") {
            Self::Image
        } else if lower.starts_with("audio/") {
            Self::Audio
        } else if lower.starts_with("video/") {
            Self::Video
        } else {
            Self::File
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::File => "file",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self> {
        match raw {
            "image" => Ok(Self::Image),
            "audio" => Ok(Self::Audio),
            "video" => Ok(Self::Video),
            "file" => Ok(Self::File),
            _ => Err(ConfigError::Invalid(
                "invalid channel attachment kind".into(),
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageOutboundMedia {
    Staged(ChannelAttachmentRef),
    Inactive,
    CapacityReached,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ChannelAttachmentRef")]
pub struct ChannelAttachmentRef {
    pub media_id: Uuid,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub kind: ChannelAttachmentKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelMediaCapabilities {
    pub supports_inbound: bool,
    pub supports_outbound: bool,
    pub max_inbound_bytes: u64,
    pub max_outbound_bytes: u64,
    pub outbound_image_max_bytes: u64,
}

impl ChannelMediaCapabilities {
    pub fn for_kind(channel_kind: &str) -> Self {
        match channel_kind.trim().to_ascii_lowercase().as_str() {
            "telegram" | "feishu" => Self {
                supports_inbound: true,
                supports_outbound: true,
                max_inbound_bytes: MAX_CHANNEL_MEDIA_BYTES as u64,
                max_outbound_bytes: MAX_CHANNEL_MEDIA_BYTES as u64,
                outbound_image_max_bytes: 10 * 1024 * 1024,
            },
            _ => Self {
                supports_inbound: false,
                supports_outbound: false,
                max_inbound_bytes: 0,
                max_outbound_bytes: 0,
                outbound_image_max_bytes: 0,
            },
        }
    }
}

pub fn format_degraded_attachment_notice(name: &str, bytes: u64, reason: Option<&str>) -> String {
    let size = format_human_bytes(bytes);
    match reason {
        Some(reason) if !reason.trim().is_empty() => {
            format!("[Attachment ({reason}): {name} ({size})]")
        }
        _ => format!("[Attachment: {name} ({size})]"),
    }
}

fn format_human_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
#[schemars(rename = "ChannelMediaPutResult")]
pub enum ChannelMediaPutResult {
    Stored { attachment: ChannelAttachmentRef },
    StaleGeneration,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelMediaGetResult {
    Ready {
        attachment: ChannelAttachmentRef,
        bytes: Vec<u8>,
    },
    NotFound,
    StaleGeneration,
    Revoked,
}

fn sanitize_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim().rsplit(['/', '\\']).next().unwrap_or("").trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_BYTES || trimmed.chars().any(char::is_control)
    {
        return Err(ConfigError::Invalid("invalid channel media name".into()));
    }
    Ok(trimmed.to_owned())
}

fn sanitize_mime(raw: &str) -> Result<String> {
    let trimmed = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > MAX_MIME_BYTES
        || !trimmed.contains('/')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ConfigError::Invalid(
            "invalid channel media mime type".into(),
        ));
    }
    Ok(trimmed)
}

fn write_media_file(dir: &Path, media_id: Uuid, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let tmp_path = dir.join(format!("{media_id}.tmp"));
    let final_path = dir.join(media_id.to_string());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut file = options.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, &final_path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_res
}

fn read_media_file(
    dir: &Path,
    media_id: Uuid,
    max_bytes: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let path = dir.join(media_id.to_string());
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let meta = file.metadata()?;
    if meta.len() > max_bytes as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "channel media file exceeds byte cap",
        ));
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    use std::io::Read;
    file.read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "channel media file exceeds byte cap",
        ));
    }
    Ok(Some(buf))
}

pub(crate) async fn unlink_media_files_async(dir: PathBuf, ids: Vec<Uuid>) {
    if ids.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        for id in ids {
            let _ = std::fs::remove_file(dir.join(id.to_string()));
        }
    })
    .await;
}

pub(crate) fn delete_unreferenced_media(
    tx: &Connection,
    account_id: &str,
    candidates: &[Uuid],
) -> Result<Vec<Uuid>> {
    let mut seen = std::collections::HashSet::with_capacity(candidates.len());
    let candidates: Vec<(Uuid, String)> = candidates
        .iter()
        .filter(|id| seen.insert(**id))
        .map(|id| (*id, id.to_string()))
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let candidates_json = serde_json::to_string(
        &candidates
            .iter()
            .map(|(_, id)| id.as_str())
            .collect::<Vec<_>>(),
    )?;
    let mut referenced = std::collections::HashSet::with_capacity(candidates.len());
    for sql in [
        "SELECT c.value
         FROM channel_inbox i
         CROSS JOIN json_each(i.attachments_json) j
         CROSS JOIN json_each(?2) c
         WHERE i.account_id = ?1
           AND i.status IN ('queued', 'dispatched')
           AND c.value = json_extract(j.value, '$.mediaId')",
        "SELECT c.value
         FROM channel_outbox o
         CROSS JOIN json_each(o.attachments_json) j
         CROSS JOIN json_each(?2) c
         WHERE o.account_id = ?1
           AND o.status = 'pending'
           AND c.value = json_extract(j.value, '$.mediaId')",
    ] {
        let mut stmt = tx.prepare_cached(sql)?;
        let mut rows = stmt.query(params![account_id, candidates_json])?;
        while let Some(row) = rows.next()? {
            referenced.insert(row.get::<_, String>(0)?);
            if referenced.len() == candidates.len() {
                break;
            }
        }
        if referenced.len() == candidates.len() {
            break;
        }
    }

    let mut deleted = Vec::new();
    for (uuid, id) in candidates {
        if !referenced.contains(&id) {
            let changed = tx.execute(
                "DELETE FROM channel_media WHERE id = ? AND account_id = ?",
                params![&id, account_id],
            )?;
            if changed > 0 {
                deleted.push(uuid);
            }
        }
    }
    Ok(deleted)
}

pub(crate) fn delete_stale_generation_media(
    tx: &Connection,
    account_id: &str,
    current_generation: u64,
) -> Result<Vec<Uuid>> {
    let mut stmt =
        tx.prepare_cached("SELECT id FROM channel_media WHERE account_id = ? AND generation < ?")?;
    let mut rows = stmt.query(params![account_id, current_generation as i64])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        if let Ok(uuid) = Uuid::parse_str(&row.get::<_, String>(0)?) {
            ids.push(uuid);
        }
    }
    drop(rows);
    drop(stmt);
    if !ids.is_empty() {
        tx.execute(
            "DELETE FROM channel_media WHERE account_id = ? AND generation < ?",
            params![account_id, current_generation as i64],
        )?;
    }
    Ok(ids)
}

pub(crate) fn collect_media_ids_from_query<P: rusqlite::Params>(
    tx: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<Uuid>> {
    let mut stmt = tx.prepare_cached(sql)?;
    let mut rows = stmt.query(params)?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        let json: String = row.get(0)?;
        if let Ok(atts) = parse_attachments_json(&json) {
            for att in atts {
                ids.push(att.media_id);
            }
        }
    }
    Ok(ids)
}

pub(crate) fn strip_stale_generation_attachments(
    tx: &Connection,
    account_id: &str,
    current_generation: u64,
    now: i64,
) -> Result<()> {
    let current_gen = current_generation as i64;
    tx.execute(
        "UPDATE channel_outbox
         SET attachments_json = '[]',
             status = 'failed_terminal',
             last_error = COALESCE(last_error, 'generation_changed'),
             next_attempt_at = ?1,
             updated_at = ?1
         WHERE account_id = ?2
           AND generation < ?3
           AND status = 'pending'
           AND attachments_json != '[]'
           AND TRIM(text) = ''",
        params![now, account_id, current_gen],
    )?;
    tx.execute(
        "UPDATE channel_outbox
         SET attachments_json = '[]',
             updated_at = ?1
         WHERE account_id = ?2
           AND generation < ?3
           AND status = 'pending'
           AND attachments_json != '[]'",
        params![now, account_id, current_gen],
    )?;
    tx.execute(
        "UPDATE channel_inbox
         SET attachments_json = '[]',
             status = 'rejected',
             feedback_stage = 'failed',
             feedback_acked = 1,
             updated_at = ?1
         WHERE account_id = ?2
           AND generation < ?3
           AND status IN ('queued', 'dispatched')
           AND attachments_json != '[]'
           AND TRIM(text) = ''",
        params![now, account_id, current_gen],
    )?;
    tx.execute(
        "UPDATE channel_inbox
         SET attachments_json = '[]',
             updated_at = ?1
         WHERE account_id = ?2
           AND generation < ?3
           AND status IN ('queued', 'dispatched')
           AND attachments_json != '[]'",
        params![now, account_id, current_gen],
    )?;
    Ok(())
}

pub(crate) fn delete_account_media(tx: &Connection, account_id: &str) -> Result<Vec<Uuid>> {
    let mut stmt = tx.prepare_cached("SELECT id FROM channel_media WHERE account_id = ?")?;
    let mut rows = stmt.query([account_id])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        if let Ok(uuid) = Uuid::parse_str(&row.get::<_, String>(0)?) {
            ids.push(uuid);
        }
    }
    drop(rows);
    drop(stmt);
    if !ids.is_empty() {
        tx.execute(
            "DELETE FROM channel_media WHERE account_id = ?",
            [account_id],
        )?;
    }
    Ok(ids)
}

fn sweep_expired_media(tx: &Connection, account_id: &str, now: i64) -> Result<Vec<Uuid>> {
    let cutoff = now.saturating_sub(STAGED_MEDIA_TTL_MS);
    let mut stmt = tx.prepare_cached(
        "SELECT m.id
         FROM channel_media m
         WHERE m.account_id = ?1
           AND m.created_at < ?2
           AND NOT EXISTS (
               SELECT 1
               FROM channel_inbox i, json_each(i.attachments_json) j
               WHERE i.account_id = ?1
                 AND i.status IN ('queued', 'dispatched')
                 AND json_extract(j.value, '$.mediaId') = m.id
           )
           AND NOT EXISTS (
               SELECT 1
               FROM channel_outbox o, json_each(o.attachments_json) j
               WHERE o.account_id = ?1
                 AND o.status = 'pending'
                 AND json_extract(j.value, '$.mediaId') = m.id
           )
         ORDER BY m.created_at ASC
         LIMIT 64",
    )?;
    let mut rows = stmt.query(params![account_id, cutoff])?;
    let mut expired = Vec::new();
    while let Some(row) = rows.next()? {
        if let Ok(uuid) = Uuid::parse_str(&row.get::<_, String>(0)?) {
            expired.push(uuid);
        }
    }
    drop(rows);
    drop(stmt);
    let mut deleted = Vec::with_capacity(expired.len());
    for id in expired {
        let changed = tx.execute(
            "DELETE FROM channel_media WHERE id = ? AND account_id = ?",
            params![id.to_string(), account_id],
        )?;
        if changed > 0 {
            deleted.push(id);
        }
    }
    Ok(deleted)
}

pub(crate) fn parse_attachments_json(raw: &str) -> Result<Vec<ChannelAttachmentRef>> {
    let parsed: Vec<ChannelAttachmentRef> = serde_json::from_str(raw)?;
    Ok(parsed)
}

impl ConfigurationStore {
    pub(crate) fn channel_media_dir(&self) -> Result<PathBuf> {
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| ConfigError::Invalid("configuration root closed".into()))?;
        Ok(owner.canonical_path().join("channel-media"))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn channel_media_put(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<ChannelMediaPutResult> {
        if !valid_package_id(&provider_package)
            || bytes.is_empty()
            || bytes.len() > MAX_CHANNEL_MEDIA_BYTES
        {
            return Err(ConfigError::Invalid("invalid channel media upload".into()));
        }
        let name = sanitize_name(&name)?;
        let mime_type = sanitize_mime(&mime_type)?;
        let kind = ChannelAttachmentKind::from_mime(&mime_type);
        let byte_len = bytes.len() as u64;

        let provider_check = provider_package.clone();
        let preflight = self
            .transaction(TransactionMode::Deferred, move |tx| {
                check_fence(tx, deployment, Some(&provider_check), id, generation)
            })
            .await?;
        match preflight {
            AccountFence::StaleGeneration => return Ok(ChannelMediaPutResult::StaleGeneration),
            AccountFence::Revoked => return Ok(ChannelMediaPutResult::Revoked),
            AccountFence::Active { .. } => {}
        }

        let dir = self.channel_media_dir()?;
        let media_id = Uuid::new_v4();
        let write_dir = dir.clone();
        tokio::task::spawn_blocking(move || write_media_file(&write_dir, media_id, &bytes))
            .await
            .map_err(|e| ConfigError::Invalid(format!("channel media write task failed: {e}")))??;

        let now = now_millis();
        let name_db = name.clone();
        let mime_db = mime_type.clone();
        let tx_res = self
            .transaction(TransactionMode::Immediate, move |tx| {
                match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                    AccountFence::StaleGeneration => {
                        return Ok((ChannelMediaPutResult::StaleGeneration, Vec::new()));
                    }
                    AccountFence::Revoked => {
                        return Ok((ChannelMediaPutResult::Revoked, Vec::new()));
                    }
                    AccountFence::Active { .. } => {}
                }
                let id_str = id.to_string();
                let swept = sweep_expired_media(tx, &id_str, now)?;
                let count: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM channel_media WHERE account_id = ?",
                    [&id_str],
                    |r| r.get(0),
                )?;
                if count >= MAX_STAGED_MEDIA_PER_ACCOUNT {
                    return Err(ConfigError::Invalid("channel media staging capacity reached".into()));
                }
                tx.execute(
                    "INSERT INTO channel_media(id, account_id, generation, direction, name, mime_type, bytes, kind, created_at)
                     VALUES(?, ?, ?, 'inbound', ?, ?, ?, ?, ?)",
                    params![
                        media_id.to_string(),
                        &id_str,
                        generation as i64,
                        &name_db,
                        &mime_db,
                        byte_len as i64,
                        kind.as_str(),
                        now,
                    ],
                )?;
                Ok((
                    ChannelMediaPutResult::Stored {
                        attachment: ChannelAttachmentRef {
                            media_id,
                            name: name_db,
                            mime_type: mime_db,
                            bytes: byte_len,
                            kind,
                        },
                    },
                    swept,
                ))
            })
            .await;

        match tx_res {
            Ok((result @ ChannelMediaPutResult::Stored { .. }, swept)) => {
                unlink_media_files_async(dir, swept).await;
                Ok(result)
            }
            Ok((result, swept)) => {
                let mut to_remove = swept;
                to_remove.push(media_id);
                unlink_media_files_async(dir, to_remove).await;
                Ok(result)
            }
            Err(err) => {
                unlink_media_files_async(dir, vec![media_id]).await;
                Err(err)
            }
        }
    }

    pub async fn channel_media_get(
        &self,
        deployment: Uuid,
        provider_package: String,
        id: Uuid,
        generation: u64,
        media_id: Uuid,
    ) -> Result<ChannelMediaGetResult> {
        if !valid_package_id(&provider_package) {
            return Err(ConfigError::Invalid("invalid channel provider".into()));
        }
        let meta = self
            .transaction(TransactionMode::Deferred, move |tx| {
                match check_fence(tx, deployment, Some(&provider_package), id, generation)? {
                    AccountFence::StaleGeneration => {
                        return Ok(Err(ChannelMediaGetResult::StaleGeneration));
                    }
                    AccountFence::Revoked => return Ok(Err(ChannelMediaGetResult::Revoked)),
                    AccountFence::Active { .. } => {}
                }
                let row = tx
                    .query_row(
                        "SELECT name, mime_type, bytes, kind
                         FROM channel_media
                         WHERE id = ? AND account_id = ? AND generation = ? AND direction = 'outbound'",
                        params![media_id.to_string(), id.to_string(), generation as i64],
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
                    return Ok(Err(ChannelMediaGetResult::NotFound));
                };
                Ok(Ok(ChannelAttachmentRef {
                    media_id,
                    name,
                    mime_type,
                    bytes: crate::database::unsigned(bytes)?,
                    kind: ChannelAttachmentKind::parse(&kind)?,
                }))
            })
            .await?;

        let attachment = match meta {
            Ok(att) => att,
            Err(other) => return Ok(other),
        };
        let dir = self.channel_media_dir()?;
        let data = tokio::task::spawn_blocking(move || {
            read_media_file(&dir, media_id, MAX_CHANNEL_MEDIA_BYTES)
        })
        .await
        .map_err(|e| ConfigError::Invalid(format!("channel media read task failed: {e}")))??;
        let Some(bytes) = data else {
            return Ok(ChannelMediaGetResult::NotFound);
        };
        Ok(ChannelMediaGetResult::Ready { attachment, bytes })
    }

    pub async fn channel_media_stage_outbound(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) -> Result<StageOutboundMedia> {
        if bytes.is_empty() || bytes.len() > MAX_CHANNEL_MEDIA_BYTES {
            return Err(ConfigError::Invalid(
                "invalid outbound channel media".into(),
            ));
        }
        let name = sanitize_name(&name)?;
        let mime_type = sanitize_mime(&mime_type)?;
        let kind = ChannelAttachmentKind::from_mime(&mime_type);
        let byte_len = bytes.len() as u64;

        let active = self
            .transaction(TransactionMode::Deferred, move |tx| {
                is_active(tx, deployment, id, generation)
            })
            .await?;
        if !active {
            return Ok(StageOutboundMedia::Inactive);
        }

        let dir = self.channel_media_dir()?;
        let media_id = Uuid::new_v4();
        let write_dir = dir.clone();
        tokio::task::spawn_blocking(move || write_media_file(&write_dir, media_id, &bytes))
            .await
            .map_err(|e| ConfigError::Invalid(format!("channel media write task failed: {e}")))??;

        let now = now_millis();
        let name_db = name.clone();
        let mime_db = mime_type.clone();
        let tx_res = self
            .transaction(TransactionMode::Immediate, move |tx| {
                if !is_active(tx, deployment, id, generation)? {
                    return Ok((StageOutboundMedia::Inactive, Vec::new()));
                }
                let id_str = id.to_string();
                let swept = sweep_expired_media(tx, &id_str, now)?;
                let count: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM channel_media WHERE account_id = ?",
                    [&id_str],
                    |r| r.get(0),
                )?;
                if count >= MAX_STAGED_MEDIA_PER_ACCOUNT {
                    return Ok((StageOutboundMedia::CapacityReached, swept));
                }
                tx.execute(
                    "INSERT INTO channel_media(id, account_id, generation, direction, name, mime_type, bytes, kind, created_at)
                     VALUES(?, ?, ?, 'outbound', ?, ?, ?, ?, ?)",
                    params![
                        media_id.to_string(),
                        &id_str,
                        generation as i64,
                        &name_db,
                        &mime_db,
                        byte_len as i64,
                        kind.as_str(),
                        now,
                    ],
                )?;
                Ok((
                    StageOutboundMedia::Staged(ChannelAttachmentRef {
                        media_id,
                        name: name_db,
                        mime_type: mime_db,
                        bytes: byte_len,
                        kind,
                    }),
                    swept,
                ))
            })
            .await;

        match tx_res {
            Ok((StageOutboundMedia::Staged(att), swept)) => {
                unlink_media_files_async(dir, swept).await;
                Ok(StageOutboundMedia::Staged(att))
            }
            Ok((outcome, mut swept)) => {
                swept.push(media_id);
                unlink_media_files_async(dir, swept).await;
                Ok(outcome)
            }
            Err(err) => {
                unlink_media_files_async(dir, vec![media_id]).await;
                Err(err)
            }
        }
    }

    pub async fn channel_media_read_inbound(
        &self,
        deployment: Uuid,
        id: Uuid,
        generation: u64,
        media_id: Uuid,
    ) -> Result<Option<(ChannelAttachmentRef, Vec<u8>)>> {
        let meta = self
            .transaction(TransactionMode::Deferred, move |tx| {
                if !is_active(tx, deployment, id, generation)? {
                    return Ok(None);
                }
                let row = tx
                    .query_row(
                        "SELECT name, mime_type, bytes, kind
                         FROM channel_media
                         WHERE id = ? AND account_id = ? AND generation = ? AND direction = 'inbound'",
                        params![media_id.to_string(), id.to_string(), generation as i64],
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
                    return Ok(None);
                };
                Ok(Some(ChannelAttachmentRef {
                    media_id,
                    name,
                    mime_type,
                    bytes: crate::database::unsigned(bytes)?,
                    kind: ChannelAttachmentKind::parse(&kind)?,
                }))
            })
            .await?;
        let Some(attachment) = meta else {
            return Ok(None);
        };
        let dir = self.channel_media_dir()?;
        let data = tokio::task::spawn_blocking(move || {
            read_media_file(&dir, media_id, MAX_CHANNEL_MEDIA_BYTES)
        })
        .await
        .map_err(|e| ConfigError::Invalid(format!("channel media read task failed: {e}")))??;
        Ok(data.map(|bytes| (attachment, bytes)))
    }

    pub async fn channel_media_cleanup(&self, id: Uuid, media_ids: Vec<Uuid>) -> Result<()> {
        if media_ids.is_empty() {
            return Ok(());
        }
        let deleted = self
            .transaction(TransactionMode::Immediate, move |tx| {
                delete_unreferenced_media(tx, &id.to_string(), &media_ids)
            })
            .await?;
        if !deleted.is_empty()
            && let Ok(dir) = self.channel_media_dir()
        {
            unlink_media_files_async(dir, deleted).await;
        }
        Ok(())
    }
}
