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

use crate::durable::ExecutionIdentity;

use super::{DurableToolProjection, ImageOutput, ToolOutput, durable::freeze};
use crate::{
    artifact::{Artifact, ArtifactKind, ArtifactSource, content_digest},
    attachment::StorageRef,
    event::ProjectionArtifactWrite,
};
use maka_plugin_core::operation::RecoveryRef;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// Effect output awaiting T2 normalization. This is intentionally not serializable:
/// pending image bytes must become an immutable Session ref before delivery.
#[derive(Debug)]
pub struct ToolSuccess {
    value: ToolSuccessValue,
    pub(crate) is_error: bool,
    loaded_tools: BTreeSet<String>,
    display_budget_chars: Option<usize>,
    operation_binding_confirmed: bool,
}

#[derive(Debug)]
enum ToolSuccessValue {
    Output(ToolOutput),
    Projected {
        output: ToolOutput,
        projection: DurableToolProjection,
    },
    Image {
        bytes: Vec<u8>,
        mime_type: String,
        detail: Option<super::ImageDetail>,
    },
    Content {
        output: ToolOutput,
        parts: Vec<ToolContent>,
    },
}

/// Ordered explicit output, normalized to immutable evidence at settlement.
#[derive(Clone, Debug)]
pub enum ToolContent {
    Text(String),
    Image(ImageOutput),
    Media {
        content: crate::capability::ContentBlock,
        detail: Option<super::ImageDetail>,
    },
}

pub struct NormalizedToolSuccess {
    pub is_error: bool,
    pub loaded_tools: BTreeSet<String>,
    pub output: ToolOutput,
    pub projection: DurableToolProjection,
    pub artifacts: Vec<ProjectionArtifactWrite>,
    pub display_budget_chars: Option<usize>,
}

impl From<ToolSuccessValue> for ToolSuccess {
    fn from(value: ToolSuccessValue) -> Self {
        Self {
            value,
            is_error: false,
            loaded_tools: BTreeSet::new(),
            display_budget_chars: None,
            operation_binding_confirmed: false,
        }
    }
}
impl From<ToolOutput> for ToolSuccess {
    fn from(output: ToolOutput) -> Self {
        ToolSuccessValue::Output(output).into()
    }
}
impl From<Value> for ToolSuccess {
    fn from(value: Value) -> Self {
        ToolOutput::Json(value).into()
    }
}

impl ToolSuccess {
    pub fn content(output: ToolOutput, parts: Vec<ToolContent>) -> Self {
        ToolSuccessValue::Content { output, parts }.into()
    }
    /// Freeze an executor-owned model view alongside the unmodified raw result.
    /// Invalid projections become projection failures, not failed tool effects.
    pub fn projected(output: ToolOutput, projection: DurableToolProjection) -> Self {
        ToolSuccessValue::Projected { output, projection }.into()
    }

    pub fn with_loaded_tools(mut self, names: BTreeSet<String>) -> Self {
        self.loaded_tools = names;
        self
    }

    pub fn reporting_error(self, is_error: bool) -> Self {
        Self { is_error, ..self }
    }

    pub fn with_display_budget_chars(mut self, display_budget_chars: usize) -> Self {
        self.display_budget_chars = Some(display_budget_chars);
        self
    }

    /// Carry the worker's confirmed binding only for the exact operation in this result.
    pub fn with_confirmed_operation_binding(mut self, reference: &RecoveryRef) -> Self {
        let output = match &self.value {
            ToolSuccessValue::Output(output)
            | ToolSuccessValue::Projected { output, .. }
            | ToolSuccessValue::Content { output, .. } => output,
            ToolSuccessValue::Image { .. } => return self,
        };
        self.operation_binding_confirmed =
            matches!(output, ToolOutput::Operation(reply) if &reply.reference == reference);
        self
    }

    pub fn operation_binding_confirmed(&self) -> bool {
        self.operation_binding_confirmed
    }

    pub fn into_json(self) -> Result<Value, String> {
        let output = match self.value {
            ToolSuccessValue::Output(output)
            | ToolSuccessValue::Projected { output, .. }
            | ToolSuccessValue::Content { output, .. } => output,
            ToolSuccessValue::Image { .. } => {
                return Err("image tool output requires a durable conversation Run".into());
            }
        };
        match output {
            ToolOutput::Json(value) => Ok(value),
            ToolOutput::Mcp(result) => {
                serde_json::to_value(result).map_err(|error| error.to_string())
            }
            ToolOutput::Operation(reply) => {
                serde_json::to_value(reply).map_err(|error| error.to_string())
            }
            ToolOutput::Image(image) => {
                serde_json::to_value(image).map_err(|error| error.to_string())
            }
            ToolOutput::Text(text) => Ok(Value::String(text)),
            ToolOutput::Model(model) => {
                serde_json::to_value(model).map_err(|error| error.to_string())
            }
            ToolOutput::Cell(cell) => serde_json::to_value(cell).map_err(|error| error.to_string()),
        }
    }

    /// The executor owns authorization and image-header/dimension validation.
    /// Core normalizes the MIME before accepting pending media.
    pub fn image(
        bytes: Vec<u8>,
        mime_type: String,
        detail: Option<super::ImageDetail>,
    ) -> Result<Self, &'static str> {
        let mime_type = normalize_mime(&mime_type).ok_or("unsafe tool image MIME")?;
        Ok(ToolSuccessValue::Image {
            bytes,
            mime_type,
            detail,
        }
        .into())
    }

    pub fn into_durable(
        self,
        id: &str,
        time: SystemTime,
        execution: &ExecutionIdentity,
    ) -> Result<NormalizedToolSuccess, &'static str> {
        let (output, pending_image) = match self.value {
            ToolSuccessValue::Content { output, parts } => {
                let mut projection = Vec::new();
                let mut artifacts = Vec::new();
                let mut valid = true;
                for (index, part) in parts.into_iter().enumerate() {
                    match part {
                        ToolContent::Text(text) => {
                            projection.push(super::ProjectionPart::Text { text })
                        }
                        ToolContent::Image(image) => {
                            projection.push(super::ProjectionPart::Artifact { image })
                        }
                        ToolContent::Media { content, detail } => {
                            let result = crate::capability::CallResult {
                                content: vec![content],
                                structured_content: None,
                            };
                            let Some((media, writes)) = super::mcp::project(
                                &result,
                                &format!("{id}:{index}"),
                                time,
                                execution,
                            ) else {
                                valid = false;
                                break;
                            };
                            if let DurableToolProjection::Content { mut parts } = media {
                                for part in &mut parts {
                                    if let super::ProjectionPart::Artifact { image } = part {
                                        image.detail = detail;
                                    }
                                }
                                projection.extend(parts);
                            }
                            artifacts.extend(writes);
                        }
                    }
                }
                let mut projection = if projection
                    .iter()
                    .all(|part| matches!(part, super::ProjectionPart::Text { .. }))
                {
                    DurableToolProjection::Text {
                        text: projection
                            .into_iter()
                            .filter_map(|part| match part {
                                super::ProjectionPart::Text { text } => Some(text),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    }
                } else {
                    DurableToolProjection::Content { parts: projection }
                };
                if !valid || projection.validate(&execution.session_id).is_err() {
                    projection = DurableToolProjection::Failure;
                    artifacts.clear();
                }
                return Ok(NormalizedToolSuccess {
                    is_error: self.is_error,
                    loaded_tools: self.loaded_tools,
                    output,
                    projection,
                    artifacts,
                    display_budget_chars: self.display_budget_chars,
                });
            }
            ToolSuccessValue::Output(output) => (output, None),
            ToolSuccessValue::Projected { output, projection } => {
                let projection = if projection.validate(&execution.session_id).is_ok() {
                    projection
                } else {
                    DurableToolProjection::Failure
                };
                return Ok(NormalizedToolSuccess {
                    is_error: self.is_error,
                    loaded_tools: self.loaded_tools,
                    output,
                    projection,
                    artifacts: Vec::new(),
                    display_budget_chars: self.display_budget_chars,
                });
            }
            ToolSuccessValue::Image {
                bytes,
                mime_type,
                detail,
            } => {
                let (mut image, artifact) =
                    image_artifact(bytes, &mime_type, id, 0, time, execution)?;
                image.detail = detail;
                (ToolOutput::Image(image), Some(artifact))
            }
        };
        let (projection, mut artifacts) = freeze(&output, id, time, execution);
        if let Some(image) = pending_image {
            artifacts.push(image);
        }
        Ok(NormalizedToolSuccess {
            is_error: self.is_error,
            loaded_tools: self.loaded_tools,
            output,
            projection,
            artifacts,
            display_budget_chars: self.display_budget_chars,
        })
    }
}

pub(super) fn normalize_mime(mime: &str) -> Option<String> {
    let mime = mime.trim().to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
    )
    .then_some(mime)
}

/// The T2 identity and part position make exact retries stable without a new
/// media authority. Bytes and descriptor are submitted in the same EventWrite.
fn bytes_match_avif_brand(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 16 || box_size > bytes.len() {
        return false;
    }
    if matches!(&bytes[8..12], b"avif" | b"avis") {
        return true;
    }
    bytes[16..box_size]
        .as_chunks::<4>()
        .0
        .iter()
        .any(|brand| matches!(brand, b"avif" | b"avis"))
}

fn bytes_match_image_mime(bytes: &[u8], mime: &str) -> bool {
    let header_matches = if mime == "image/avif" {
        bytes_match_avif_brand(bytes)
    } else {
        crate::attachment::sniff_mime(bytes) == Some(mime)
    };
    header_matches && imagesize::blob_size(bytes).is_ok_and(|dim| dim.width > 0 && dim.height > 0)
}

pub(super) fn image_artifact(
    bytes: Vec<u8>,
    mime: &str,
    event_id: &str,
    part: usize,
    time: SystemTime,
    execution: &ExecutionIdentity,
) -> Result<(ImageOutput, ProjectionArtifactWrite), &'static str> {
    let mime_type = normalize_mime(mime).ok_or("unsafe tool image MIME")?;
    if !bytes_match_image_mime(&bytes, &mime_type) {
        return Err("tool image bytes do not match declared MIME");
    }
    let (reference, artifact) = media_artifact(bytes, &mime_type, event_id, part, time, execution)?;
    Ok((
        ImageOutput {
            detail: None,
            mime_type,
            reference,
        },
        artifact,
    ))
}

pub(super) fn media_artifact(
    bytes: Vec<u8>,
    mime: &str,
    event_id: &str,
    part: usize,
    time: SystemTime,
    execution: &ExecutionIdentity,
) -> Result<(StorageRef, ProjectionArtifactWrite), &'static str> {
    let id = format!(
        "tool-projection-{}",
        &content_digest(format!("{event_id}\0{part}").as_bytes())[7..39]
    );
    let reference = StorageRef::SessionFile {
        session_id: execution.session_id.clone(),
        relative_path: id.clone(),
    };
    let image = mime.starts_with("image/");
    let artifact = Artifact {
        id,
        session_id: execution.session_id.clone(),
        turn_id: execution.turn_id.clone(),
        created_at: u64::try_from(
            time.duration_since(UNIX_EPOCH)
                .map_err(|_| "invalid media capture time")?
                .as_millis(),
        )
        .map_err(|_| "invalid media capture time")?,
        name: format!(
            "tool-result-{}-{part}",
            if image { "image" } else { "audio" }
        ),
        kind: if image {
            ArtifactKind::Image
        } else {
            ArtifactKind::File
        },
        size_bytes: bytes.len() as u64,
        mime_type: Some(mime.into()),
        source: ArtifactSource::ToolResultProjection,
        summary: None,
    };
    artifact.validate()?;
    Ok((reference, ProjectionArtifactWrite::new(artifact, bytes)))
}
