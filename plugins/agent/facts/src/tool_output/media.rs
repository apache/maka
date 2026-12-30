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
    attach_image_refs: bool,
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
    Audio {
        bytes: Vec<u8>,
        mime_type: String,
    },
    Video {
        bytes: Vec<u8>,
        mime_type: String,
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
    Audio(super::AudioOutput),
    Video(super::VideoOutput),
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
            attach_image_refs: false,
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

    /// Populate projected session image references (`artifactId`, `attachment`,
    /// `uri`, `ref`, and `images[]`) into a JSON object output and summary text
    /// once T2 normalization assigns immutable Session artifact IDs.
    pub fn with_attached_image_refs(mut self) -> Self {
        self.attach_image_refs = true;
        self
    }

    /// Carry the worker's confirmed binding only for the exact operation in this result.
    pub fn with_confirmed_operation_binding(mut self, reference: &RecoveryRef) -> Self {
        let output = match &self.value {
            ToolSuccessValue::Output(output)
            | ToolSuccessValue::Projected { output, .. }
            | ToolSuccessValue::Content { output, .. } => output,
            ToolSuccessValue::Image { .. }
            | ToolSuccessValue::Audio { .. }
            | ToolSuccessValue::Video { .. } => return self,
        };
        self.operation_binding_confirmed =
            matches!(output, ToolOutput::Operation(reply) if &reply.reference == reference);
        self
    }

    pub fn operation_binding_confirmed(&self) -> bool {
        self.operation_binding_confirmed
    }

    pub fn into_code_value(self) -> Result<Value, String> {
        self.into_output()?.into_code_value()
    }
    fn into_output(self) -> Result<ToolOutput, String> {
        Ok(match self.value {
            ToolSuccessValue::Output(output)
            | ToolSuccessValue::Projected { output, .. }
            | ToolSuccessValue::Content { output, .. } => output,
            ToolSuccessValue::Image { .. }
            | ToolSuccessValue::Audio { .. }
            | ToolSuccessValue::Video { .. } => {
                return Err("media tool output requires a durable conversation Run".into());
            }
        })
    }
    pub fn into_json(self) -> Result<Value, String> {
        match self.into_output()? {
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
            ToolOutput::Audio(audio) => {
                serde_json::to_value(audio).map_err(|error| error.to_string())
            }
            ToolOutput::Video(video) => {
                serde_json::to_value(video).map_err(|error| error.to_string())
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

    pub fn audio(bytes: Vec<u8>, mime_type: String) -> Result<Self, &'static str> {
        let mime_type = crate::attachment::normalize_media_mime(&mime_type);
        if !super::audio::valid_mime(&mime_type) {
            return Err("unsafe tool audio MIME");
        }
        Ok(ToolSuccessValue::Audio { bytes, mime_type }.into())
    }

    pub fn video(bytes: Vec<u8>, mime_type: String) -> Result<Self, &'static str> {
        let mime_type = crate::attachment::normalize_media_mime(&mime_type);
        if !super::audio::valid_video_mime(&mime_type) {
            return Err("unsafe tool video MIME");
        }
        Ok(ToolSuccessValue::Video { bytes, mime_type }.into())
    }

    pub fn into_durable(
        self,
        id: &str,
        time: SystemTime,
        execution: &ExecutionIdentity,
    ) -> Result<NormalizedToolSuccess, &'static str> {
        let attach_image_refs = self.attach_image_refs;
        let (output, pending_image) = match self.value {
            ToolSuccessValue::Content { mut output, parts } => {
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
                        ToolContent::Audio(audio) => {
                            projection.push(super::ProjectionPart::Audio { audio })
                        }
                        ToolContent::Video(video) => {
                            projection.push(super::ProjectionPart::Video { video })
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
                } else if attach_image_refs {
                    attach_projected_image_refs(&mut output, &mut projection);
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
            ToolSuccessValue::Audio { bytes, mime_type } => {
                let (reference, artifact) =
                    media_artifact(bytes, &mime_type, id, 0, time, execution)?;
                (
                    ToolOutput::Audio(super::AudioOutput {
                        mime_type,
                        reference,
                    }),
                    Some(artifact),
                )
            }
            ToolSuccessValue::Video { bytes, mime_type } => {
                let (reference, artifact) =
                    media_artifact(bytes, &mime_type, id, 0, time, execution)?;
                (
                    ToolOutput::Video(super::VideoOutput {
                        mime_type,
                        reference,
                    }),
                    Some(artifact),
                )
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

pub fn normalize_mime(mime: &str) -> Option<String> {
    let mime = mime.trim().to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
    )
    .then_some(mime)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHeaderProbe {
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes_per_pixel: usize,
    pub jpeg_samples: usize,
}

pub fn probe_preparable_image_header(encoded: &[u8]) -> Result<ImageHeaderProbe, &'static str> {
    let mime = match crate::attachment::sniff_mime(encoded) {
        Some(mime @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) => mime,
        _ => return Err("image format cannot be prepared"),
    };
    let size = imagesize::blob_size(encoded).map_err(|_| "image dimensions are unreadable")?;
    let width = u32::try_from(size.width).map_err(|_| "image width overflows u32")?;
    let height = u32::try_from(size.height).map_err(|_| "image height overflows u32")?;
    if width == 0 || height == 0 {
        return Err("image dimensions must be nonzero");
    }
    let bytes_per_pixel = if mime == "image/png" {
        let depth = *encoded
            .get(24)
            .ok_or("PNG probe requires the 26-byte header")?;
        let color = *encoded
            .get(25)
            .ok_or("PNG probe requires the 26-byte header")?;
        // EXPAND resolves packed samples/palettes and tRNS. A header-only probe
        // reserves a possible transparency channel for grayscale/RGB originals.
        let samples = match color {
            0 | 4 => 2,
            2 | 6 | 3 => 4,
            _ => return Err("invalid PNG color type"),
        };
        let sample_bytes = match depth {
            1 | 2 | 4 | 8 => 1,
            16 if color != 3 => 2,
            _ => return Err("invalid PNG sample depth"),
        };
        samples * sample_bytes
    } else {
        4
    };
    let jpeg_samples = if mime == "image/jpeg" {
        jpeg_samples(encoded)?
    } else {
        0
    };
    Ok(ImageHeaderProbe {
        mime,
        width,
        height,
        bytes_per_pixel,
        jpeg_samples,
    })
}

// SOF component sampling factors determine the progressive coefficient allocation.
fn jpeg_samples(encoded: &[u8]) -> Result<usize, &'static str> {
    let mut position = 2usize;
    while position < encoded.len() {
        if encoded[position] != 0xff {
            return Err("invalid JPEG marker");
        }
        while encoded.get(position) == Some(&0xff) {
            position += 1;
        }
        let marker = *encoded.get(position).ok_or("incomplete JPEG header")?;
        position += 1;
        if matches!(marker, 0x01 | 0xd0..=0xd9) {
            continue;
        }
        let bytes = encoded
            .get(position..position + 2)
            .ok_or("incomplete JPEG header")?;
        let length = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        if length < 2 {
            return Err("invalid JPEG segment length");
        }
        let end = position
            .checked_add(length)
            .ok_or("JPEG header length overflow")?;
        let segment = encoded
            .get(position..end)
            .ok_or("JPEG probe prefix does not include the SOF segment")?;
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let components = usize::from(*segment.get(7).ok_or("incomplete JPEG SOF")?);
            if !(1..=4).contains(&components) {
                return Err("unsupported JPEG component count");
            }
            let mut samples = 0;
            for index in 0..components {
                let factor = *segment
                    .get(9 + index * 3)
                    .ok_or("incomplete JPEG component")?;
                let (horizontal, vertical) = (usize::from(factor >> 4), usize::from(factor & 15));
                if !(1..=4).contains(&horizontal) || !(1..=4).contains(&vertical) {
                    return Err("invalid JPEG sampling factor");
                }
                samples += horizontal * vertical;
            }
            return Ok(samples);
        }
        position = end;
    }
    Err("JPEG probe prefix does not include the SOF segment")
}

pub fn bytes_compatible_with_av_mime(bytes: &[u8]) -> bool {
    match crate::attachment::sniff_binary_mime(bytes) {
        None => true,
        Some(sniffed) => sniffed.starts_with("audio/") || sniffed.starts_with("video/"),
    }
}

pub fn omitted_cell_media_notice(kind: &str, mime_type: Option<&str>, reason: &str) -> String {
    match mime_type {
        Some(mime) => format!("[Omitted invalid cell {kind} ({mime}): {reason}]"),
        None => format!("[Omitted invalid cell {kind}: {reason}]"),
    }
}

pub fn decode_strict_base64(data: &str) -> Result<Vec<u8>, &'static str> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| "invalid base64 media data")?;
    if bytes.is_empty() {
        return Err("media data is empty");
    }
    if STANDARD.encode(&bytes) != data {
        return Err("non-canonical base64 media data");
    }
    Ok(bytes)
}

pub fn validate_image_base64(data: &str, mime: &str) -> Result<(String, Vec<u8>), &'static str> {
    let mime_type = normalize_mime(mime).ok_or("unsafe tool image MIME")?;
    let bytes = decode_strict_base64(data)?;
    let probe = probe_preparable_image_header(&bytes)?;
    if probe.mime != mime_type {
        return Err("tool image bytes do not match declared MIME");
    }
    Ok((mime_type, bytes))
}

pub fn validate_audio_base64(data: &str, mime: &str) -> Result<(String, Vec<u8>), &'static str> {
    let mime_type = crate::attachment::normalize_media_mime(mime);
    if !super::audio::valid_mime(&mime_type) {
        return Err("unsafe tool audio MIME");
    }
    let bytes = decode_strict_base64(data)?;
    if !bytes_compatible_with_av_mime(&bytes) {
        return Err("media MIME does not match bytes");
    }
    Ok((mime_type, bytes))
}

pub fn validate_video_base64(data: &str, mime: &str) -> Result<(String, Vec<u8>), &'static str> {
    let mime_type = crate::attachment::normalize_media_mime(mime);
    if !super::audio::valid_video_mime(&mime_type) {
        return Err("unsafe tool video MIME");
    }
    let bytes = decode_strict_base64(data)?;
    if !bytes_compatible_with_av_mime(&bytes) {
        return Err("media MIME does not match bytes");
    }
    Ok((mime_type, bytes))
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
    if mime == "image/avif" {
        bytes_match_avif_brand(bytes)
            && imagesize::blob_size(bytes).is_ok_and(|dim| dim.width > 0 && dim.height > 0)
    } else {
        probe_preparable_image_header(bytes).is_ok_and(|probe| probe.mime == mime)
    }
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
    let kind = ArtifactKind::from_mime(mime);
    let label = match kind {
        ArtifactKind::Image => "image",
        ArtifactKind::Audio => "audio",
        ArtifactKind::Video => "video",
        _ => "media",
    };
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
        name: format!("tool-result-{label}-{part}"),
        kind,
        size_bytes: bytes.len() as u64,
        mime_type: Some(mime.into()),
        source: ArtifactSource::ToolResultProjection,
        summary: None,
    };
    artifact.validate()?;
    Ok((reference, ProjectionArtifactWrite::new(artifact, bytes)))
}

fn attach_projected_image_refs(output: &mut ToolOutput, projection: &mut DurableToolProjection) {
    let DurableToolProjection::Content { parts } = projection else {
        return;
    };
    let images: Vec<(String, String, String, String, Value)> = parts
        .iter()
        .filter_map(|part| {
            let super::ProjectionPart::Artifact { image } = part else {
                return None;
            };
            let StorageRef::SessionFile {
                session_id,
                relative_path,
            } = &image.reference
            else {
                return None;
            };
            let ref_json = serde_json::to_value(&image.reference).ok()?;
            Some((
                relative_path.clone(),
                format!("attachment:{relative_path}"),
                format!("maka://session/{session_id}/attachments/{relative_path}"),
                image.mime_type.clone(),
                ref_json,
            ))
        })
        .collect();
    if images.is_empty() {
        return;
    }

    if let ToolOutput::Json(Value::Object(map)) = output {
        let entries = map
            .entry("images")
            .or_insert_with(|| Value::Array(Vec::with_capacity(images.len())));
        if !entries.is_array() {
            *entries = Value::Array(Vec::with_capacity(images.len()));
        }
        let array = entries.as_array_mut().expect("images is array");
        for (idx, (artifact_id, attachment, uri, mime_type, ref_json)) in images.iter().enumerate()
        {
            while array.len() <= idx {
                array.push(Value::Object(serde_json::Map::new()));
            }
            if !array[idx].is_object() {
                array[idx] = Value::Object(serde_json::Map::new());
            }
            let item = array[idx].as_object_mut().expect("image item is object");
            item.insert("kind".into(), Value::String("image".into()));
            item.insert("artifactId".into(), Value::String(artifact_id.clone()));
            item.insert("attachment".into(), Value::String(attachment.clone()));
            item.insert("uri".into(), Value::String(uri.clone()));
            item.insert("mimeType".into(), Value::String(mime_type.clone()));
            item.insert("ref".into(), ref_json.clone());
        }
        let (artifact_id, attachment, uri, mime_type, ref_json) = &images[0];
        map.insert("kind".into(), Value::String("image".into()));
        map.insert("artifactId".into(), Value::String(artifact_id.clone()));
        map.insert("attachment".into(), Value::String(attachment.clone()));
        map.insert("uri".into(), Value::String(uri.clone()));
        map.insert("mimeType".into(), Value::String(mime_type.clone()));
        map.insert("ref".into(), ref_json.clone());
    }

    if let Some(super::ProjectionPart::Text { text }) = parts
        .iter_mut()
        .find(|part| matches!(part, super::ProjectionPart::Text { .. }))
    {
        if images.len() == 1 {
            let attachment = &images[0].1;
            text.push_str(&format!(
                "\nAttachment: {attachment} (embed in your reply with ![description]({attachment}) to show it to the user, or pass {attachment} in reference_images to edit it)"
            ));
        } else {
            let list: Vec<&str> = images.iter().map(|(_, a, _, _, _)| a.as_str()).collect();
            let joined = list.join(", ");
            text.push_str(&format!(
                "\nAttachments: {joined} (embed in your reply with ![description](attachment:<id>) to show them to the user, or pass attachment:<id> in reference_images to edit them)"
            ));
        }
    }
}

#[cfg(test)]
mod image_ref_tests {
    use super::*;
    use crate::capability::ContentBlock;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn attached_image_refs_enrich_json_output_and_summary_without_duplicating_artifacts() {
        let execution = ExecutionIdentity {
            session_id: "sess-img".into(),
            turn_id: "turn-1".into(),
            run_id: crate::durable::RunId::new(),
        };
        let meta = serde_json::json!({
            "model": "gpt-image-2",
            "width": 1,
            "height": 1,
            "count": 2,
            "images": [
                { "width": 1, "height": 1, "mimeType": "image/png", "revisedPrompt": "first" },
                { "width": 1, "height": 1, "mimeType": "image/png", "revisedPrompt": "second" }
            ]
        });
        let b64 = STANDARD.encode(PNG_1X1);
        let success = ToolSuccess::content(
            ToolOutput::Json(meta),
            vec![
                ToolContent::Text("Generated image".into()),
                ToolContent::Media {
                    content: ContentBlock::Image {
                        data: b64.clone(),
                        mime_type: "image/png".into(),
                    },
                    detail: None,
                },
                ToolContent::Media {
                    content: ContentBlock::Image {
                        data: b64,
                        mime_type: "image/png".into(),
                    },
                    detail: None,
                },
            ],
        )
        .with_attached_image_refs();

        let normalized = success
            .into_durable("event-42", SystemTime::UNIX_EPOCH, &execution)
            .unwrap();
        assert_eq!(normalized.artifacts.len(), 2);
        let id0 = normalized.artifacts[0].artifact().id.clone();
        let id1 = normalized.artifacts[1].artifact().id.clone();

        let ToolOutput::Json(value) = normalized.output else {
            panic!("expected Json output");
        };
        assert_eq!(value["kind"], "image");
        assert_eq!(value["mimeType"], "image/png");
        assert_eq!(value["artifactId"], id0);
        assert_eq!(value["attachment"], format!("attachment:{id0}"));
        assert_eq!(
            value["uri"],
            format!("maka://session/sess-img/attachments/{id0}")
        );
        assert_eq!(
            value["ref"],
            serde_json::json!({
                "kind": "session_file",
                "sessionId": "sess-img",
                "relativePath": id0,
            })
        );
        assert_eq!(value["images"][0]["width"], 1);
        assert_eq!(value["images"][0]["revisedPrompt"], "first");
        assert_eq!(value["images"][0]["artifactId"], id0);
        assert_eq!(value["images"][1]["revisedPrompt"], "second");
        assert_eq!(value["images"][1]["artifactId"], id1);
        assert_eq!(
            value["images"][1]["attachment"],
            format!("attachment:{id1}")
        );

        let DurableToolProjection::Content { parts } = normalized.projection else {
            panic!("expected Content projection");
        };
        let crate::tool_output::ProjectionPart::Text { text } = &parts[0] else {
            panic!("expected leading text part");
        };
        assert!(text.contains(&format!("attachment:{id0}")));
        assert!(text.contains(&format!("attachment:{id1}")));
    }
}
