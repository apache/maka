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
use maka_agent_facts::{
    artifact::ArtifactKind,
    read::{ReadPage, ReadRequest, Utf8Page},
};
use maka_agent_state::artifacts::{ArtifactStore, SessionScope};
use std::io::Read;

pub async fn read(
    store: &ArtifactStore,
    scope: SessionScope,
    id: String,
    request: ReadRequest,
    allow_direct_ref: bool,
    cancellation: &CancellationToken,
) -> Result<Output, ToolError> {
    if allow_direct_ref
        && let Some(chunk) = store
            .reference_chunk(scope.clone(), id.clone(), 0, 64 * 1024)
            .await
            .map_err(failed)?
    {
        let record = &chunk.record.artifact;
        let kind = record.kind;
        if kind == ArtifactKind::Pdf {
            return Err(failed("PDF attachments cannot be decoded by Read"));
        }
        if matches!(
            kind,
            ArtifactKind::Image | ArtifactKind::Audio | ArtifactKind::Video
        ) {
            let mime_type = record
                .mime_type
                .as_deref()
                .ok_or_else(|| failed("Attachment has no media type"))?;
            let normalized = maka_agent_facts::attachment::normalize_media_mime(mime_type);
            if kind == ArtifactKind::Image
                && !matches!(
                    normalized.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                )
            {
                return Err(failed("Read supports PNG, JPEG, GIF and WebP images"));
            }
            if matches!(kind, ArtifactKind::Audio | ArtifactKind::Video)
                && request.has_explicit_line_range()
            {
                return Err(failed(
                    "Read does not support line offset or limit on audio or video files",
                ));
            }
            return Ok(Output::MediaRef {
                mime_type: normalized,
                reference: maka_agent_facts::attachment::StorageRef::SessionFile {
                    session_id: scope.session,
                    relative_path: record.id.clone(),
                },
                detail: None,
            });
        }
    }
    let stop = cancellation.clone();
    let result = store
        .with_reference_content(scope, id, move |record, reader| {
            cancelled(&stop)?;
            if record.kind == ArtifactKind::Pdf {
                return Err(failed("PDF attachments cannot be decoded by Read"));
            }
            if record.kind == ArtifactKind::Image {
                let mime_type = record
                    .mime_type
                    .as_deref()
                    .ok_or_else(|| failed("Attachment has no media type"))?;
                if !matches!(
                    mime_type,
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                ) {
                    return Err(failed("Read supports PNG, JPEG, GIF and WebP images"));
                }
                let mut bytes = Vec::new();
                let mut buffer = [0; 32 * 1024];
                loop {
                    cancelled(&stop)?;
                    let count = reader.read(&mut buffer).map_err(failed)?;
                    if count == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                }
                if bytes.len() as u64 != record.size_bytes {
                    return Err(failed("Attachment content changed"));
                }
                Ok(Output::Image {
                    bytes,
                    mime_type: mime_type.to_owned(),
                })
            } else if record.kind == ArtifactKind::Audio {
                if request.has_explicit_line_range() {
                    return Err(failed(
                        "Read does not support line offset or limit on audio or video files",
                    ));
                }
                let mime_type = record
                    .mime_type
                    .as_deref()
                    .ok_or_else(|| failed("Attachment has no media type"))?;
                let normalized = maka_agent_facts::attachment::normalize_media_mime(mime_type);
                if !maka_agent_facts::tool_output::audio::valid_mime(&normalized) {
                    return Err(failed(format!("Unsupported audio MIME: {mime_type}")));
                }
                if record.size_bytes
                    > maka_workspace_api::files::MAX_CROSS_SESSION_AUDIO_READ_BYTES as u64
                {
                    return Err(failed(
                        "Cross-session audio exceeds the 20 MiB Read limit; forward it via SessionSend(attachments) instead",
                    ));
                }
                let mut bytes = Vec::with_capacity(record.size_bytes as usize);
                let mut buffer = [0; 32 * 1024];
                loop {
                    cancelled(&stop)?;
                    let count = reader.read(&mut buffer).map_err(failed)?;
                    if count == 0 {
                        break;
                    }
                    if bytes.len().saturating_add(count)
                        > maka_workspace_api::files::MAX_CROSS_SESSION_AUDIO_READ_BYTES
                    {
                        return Err(failed("Cross-session audio exceeds the 20 MiB Read limit"));
                    }
                    bytes.extend_from_slice(&buffer[..count]);
                }
                if bytes.len() as u64 != record.size_bytes {
                    return Err(failed("Attachment content changed"));
                }
                Ok(Output::Audio {
                    bytes,
                    mime_type: normalized,
                })
            } else if record.kind == ArtifactKind::Video {
                Err(failed(
                    "Cross-session video attachments cannot be read via Read; use VideoView with this maka:// URI or forward via SessionSend(attachments)",
                ))
            } else {
                let page = text_page(reader, &request, &stop)?;
                serde_json::to_value(page).map(Output::Json).map_err(failed)
            }
        })
        .await
        .map_err(failed)?
        .ok_or_else(|| failed("Attachment was not found in this Session"))??;
    cancelled(cancellation)?;
    Ok(result)
}

pub(super) fn text_page(
    reader: &mut dyn Read,
    request: &ReadRequest,
    stop: &CancellationToken,
) -> Result<ReadPage, ToolError> {
    let mut page = Utf8Page::new(request, read_page_budget());
    let mut buffer = [0; 32 * 1024];
    loop {
        cancelled(stop)?;
        let count = reader.read(&mut buffer).map_err(failed)?;
        if count == 0 {
            return page.finish().map_err(failed);
        }
        page.push(&buffer[..count]).map_err(failed)?;
    }
}
