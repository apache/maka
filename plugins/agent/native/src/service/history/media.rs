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
    authorize(owner, scope, &input.session_id).await?;
    Ok(descriptor.is_some_and(|record| supported_image(&record.artifact)))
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
            let tree =
                maka_agent_state::session_history::source_tree::SourceTree::live(&history, &cut)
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
    authorize(owner, scope, session_id).await?;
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
    authorize(owner, scope, &input.session_id).await?;
    let image = match &input.source {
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
            let tree =
                maka_agent_state::session_history::source_tree::SourceTree::live(&history, &cut)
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
    authorize(owner, scope, &input.session_id).await?;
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
    let tree = maka_agent_state::session_history::source_tree::SourceTree::live(&history, &cut)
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
    authorize(owner, scope, &input.session_id).await?;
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
