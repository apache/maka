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

//! Audio evidence shared by Code Mode and MCP outputs.
use super::{AudioOutput, ProjectionPart};
use crate::event::ProjectionArtifactWrite;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::time::SystemTime;

use crate::durable::ExecutionIdentity;

pub fn valid_mime(mime: &str) -> bool {
    valid_prefixed_mime(mime, "audio/")
}

pub fn valid_video_mime(mime: &str) -> bool {
    valid_prefixed_mime(mime, "video/")
}

fn valid_prefixed_mime(mime: &str, prefix: &str) -> bool {
    mime.strip_prefix(prefix).is_some_and(|subtype| {
        !subtype.is_empty()
            && subtype
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".+-".contains(&b))
    })
}

pub(super) fn project_video(
    data: &str,
    mime: &str,
    id: &str,
    part: usize,
    time: SystemTime,
    execution: &ExecutionIdentity,
) -> Option<(ProjectionPart, Option<ProjectionArtifactWrite>)> {
    let mime = crate::attachment::normalize_media_mime(mime);
    if !valid_video_mime(&mime) {
        return None;
    }
    let bytes = STANDARD.decode(data).ok()?;
    if bytes.is_empty() || STANDARD.encode(&bytes) != data {
        return None;
    }
    let (reference, artifact) =
        super::media::media_artifact(bytes, &mime, id, part, time, execution).ok()?;
    Some((
        ProjectionPart::Video {
            video: super::VideoOutput {
                mime_type: mime,
                reference,
            },
        },
        Some(artifact),
    ))
}

pub(super) fn project(
    data: &str,
    mime: &str,
    id: &str,
    part: usize,
    time: SystemTime,
    execution: &ExecutionIdentity,
) -> Option<(ProjectionPart, Option<ProjectionArtifactWrite>)> {
    let mime = crate::attachment::normalize_media_mime(mime);
    if !valid_mime(&mime) {
        return None;
    }
    let bytes = STANDARD.decode(data).ok()?;
    if bytes.is_empty() || STANDARD.encode(&bytes) != data {
        return None;
    }
    let (reference, artifact) =
        super::media::media_artifact(bytes, &mime, id, part, time, execution).ok()?;
    Some((
        ProjectionPart::Audio {
            audio: AudioOutput {
                mime_type: mime,
                reference,
            },
        },
        Some(artifact),
    ))
}
