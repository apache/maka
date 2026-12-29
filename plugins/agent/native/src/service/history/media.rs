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

use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_facts::{
    artifact::{Artifact, ArtifactKind},
    attachment::StorageRef,
};
use maka_agent_state::artifacts::{ArtifactScope, SessionScope};

fn id(reference: &StorageRef, session: &str) -> Result<String, String> {
    match reference {
        StorageRef::SessionFile {
            session_id,
            relative_path,
        } if session_id == session => Ok(relative_path.clone()),
        _ => Err("agent_image_source_invalid".into()),
    }
}
fn supported_image(artifact: &Artifact) -> bool {
    artifact.kind == ArtifactKind::Image
        && matches!(
            artifact.mime_type.as_deref(),
            Some("image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif")
        )
}
fn supported_media(artifact: &Artifact) -> bool {
    if supported_image(artifact) {
        return true;
    }
    match (artifact.kind, artifact.mime_type.as_deref()) {
        (ArtifactKind::Audio, Some(mime)) => mime.starts_with("audio/"),
        (ArtifactKind::Video, Some(mime)) => mime.starts_with("video/"),
        _ => false,
    }
}
fn validate(image: &maka_agent_state::artifacts::ArtifactChunk) -> Result<(), String> {
    if !supported_media(&image.record.artifact) {
        return Err("agent_image_source_invalid".into());
    }
    Ok(())
}
pub(crate) async fn attachment_is_image(
    owner: &Owner,
    scope: &Scope,
    input: ui::AttachmentIsImageRead,
) -> Result<bool, String> {
    Ok(attachment_descriptor(owner, scope, input)
        .await?
        .is_some_and(|descriptor| descriptor.is_image))
}

pub(crate) async fn attachment_descriptor(
    owner: &Owner,
    scope: &Scope,
    input: ui::AttachmentIsImageRead,
) -> Result<Option<ui::AttachmentDescriptor>, String> {
    authorize(owner, scope, &input.session_id).await?;
    let descriptor = scoped_state(owner, scope)?
        .artifacts()
        .reference_descriptor(
            SessionScope {
                owner: owner.run_owner(),
                session: input.session_id.clone(),
            },
            input.id,
        )
        .await
        .map_err(|e| e.to_string())?;
    check_cancelled(scope)?;
    Ok(descriptor.map(|record| {
        let is_image = supported_image(&record.artifact);
        ui::AttachmentDescriptor {
            name: record.artifact.name,
            mime_type: record.artifact.mime_type,
            bytes: record.payload.bytes,
            is_image,
        }
    }))
}

#[derive(Clone, Copy)]
pub(crate) enum AttachmentReadMode {
    Raw {
        max_bytes: u64,
    },
    FilePreview {
        image_only: bool,
        max_text_bytes: u64,
        max_image_bytes: u64,
    },
}

pub(crate) enum AttachmentReadOutcome {
    Absent,
    VersionMismatch {
        current_version: String,
        total_bytes: u64,
    },
    TooLarge {
        total_bytes: u64,
    },
    Binary {
        total_bytes: u64,
    },
    Ready {
        record: maka_agent_facts::artifact::PublishedArtifact,
        bytes: Vec<u8>,
        is_supported_image: bool,
    },
}

const ATTACHMENT_READ_CHUNK: usize = 32 * 1024;

fn read_bounded_stream(
    record: &maka_agent_facts::artifact::PublishedArtifact,
    reader: &mut dyn std::io::Read,
    require_user_upload: bool,
    expected_version: Option<&str>,
    mode: AttachmentReadMode,
    cancel: &tokio_util::sync::CancellationToken,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<AttachmentReadOutcome, String> {
    if require_user_upload
        && record.artifact.source != maka_agent_facts::artifact::ArtifactSource::UserUpload
    {
        return Err("agent_image_source_invalid".into());
    }
    let total = record.payload.bytes;
    let version = record.payload.digest.clone();
    if expected_version.is_some_and(|expected| expected != version) {
        return Ok(AttachmentReadOutcome::VersionMismatch {
            current_version: version,
            total_bytes: total,
        });
    }

    match mode {
        AttachmentReadMode::Raw { max_bytes } => {
            if total > max_bytes {
                return Ok(AttachmentReadOutcome::TooLarge { total_bytes: total });
            }
            let expected_len = usize::try_from(total).map_err(|_| "agent_files_unavailable")?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(expected_len)
                .map_err(|_| "agent_files_unavailable")?;
            let mut buf = [0u8; ATTACHMENT_READ_CHUNK];
            while bytes.len() < expected_len {
                if cancel.is_cancelled() || stop.is_cancelled() {
                    return Err("agent_files_cancelled".into());
                }
                let want = (expected_len - bytes.len()).min(buf.len());
                let n = reader
                    .read(&mut buf[..want])
                    .map_err(|_| "agent_files_unavailable")?;
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            if bytes.len() != expected_len {
                return Ok(AttachmentReadOutcome::VersionMismatch {
                    current_version: version,
                    total_bytes: total,
                });
            }
            Ok(AttachmentReadOutcome::Ready {
                record: record.clone(),
                bytes,
                is_supported_image: false,
            })
        }
        AttachmentReadMode::FilePreview {
            image_only,
            max_text_bytes,
            max_image_bytes,
        } => {
            if image_only && total == 0 {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: 0 });
            }
            let probe_len = usize::try_from(total.min(ATTACHMENT_READ_CHUNK as u64))
                .map_err(|_| "agent_files_unavailable")?;
            let mut probe = Vec::new();
            probe
                .try_reserve_exact(probe_len)
                .map_err(|_| "agent_files_unavailable")?;
            let mut buf = [0u8; ATTACHMENT_READ_CHUNK];
            while probe.len() < probe_len {
                if cancel.is_cancelled() || stop.is_cancelled() {
                    return Err("agent_files_cancelled".into());
                }
                let want = (probe_len - probe.len()).min(buf.len());
                let n = reader
                    .read(&mut buf[..want])
                    .map_err(|_| "agent_files_unavailable")?;
                if n == 0 {
                    break;
                }
                probe.extend_from_slice(&buf[..n]);
            }
            let sniffed = maka_agent_facts::attachment::sniff_binary_mime(&probe);
            let is_supported_image = matches!(
                sniffed,
                Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
            );
            if image_only && !is_supported_image {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: total });
            }
            if !is_supported_image
                && (sniffed.is_some()
                    || record.artifact.kind == ArtifactKind::Pdf
                    || probe.contains(&0)
                    || total > max_text_bytes)
            {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: total });
            }
            if is_supported_image && total > max_image_bytes {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: total });
            }
            let expected_len = usize::try_from(total).map_err(|_| "agent_files_unavailable")?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(expected_len)
                .map_err(|_| "agent_files_unavailable")?;
            bytes.extend_from_slice(&probe);
            while bytes.len() < expected_len {
                if cancel.is_cancelled() || stop.is_cancelled() {
                    return Err("agent_files_cancelled".into());
                }
                let want = (expected_len - bytes.len()).min(buf.len());
                let n = reader
                    .read(&mut buf[..want])
                    .map_err(|_| "agent_files_unavailable")?;
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            if bytes.len() != expected_len {
                return Ok(AttachmentReadOutcome::VersionMismatch {
                    current_version: version,
                    total_bytes: total,
                });
            }
            Ok(AttachmentReadOutcome::Ready {
                record: record.clone(),
                bytes,
                is_supported_image,
            })
        }
    }
}

/// Resolves an attachment target once under pre/post session authorization and reads its
/// bytes in a single store transaction (or resolved snapshot handle) with cancellation checks.
pub(crate) async fn read_attachment_bytes(
    owner: &Owner,
    scope: &Scope,
    session_id: &str,
    source: &ui::AttachmentImageSource,
    expected_version: Option<&str>,
    mode: AttachmentReadMode,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<AttachmentReadOutcome, String> {
    authorize(owner, scope, session_id).await?;
    if stop.is_cancelled() {
        return Err("agent_files_cancelled".into());
    }
    let cancel = scope.cancellation.clone();
    let stop_token = stop.clone();
    let expected = expected_version.map(str::to_owned);

    let outcome = match source {
        ui::AttachmentImageSource::Uploaded { id: artifact_id } => scoped_state(owner, scope)?
            .artifacts()
            .with_published_content(
                SessionScope {
                    owner: owner.run_owner(),
                    session: session_id.to_owned(),
                },
                artifact_id.clone(),
                move |record, reader| {
                    read_bounded_stream(
                        record,
                        reader,
                        true,
                        expected.as_deref(),
                        mode,
                        &cancel,
                        &stop_token,
                    )
                },
            )
            .await
            .map_err(|error| error.to_string())?
            .transpose()?
            .unwrap_or(AttachmentReadOutcome::Absent),
        ui::AttachmentImageSource::RoomAvatar { avatar_id } => {
            if !maka_agent_facts::room::is_valid_room_avatar_id(avatar_id) {
                return Err("agent_image_source_invalid".into());
            }
            let artifact_id = maka_agent_facts::artifact::upload_artifact_id(session_id, avatar_id);
            scoped_state(owner, scope)?
                .artifacts()
                .with_published_content(
                    SessionScope {
                        owner: owner.run_owner(),
                        session: session_id.to_owned(),
                    },
                    artifact_id,
                    move |record, reader| {
                        read_bounded_stream(
                            record,
                            reader,
                            true,
                            expected.as_deref(),
                            mode,
                            &cancel,
                            &stop_token,
                        )
                    },
                )
                .await
                .map_err(|error| error.to_string())?
                .transpose()?
                .unwrap_or(AttachmentReadOutcome::Absent)
        }
        ui::AttachmentImageSource::Room {
            message_id,
            attachment_index,
        } => {
            let Some(message) = scoped_state(owner, scope)?
                .rooms(owner.run_owner())
                .get(session_id, message_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                check_cancelled(scope)?;
                return Ok(AttachmentReadOutcome::Absent);
            };
            let Some(attachment) = message
                .content
                .attachments
                .as_ref()
                .and_then(|attachments| attachments.get(*attachment_index as usize))
            else {
                check_cancelled(scope)?;
                return Ok(AttachmentReadOutcome::Absent);
            };
            let artifact_id = id(&attachment.storage_ref, session_id)?;
            scoped_state(owner, scope)?
                .artifacts()
                .with_published_content(
                    SessionScope {
                        owner: owner.run_owner(),
                        session: session_id.to_owned(),
                    },
                    artifact_id,
                    move |record, reader| {
                        read_bounded_stream(
                            record,
                            reader,
                            true,
                            expected.as_deref(),
                            mode,
                            &cancel,
                            &stop_token,
                        )
                    },
                )
                .await
                .map_err(|error| error.to_string())?
                .transpose()?
                .unwrap_or(AttachmentReadOutcome::Absent)
        }
        ui::AttachmentImageSource::Artifact { id: artifact_id } => scoped_state(owner, scope)?
            .artifacts()
            .with_reference_published_content(
                SessionScope {
                    owner: owner.run_owner(),
                    session: session_id.to_owned(),
                },
                artifact_id.clone(),
                move |record, reader| {
                    read_bounded_stream(
                        record,
                        reader,
                        false,
                        expected.as_deref(),
                        mode,
                        &cancel,
                        &stop_token,
                    )
                },
            )
            .await
            .map_err(|error| error.to_string())?
            .transpose()?
            .unwrap_or(AttachmentReadOutcome::Absent),
        ui::AttachmentImageSource::History {
            through,
            position,
            attachment_index,
        } => {
            position.validate().map_err(str::to_owned)?;
            let history = scoped_state(owner, scope)?
                .session_history(owner.run_owner(), session_id.to_owned());
            let cut = cut(&history, Some(*through)).await?;
            let tree = maka_agent_state::session_history::source_tree::SourceTree::live_with_stop(
                &history,
                &cut,
                Some(stop),
            )
            .await
            .map_err(|error| error.to_string())?;
            let selected = source::selected(
                &tree,
                position,
                &mut source::Cache::default(),
                &scope.cancellation,
            )
            .await?;
            let Some(attachment) = selected
                .row
                .chunk
                .attachments
                .get(*attachment_index as usize)
            else {
                check_cancelled(scope)?;
                return Ok(AttachmentReadOutcome::Absent);
            };
            match &selected.data {
                data::DataSource::Snapshot(snapshot) => {
                    use maka_agent_state::session_history::source_tree::SourceItem;
                    let (run_owner, run_session, run) = match &selected.item {
                        SourceItem::Canonical(item) => {
                            let run_source = selected
                                .data
                                .run_source(item.recorded.run)
                                .await
                                .map_err(|error| error.to_string())?;
                            (
                                run_source.spec.owner,
                                run_source.spec.session_id,
                                Some(item.recorded.run),
                            )
                        }
                        SourceItem::Imported { message, .. } => (
                            message.artifact_scope.owner.clone(),
                            message.artifact_scope.session.clone(),
                            None,
                        ),
                    };
                    let artifact_id = id(&attachment.storage_ref, &run_session)?;
                    let Some(record) = snapshot
                        .artifact(run_owner, run_session, run, artifact_id)
                        .await
                        .map_err(|error| error.to_string())?
                    else {
                        check_cancelled(scope)?;
                        return Ok(AttachmentReadOutcome::Absent);
                    };
                    read_snapshot_attachment(
                        snapshot,
                        record,
                        expected.as_deref(),
                        mode,
                        &cancel,
                        &stop_token,
                    )
                    .await?
                }
                data::DataSource::Live { .. } => {
                    let maka_agent_state::session_history::source_tree::SourceItem::Canonical(item) =
                        &selected.item
                    else {
                        return Err("agent_image_source_invalid".into());
                    };
                    let run_source = selected
                        .data
                        .run_source(item.recorded.run)
                        .await
                        .map_err(|error| error.to_string())?;
                    let artifact_id = id(&attachment.storage_ref, &run_source.spec.session_id)?;
                    scoped_state(owner, scope)?
                        .artifacts()
                        .with_published_content(
                            ArtifactScope {
                                owner: run_source.spec.owner,
                                session: run_source.spec.session_id,
                                run: item.recorded.run,
                                through: item.recorded.revision,
                            },
                            artifact_id,
                            move |record, reader| {
                                read_bounded_stream(
                                    record,
                                    reader,
                                    false,
                                    expected.as_deref(),
                                    mode,
                                    &cancel,
                                    &stop_token,
                                )
                            },
                        )
                        .await
                        .map_err(|error| error.to_string())?
                        .transpose()?
                        .unwrap_or(AttachmentReadOutcome::Absent)
                }
            }
        }
    };
    check_cancelled(scope)?;
    Ok(outcome)
}

async fn read_snapshot_attachment(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    record: maka_agent_facts::artifact::PublishedArtifact,
    expected_version: Option<&str>,
    mode: AttachmentReadMode,
    cancel: &tokio_util::sync::CancellationToken,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<AttachmentReadOutcome, String> {
    let total = record.payload.bytes;
    let version = record.payload.digest.clone();
    if expected_version.is_some_and(|expected| expected != version) {
        return Ok(AttachmentReadOutcome::VersionMismatch {
            current_version: version,
            total_bytes: total,
        });
    }
    let mut bytes = Vec::new();
    let is_supported_image = match mode {
        AttachmentReadMode::Raw { max_bytes } => {
            if total > max_bytes {
                return Ok(AttachmentReadOutcome::TooLarge { total_bytes: total });
            }
            false
        }
        AttachmentReadMode::FilePreview {
            image_only,
            max_text_bytes,
            max_image_bytes,
        } => {
            if image_only && total == 0 {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: 0 });
            }
            if cancel.is_cancelled() || stop.is_cancelled() {
                return Err("agent_files_cancelled".into());
            }
            let probe = snapshot
                .chunk(&record.payload, 0, ATTACHMENT_READ_CHUNK as u32)
                .await
                .map_err(|error| error.to_string())?;
            let sniffed = maka_agent_facts::attachment::sniff_binary_mime(&probe);
            let is_img = matches!(
                sniffed,
                Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
            );
            if image_only && !is_img {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: total });
            }
            if !is_img
                && (sniffed.is_some()
                    || record.artifact.kind == ArtifactKind::Pdf
                    || probe.contains(&0)
                    || total > max_text_bytes)
            {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: total });
            }
            if is_img && total > max_image_bytes {
                return Ok(AttachmentReadOutcome::Binary { total_bytes: total });
            }
            let expected_len = usize::try_from(total).map_err(|_| "agent_files_unavailable")?;
            bytes
                .try_reserve_exact(expected_len)
                .map_err(|_| "agent_files_unavailable")?;
            bytes.extend_from_slice(&probe);
            is_img
        }
    };
    let expected_len = usize::try_from(total).map_err(|_| "agent_files_unavailable")?;
    if bytes.is_empty() {
        bytes
            .try_reserve_exact(expected_len)
            .map_err(|_| "agent_files_unavailable")?;
    }
    while bytes.len() < expected_len {
        if cancel.is_cancelled() || stop.is_cancelled() {
            return Err("agent_files_cancelled".into());
        }
        let next = snapshot
            .chunk(
                &record.payload,
                bytes.len() as u64,
                (expected_len - bytes.len()).min(256 * 1024) as u32,
            )
            .await
            .map_err(|error| error.to_string())?;
        if next.is_empty() || bytes.len().saturating_add(next.len()) > expected_len {
            return Ok(AttachmentReadOutcome::VersionMismatch {
                current_version: version,
                total_bytes: total,
            });
        }
        bytes.extend_from_slice(&next);
    }
    Ok(AttachmentReadOutcome::Ready {
        record,
        bytes,
        is_supported_image,
    })
}
async fn uploaded_chunk(
    owner: &Owner,
    scope: &Scope,
    session: &str,
    id: String,
    offset: u64,
    limit: u32,
) -> Result<Option<maka_agent_state::artifacts::ArtifactChunk>, String> {
    let Some(chunk) = scoped_state(owner, scope)?
        .artifacts()
        .chunk(
            SessionScope {
                owner: owner.run_owner(),
                session: session.into(),
            },
            id,
            offset,
            limit,
        )
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    if chunk.record.artifact.source != maka_agent_facts::artifact::ArtifactSource::UserUpload {
        return Err("agent_image_source_invalid".into());
    }
    Ok(Some(chunk))
}
async fn uploaded(
    owner: &Owner,
    scope: &Scope,
    session: &str,
    id: String,
    offset: u64,
) -> Result<maka_agent_state::artifacts::ArtifactChunk, String> {
    let image = uploaded_chunk(owner, scope, session, id, offset, 32 * 1024)
        .await?
        .ok_or("agent_image_unavailable")?;
    validate(&image)?;
    Ok(image)
}
async fn historical_chunk(
    owner: &Owner,
    scope: &Scope,
    selected: &source::Selected,
    reference: &StorageRef,
    offset: u64,
    limit: u32,
) -> Result<Option<maka_agent_state::artifacts::ArtifactChunk>, String> {
    if matches!(&selected.data, data::DataSource::Snapshot(_)) {
        return snapshot_artifact_chunk(selected, reference, offset, limit).await;
    }
    let maka_agent_state::session_history::source_tree::SourceItem::Canonical(item) =
        &selected.item
    else {
        return Err("agent_image_source_invalid".into());
    };
    let source = selected
        .data
        .run_source(item.recorded.run)
        .await
        .map_err(|error| error.to_string())?;
    let artifact = id(reference, &source.spec.session_id)?;
    scoped_state(owner, scope)?
        .artifacts()
        .chunk(
            ArtifactScope {
                owner: source.spec.owner,
                session: source.spec.session_id,
                run: item.recorded.run,
                through: item.recorded.revision,
            },
            artifact,
            offset,
            limit,
        )
        .await
        .map_err(|error| error.to_string())
}
async fn historical(
    owner: &Owner,
    scope: &Scope,
    selected: &source::Selected,
    reference: &StorageRef,
    offset: u64,
) -> Result<maka_agent_state::artifacts::ArtifactChunk, String> {
    let image = historical_chunk(owner, scope, selected, reference, offset, 32 * 1024)
        .await?
        .ok_or("agent_image_unavailable")?;
    validate(&image)?;
    Ok(image)
}
async fn snapshot_artifact_chunk(
    selected: &source::Selected,
    reference: &StorageRef,
    offset: u64,
    limit: u32,
) -> Result<Option<maka_agent_state::artifacts::ArtifactChunk>, String> {
    use maka_agent_state::session_history::source_tree::SourceItem;
    let data::DataSource::Snapshot(snapshot) = &selected.data else {
        return Err("agent_image_source_invalid".into());
    };
    let (owner, session, run) = match &selected.item {
        SourceItem::Canonical(item) => {
            let source = selected
                .data
                .run_source(item.recorded.run)
                .await
                .map_err(|error| error.to_string())?;
            (
                source.spec.owner,
                source.spec.session_id,
                Some(item.recorded.run),
            )
        }
        SourceItem::Imported { message, .. } => (
            message.artifact_scope.owner.clone(),
            message.artifact_scope.session.clone(),
            None,
        ),
    };
    let artifact = id(reference, &session)?;
    let Some(record) = snapshot
        .artifact(owner, session, run, artifact)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let bytes = snapshot
        .chunk(&record.payload, offset, limit)
        .await
        .map_err(|error| error.to_string())?;
    Ok(Some(maka_agent_state::artifacts::ArtifactChunk {
        total_bytes: record.payload.bytes,
        record,
        bytes,
    }))
}
async fn snapshot_artifact(
    selected: &source::Selected,
    reference: &StorageRef,
    offset: u64,
) -> Result<maka_agent_state::artifacts::ArtifactChunk, String> {
    let image = snapshot_artifact_chunk(selected, reference, offset, 32 * 1024)
        .await?
        .ok_or("agent_image_unavailable")?;
    validate(&image)?;
    Ok(image)
}
pub(crate) async fn attachment_chunk(
    owner: &Owner,
    scope: &Scope,
    session_id: &str,
    source: &ui::AttachmentImageSource,
    offset: u64,
    limit: u32,
) -> Result<Option<maka_agent_state::artifacts::ArtifactChunk>, String> {
    authorize(owner, scope, session_id).await?;
    let chunk = match source {
        ui::AttachmentImageSource::RoomAvatar { avatar_id } => {
            if !maka_agent_facts::room::is_valid_room_avatar_id(avatar_id) {
                return Err("agent_image_source_invalid".into());
            }
            let artifact_id = maka_agent_facts::artifact::upload_artifact_id(session_id, avatar_id);
            uploaded_chunk(owner, scope, session_id, artifact_id, offset, limit).await?
        }
        ui::AttachmentImageSource::Room {
            message_id,
            attachment_index,
        } => {
            let Some(message) = scoped_state(owner, scope)?
                .rooms(owner.run_owner())
                .get(session_id, message_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            let Some(attachment) = message
                .content
                .attachments
                .as_ref()
                .and_then(|attachments| attachments.get(*attachment_index as usize))
            else {
                return Ok(None);
            };
            uploaded_chunk(
                owner,
                scope,
                session_id,
                id(&attachment.storage_ref, session_id)?,
                offset,
                limit,
            )
            .await?
        }
        ui::AttachmentImageSource::Artifact { id } => scoped_state(owner, scope)?
            .artifacts()
            .reference_chunk(
                SessionScope {
                    owner: owner.run_owner(),
                    session: session_id.to_owned(),
                },
                id.clone(),
                offset,
                limit,
            )
            .await
            .map_err(|error| error.to_string())?,
        ui::AttachmentImageSource::Uploaded { id } => {
            uploaded_chunk(owner, scope, session_id, id.clone(), offset, limit).await?
        }
        ui::AttachmentImageSource::History {
            through,
            position,
            attachment_index,
        } => {
            position.validate().map_err(str::to_owned)?;
            let history = scoped_state(owner, scope)?
                .session_history(owner.run_owner(), session_id.to_owned());
            let cut = cut(&history, Some(*through)).await?;
            let tree = maka_agent_state::session_history::source_tree::SourceTree::live_with_stop(
                &history,
                &cut,
                Some(&scope.cancellation),
            )
            .await
            .map_err(|error| error.to_string())?;
            let selected = source::selected(
                &tree,
                position,
                &mut source::Cache::default(),
                &scope.cancellation,
            )
            .await?;
            let Some(attachment) = selected
                .row
                .chunk
                .attachments
                .get(*attachment_index as usize)
            else {
                return Ok(None);
            };
            historical_chunk(
                owner,
                scope,
                &selected,
                &attachment.storage_ref,
                offset,
                limit,
            )
            .await?
        }
    };
    check_cancelled(scope)?;
    Ok(chunk)
}
fn bounded_data(metadata: &impl serde::Serialize, bytes: &[u8]) -> Result<String, String> {
    let room = (60_usize * 1024)
        .checked_sub(encoded_bytes(metadata)?)
        .ok_or("agent_history_metadata_exceeds_page")?;
    let take = bytes.len().min(room / 4 * 3);
    if !bytes.is_empty() && take == 0 {
        return Err("agent_history_metadata_exceeds_page".into());
    }
    Ok(STANDARD.encode(&bytes[..take]))
}
pub(crate) async fn attachment_image(
    owner: &Owner,
    scope: &Scope,
    input: ui::AttachmentImageRead,
) -> Result<ui::AttachmentImagePage, String> {
    if let ui::AttachmentImageSource::RoomAvatar { avatar_id } = &input.source {
        if !maka_agent_facts::room::is_valid_room_avatar_id(avatar_id) {
            return Err("agent_image_source_invalid".into());
        }
        if input.session_id.starts_with("maka://root/") {
            let (mime_type, bytes) = owner
                .fetch_joined_room_avatar(&input.session_id, avatar_id, scope)
                .await?;
            check_cancelled(scope)?;
            let total_bytes = bytes.len() as u64;
            let start = usize::try_from(input.offset)
                .unwrap_or(bytes.len())
                .min(bytes.len());
            let end = start.saturating_add(32 * 1024).min(bytes.len());
            let slice = &bytes[start..end];
            let digest = format!(
                "sha256:{}",
                avatar_id
                    .strip_prefix(maka_agent_facts::room::ROOM_AVATAR_ID_PREFIX)
                    .ok_or("agent_image_source_invalid")?
            );
            let mut page = ui::AttachmentImagePage::Ready {
                source: input.source,
                offset: input.offset,
                total_bytes,
                mime_type,
                digest,
                data: String::new(),
            };
            let payload = bounded_data(&page, slice)?;
            let ui::AttachmentImagePage::Ready { data, .. } = &mut page;
            *data = payload;
            return Ok(page);
        }
    }
    authorize(owner, scope, &input.session_id).await?;
    let image = match &input.source {
        ui::AttachmentImageSource::RoomAvatar { avatar_id } => {
            let artifact_id =
                maka_agent_facts::artifact::upload_artifact_id(&input.session_id, avatar_id);
            uploaded(owner, scope, &input.session_id, artifact_id, input.offset).await?
        }
        ui::AttachmentImageSource::Room {
            message_id,
            attachment_index,
        } => {
            let message = scoped_state(owner, scope)?
                .rooms(owner.run_owner())
                .get(&input.session_id, message_id)
                .await
                .map_err(|error| error.to_string())?
                .ok_or("agent_image_source_invalid")?;
            let attachment = message
                .content
                .attachments
                .as_ref()
                .and_then(|attachments| attachments.get(*attachment_index as usize))
                .ok_or("agent_image_source_invalid")?;
            uploaded(
                owner,
                scope,
                &input.session_id,
                id(&attachment.storage_ref, &input.session_id)?,
                input.offset,
            )
            .await?
        }
        ui::AttachmentImageSource::Artifact { id } => {
            let image = scoped_state(owner, scope)?
                .artifacts()
                .reference_chunk(
                    SessionScope {
                        owner: owner.run_owner(),
                        session: input.session_id.clone(),
                    },
                    id.clone(),
                    input.offset,
                    32 * 1024,
                )
                .await
                .map_err(|error| error.to_string())?
                .ok_or("agent_image_unavailable")?;
            validate(&image)?;
            image
        }
        ui::AttachmentImageSource::Uploaded { id } => {
            uploaded(owner, scope, &input.session_id, id.clone(), input.offset).await?
        }
        ui::AttachmentImageSource::History {
            through,
            position,
            attachment_index,
        } => {
            let history = scoped_state(owner, scope)?
                .session_history(owner.run_owner(), input.session_id.clone());
            let cut = cut(&history, Some(*through)).await?;
            let tree = maka_agent_state::session_history::source_tree::SourceTree::live_with_stop(
                &history,
                &cut,
                Some(&scope.cancellation),
            )
            .await
            .map_err(|error| error.to_string())?;
            let selected = source::selected(
                &tree,
                position,
                &mut source::Cache::default(),
                &scope.cancellation,
            )
            .await?;
            let attachment = selected
                .row
                .chunk
                .attachments
                .get(*attachment_index as usize)
                .ok_or("agent_image_source_invalid")?;
            historical(
                owner,
                scope,
                &selected,
                &attachment.storage_ref,
                input.offset,
            )
            .await?
        }
    };
    check_cancelled(scope)?;
    let mut page = ui::AttachmentImagePage::Ready {
        source: input.source,
        offset: input.offset,
        total_bytes: image.total_bytes,
        mime_type: image
            .record
            .artifact
            .mime_type
            .ok_or("agent_image_source_invalid")?,
        digest: image.record.payload.digest,
        data: String::new(),
    };
    let payload = bounded_data(&page, &image.bytes)?;
    let ui::AttachmentImagePage::Ready { data, .. } = &mut page;
    *data = payload;
    Ok(page)
}
pub(super) async fn describe_source(
    data: &data::DataSource,
    item: &HistoryItem,
    row: &mut projection::Row,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if let Some(metadata) = stream::media_metadata_from(data, item, stop).await? {
        describe(row, metadata);
    }
    Ok(())
}
pub(super) async fn describe_imported(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    ordinal: u64,
    row: &mut projection::Row,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(), String> {
    if let Some(metadata) = stream::imported_media(snapshot, ordinal, row, stop).await? {
        describe(row, metadata);
    }
    Ok(())
}
fn describe(row: &mut projection::Row, (image, images, is_error): (bool, u32, bool)) {
    if let Some(result) = row
        .chunk
        .tool
        .as_mut()
        .and_then(|tool| tool.result.as_mut())
    {
        result.is_error |= is_error;
        result.image = image;
        result.images = images;
    }
}
pub(crate) async fn tool_image(
    owner: &Owner,
    scope: &Scope,
    input: ui::ToolImageRead,
) -> Result<ui::ToolImagePage, String> {
    let history = open(owner, scope, &input.session_id).await?;
    let cut = cut(&history, Some(input.through)).await?;
    let tree = maka_agent_state::session_history::source_tree::SourceTree::live_with_stop(
        &history,
        &cut,
        Some(&scope.cancellation),
    )
    .await
    .map_err(|error| error.to_string())?;
    let selected = source::selected(
        &tree,
        &input.position,
        &mut source::Cache::default(),
        &scope.cancellation,
    )
    .await?;
    let reference = stream::selected_image(&selected, input.image, &scope.cancellation).await?;
    let image = historical(owner, scope, &selected, &reference, input.offset).await?;
    check_cancelled(scope)?;
    let mut page = ui::ToolImagePage::Ready {
        through: cut.through_sequence,
        position: input.position,
        offset: input.offset,
        total_bytes: image.total_bytes,
        mime_type: image
            .record
            .artifact
            .mime_type
            .ok_or("agent_image_source_invalid")?,
        digest: image.record.payload.digest,
        data: String::new(),
    };
    let payload = bounded_data(&page, &image.bytes)?;
    let ui::ToolImagePage::Ready { data, .. } = &mut page;
    *data = payload;
    Ok(page)
}

fn snapshot_reply(
    position: wire::HistoryRowAddress,
    offset: u64,
    image: maka_agent_state::artifacts::ArtifactChunk,
) -> Result<ui::HistoryImagePage, String> {
    let mut page = ui::HistoryImagePage::Ready {
        position,
        offset,
        total_bytes: image.total_bytes,
        mime_type: image
            .record
            .artifact
            .mime_type
            .ok_or("agent_image_source_invalid")?,
        digest: image.record.payload.digest,
        data: String::new(),
    };
    let payload = bounded_data(&page, &image.bytes)?;
    let ui::HistoryImagePage::Ready { data, .. } = &mut page;
    *data = payload;
    Ok(page)
}
pub(crate) async fn snapshot_tool_image(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    position: wire::HistoryRowAddress,
    image: Option<u32>,
    offset: u64,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<ui::HistoryImagePage, String> {
    let tree = maka_agent_state::session_history::source_tree::SourceTree::snapshot(snapshot)
        .await
        .map_err(|error| error.to_string())?;
    let selected = source::selected(&tree, &position, &mut source::Cache::default(), stop).await?;
    let reference = stream::selected_image(&selected, image, stop).await?;
    let chunk = snapshot_artifact(&selected, &reference, offset).await?;
    if stop.is_cancelled() {
        return Err("agent_observation_cancelled".into());
    }
    snapshot_reply(position, offset, chunk)
}
pub(crate) async fn snapshot_attachment_image(
    snapshot: &maka_agent_state::session_history::snapshot::Snapshot,
    position: wire::HistoryRowAddress,
    attachment_index: u32,
    offset: u64,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<ui::HistoryImagePage, String> {
    let tree = maka_agent_state::session_history::source_tree::SourceTree::snapshot(snapshot)
        .await
        .map_err(|error| error.to_string())?;
    let selected = source::selected(&tree, &position, &mut source::Cache::default(), stop).await?;
    let attachment = selected
        .row
        .chunk
        .attachments
        .get(attachment_index as usize)
        .ok_or("agent_image_source_invalid")?;
    let chunk = snapshot_artifact(&selected, &attachment.storage_ref, offset).await?;
    if stop.is_cancelled() {
        return Err("agent_observation_cancelled".into());
    }
    snapshot_reply(position, offset, chunk)
}
