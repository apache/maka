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

//! A streamed tool image produces owned bytes, never a path or bearer.
use crate::contract::ImageFrame;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_agent_facts::tool_output::{ImageDetail, ToolSuccess};
use maka_agent_facts::tools::ToolError;
use maka_capabilities::call::Attachments;
use maka_host_runtime::application::{Context, ServiceTarget};
use maka_workspace_api::files::{AudioFrame, MAX_CROSS_SESSION_AUDIO_READ_BYTES, ReadFrame};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use maka_agent_api::IMAGE_CHUNK_BYTES as CHUNK_BYTES;

pub(super) async fn read(
    request: &Context,
    target: &ServiceTarget,
    method: String,
    input: Value,
    cancellation: &CancellationToken,
) -> Result<ToolSuccess, ToolError> {
    let mut subscription = request
        .subscribe_target(target, method, input, Attachments::default())
        .map_err(failed)?
        .await
        .map_err(failed)?;
    let mut media = StreamedMedia::default();
    loop {
        let value = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(failed("Tool subscription cancelled")),
            value = subscription.recv() => value,
        };
        let Some(value) = value else {
            break;
        };
        media.push(value)?;
    }
    let completion = subscription.completion().await;
    completion.cleanup.map_err(ToolError::CleanupUnconfirmed)?;
    let value = completion.result.map_err(failed)?;
    match serde_json::from_value::<ReadFrame>(value).map_err(failed)? {
        ReadFrame::MediaRef(maka_workspace_api::files::MediaRefFrame::MediaRef {
            mime_type,
            reference,
            detail,
        }) if media.is_empty() => {
            let normalized = maka_agent_facts::attachment::normalize_media_mime(&mime_type);
            if normalized.starts_with("image/") {
                Ok(ToolSuccess::from(
                    maka_agent_facts::tool_output::ToolOutput::Image(
                        maka_agent_facts::tool_output::ImageOutput {
                            detail,
                            mime_type: normalized,
                            reference,
                        },
                    ),
                ))
            } else if normalized.starts_with("audio/") {
                Ok(ToolSuccess::from(
                    maka_agent_facts::tool_output::ToolOutput::Audio(
                        maka_agent_facts::tool_output::AudioOutput {
                            mime_type: normalized,
                            reference,
                        },
                    ),
                ))
            } else if normalized.starts_with("video/") {
                Ok(ToolSuccess::from(
                    maka_agent_facts::tool_output::ToolOutput::Video(
                        maka_agent_facts::tool_output::VideoOutput {
                            mime_type: normalized,
                            reference,
                        },
                    ),
                ))
            } else {
                Err(failed(format!("Unsupported Read media MIME: {mime_type}")))
            }
        }
        ReadFrame::Image(ImageFrame::Complete { detail }) => media.finish_image(detail),
        ReadFrame::Audio(AudioFrame::AudioComplete {}) => media.finish_audio(),
        ReadFrame::File(result) if media.is_empty() => {
            let is_error = result.is_error();
            serde_json::to_value(result)
                .map(|value| ToolSuccess::from(value).reporting_error(is_error))
                .map_err(failed)
        }
        _ => Err(failed("Tool subscription returned a mismatched result")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Image,
    Audio,
}

#[derive(Default)]
struct StreamedMedia {
    descriptor: Option<(MediaKind, String, usize)>,
    bytes: Vec<u8>,
}
impl StreamedMedia {
    fn is_empty(&self) -> bool {
        self.descriptor.is_none()
    }
    fn push(&mut self, value: Value) -> Result<(), ToolError> {
        if let Ok(AudioFrame::AudioChunk {
            mime_type,
            total_bytes,
            offset,
            data,
        }) = serde_json::from_value::<AudioFrame>(value.clone())
        {
            if total_bytes == 0
                || total_bytes > MAX_CROSS_SESSION_AUDIO_READ_BYTES
                || offset != self.bytes.len()
                || offset >= total_bytes
                || data.is_empty()
                || data.len() > 43692
            {
                return Err(failed("Audio chunk exceeds bounds or is out of order"));
            }
            let chunk = STANDARD
                .decode(data)
                .map_err(|_| failed("Invalid audio Base64"))?;
            if chunk.len() != CHUNK_BYTES.min(total_bytes - offset) {
                return Err(failed("Audio chunk exceeds its declared bounds"));
            }
            let normalized = maka_agent_facts::attachment::normalize_media_mime(&mime_type);
            match &self.descriptor {
                Some((kind, mime, total))
                    if *kind != MediaKind::Audio
                        || mime != &normalized
                        || *total != total_bytes =>
                {
                    return Err(failed("Audio descriptor changed during transfer"));
                }
                Some(_) => {}
                None => {
                    if !maka_agent_facts::tool_output::audio::valid_mime(&normalized) {
                        return Err(failed("Unsupported audio MIME"));
                    }
                    self.descriptor = Some((MediaKind::Audio, normalized, total_bytes));
                }
            }
            self.bytes.try_reserve(chunk.len()).map_err(failed)?;
            self.bytes.extend_from_slice(&chunk);
            return Ok(());
        }

        let ImageFrame::Chunk {
            mime_type,
            total_bytes,
            offset,
            data,
        } = serde_json::from_value(value).map_err(|_| failed("Invalid media chunk"))?
        else {
            return Err(failed("Media completion cannot be emitted as a chunk"));
        };
        if total_bytes == 0
            || offset != self.bytes.len()
            || offset >= total_bytes
            || data.is_empty()
            || data.len() > 43692
        {
            return Err(failed("Image chunk exceeds bounds or is out of order"));
        }
        let chunk = STANDARD
            .decode(data)
            .map_err(|_| failed("Invalid image Base64"))?;
        if chunk.len() != CHUNK_BYTES.min(total_bytes - offset) {
            return Err(failed("Image chunk exceeds its declared bounds"));
        }
        match &self.descriptor {
            Some((kind, mime, total))
                if *kind != MediaKind::Image || mime != &mime_type || *total != total_bytes =>
            {
                return Err(failed("Image descriptor changed during transfer"));
            }
            Some(_) => {}
            None => {
                if !matches!(
                    mime_type.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                ) {
                    return Err(failed("Unsupported image MIME"));
                }
                self.descriptor = Some((MediaKind::Image, mime_type, total_bytes));
            }
        }
        self.bytes.try_reserve(chunk.len()).map_err(failed)?;
        self.bytes.extend_from_slice(&chunk);
        Ok(())
    }
    fn finish_image(self, detail: Option<ImageDetail>) -> Result<ToolSuccess, ToolError> {
        let Some((MediaKind::Image, mime, total)) = self.descriptor else {
            return Err(failed("Image producer returned no image"));
        };
        if self.bytes.len() != total {
            return Err(failed("Image transfer ended before all bytes arrived"));
        }
        if maka_fs_tools::image::validate(&self.bytes)? != mime {
            return Err(failed("Image MIME does not match its content"));
        }
        ToolSuccess::image(self.bytes, mime, detail).map_err(failed)
    }
    fn finish_audio(self) -> Result<ToolSuccess, ToolError> {
        let Some((MediaKind::Audio, mime, total)) = self.descriptor else {
            return Err(failed("Audio producer returned no audio"));
        };
        if self.bytes.len() != total {
            return Err(failed("Audio transfer ended before all bytes arrived"));
        }
        ToolSuccess::audio(self.bytes, mime).map_err(failed)
    }
}
fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(error.to_string())
}
