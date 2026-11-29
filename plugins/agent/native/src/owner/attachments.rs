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
use maka_agent_facts::artifact::Artifact;
use maka_agent_facts::artifact::ArtifactKind;
use maka_agent_facts::artifact::ArtifactSource;
use maka_agent_facts::artifact::content_digest;
use maka_agent_facts::artifact::normalize_name;
use maka_agent_facts::artifact::upload_artifact_id;
use maka_agent_facts::attachment::AttachmentKind;
use maka_agent_facts::attachment::AttachmentRef;
use maka_agent_facts::attachment::StorageRef;
use maka_agent_facts::attachment::sniff_binary_mime;
use maka_agent_state::artifacts::{SessionScope, Upload};
use maka_capabilities::call::ReadResource;
use maka_capabilities::call::ResourceEncoding;
use maka_host_runtime::application::Context;

impl Owner {
    pub(crate) async fn upload_attachment(
        self: &Arc<Self>,
        input: UploadAttachment,
        context: &Context,
    ) -> Result<NativeMutation<AttachmentUploadResult>, String> {
        let operation = context.operation().ok_or("agent_mutation_required")?;
        let identity = self.operation_id(operation);
        let resource = context
            .attachments()
            .get("file")
            .ok_or("agent_attachment_required")?
            .clone();
        self.resource_work(context.scope(), move |owner, scope| {
            Box::pin(async move {
                let rejected = |reason| {
                    Ok(NativeMutation::Returned(AttachmentUploadResult::Rejected {
                        reason,
                    }))
                };
                if owner.runs.state().await.closing
                    || scope.cancellation.is_cancelled()
                    || owner.stop.is_cancelled()
                {
                    return rejected(AttachmentRejection::Closed);
                }
                if owner
                    .scoped_session(&scope, &input.session_id)
                    .await?
                    .archived
                {
                    return rejected(AttachmentRejection::Archived);
                }
                let session = input.session_id.clone();
                let logical_id = identity.clone();
                let cancellation = scope.cancellation.clone();
                let stop = owner.stop.clone();
                let material = tokio::task::spawn_blocking(move || {
                    let bytes = read(&*resource, &input, &cancellation, &stop)?;
                    let mime = mime(&input.name, &bytes);
                    let record = Artifact {
                        id: upload_artifact_id(&input.session_id, &logical_id),
                        session_id: input.session_id,
                        turn_id: format!("upload_{logical_id}"),
                        created_at: now(),
                        name: normalize_name(&input.name),
                        kind: if mime.starts_with("image/") {
                            ArtifactKind::Image
                        } else if mime == "application/pdf" {
                            ArtifactKind::Pdf
                        } else {
                            ArtifactKind::File
                        },
                        size_bytes: bytes.len() as u64,
                        mime_type: Some(mime.into()),
                        source: ArtifactSource::UserUpload,
                        summary: Some(input.digest),
                    };
                    Ok::<_, String>((record, bytes))
                })
                .await
                .map_err(|error| format!("agent_attachment_worker_failed: {error}"))?;
                if owner.stop.is_cancelled() || scope.cancellation.is_cancelled() {
                    return rejected(AttachmentRejection::Closed);
                }
                let Ok((record, bytes)) = material else {
                    return rejected(AttachmentRejection::InvalidFile);
                };
                if owner.scoped_session(&scope, &session).await?.archived {
                    return rejected(AttachmentRejection::Archived);
                }
                let attachment = Attachment {
                    session_id: record.session_id.clone(),
                    id: record.id.clone(),
                    name: record.name.clone(),
                    mime_type: record.mime_type.clone().expect("upload MIME"),
                    bytes: record.size_bytes,
                };
                let upload = Upload::new(
                    SessionScope {
                        owner: owner.run_owner(),
                        session,
                    },
                    identity.clone(),
                    identity,
                    record,
                    bytes,
                );
                Ok(NativeMutation::Commit {
                    value: AttachmentUploadResult::Uploaded { attachment },
                    change: owner.durable.artifacts().prepare_upload(upload),
                })
            })
        })
        .await
    }

    pub(super) async fn attachment_refs(
        &self,
        session: &str,
        ids: Vec<String>,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<Option<Vec<AttachmentRef>>, String> {
        if ids.is_empty() {
            return Ok(None);
        }
        self.scoped_session(scope, session).await?;
        let mut seen = std::collections::BTreeSet::new();
        let mut attachments = Vec::with_capacity(ids.len());
        for id in ids {
            if maka_agent_facts::interaction::entity_id(&id).is_err() || !seen.insert(id.clone()) {
                return Err("agent_attachments_invalid".into());
            }
            let record = self
                .durable
                .artifacts()
                .get(
                    SessionScope {
                        owner: self.run_owner(),
                        session: session.into(),
                    },
                    id.clone(),
                )
                .await
                .map_err(|error| error.to_string())?
                .map(|record| record.artifact)
                .filter(|record| {
                    record.source == ArtifactSource::UserUpload && record.session_id == session
                })
                .ok_or("agent_attachment_unavailable")?;
            let mime_type = record
                .mime_type
                .clone()
                .ok_or("agent_attachment_unavailable")?;
            let attachment = AttachmentRef {
                kind: AttachmentKind::from_metadata(&mime_type, &record.name),
                name: record.name.clone(),
                mime_type,
                bytes: record.size_bytes,
                storage_ref: StorageRef::SessionFile {
                    session_id: session.into(),
                    relative_path: id,
                },
            };
            record
                .validate_attachment(&attachment)
                .map_err(|_| "agent_attachment_invalid")?;
            attachments.push(attachment);
        }
        Ok(Some(attachments))
    }
}
fn read(
    resource: &dyn ReadResource,
    input: &UploadAttachment,
    cancellation: &CancellationToken,
    stop: &CancellationToken,
) -> Result<Vec<u8>, String> {
    if resource.resource_type() != maka_plugin_core::contract::binary_resource_type()
        || resource.encoding() != ResourceEncoding::Bytes
        || resource.bytes() != input.bytes
        || input.name.is_empty()
        || input.name.chars().any(char::is_control)
    {
        return Err("agent_attachment_invalid".into());
    }
    let mut bytes = Vec::with_capacity(input.bytes);
    for offset in (0..input.bytes).step_by(64 * 1024) {
        if cancellation.is_cancelled() || stop.is_cancelled() {
            return Err("agent_attachment_cancelled".into());
        }
        let end = (offset + 64 * 1024).min(input.bytes);
        let chunk = resource.read(offset..end)?;
        if chunk.len() != end - offset {
            return Err("agent_attachment_invalid".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if content_digest(&bytes) != input.digest {
        return Err("agent_attachment_digest_mismatch".into());
    }
    Ok(bytes)
}
fn mime(name: &str, bytes: &[u8]) -> &'static str {
    if let Some(mime) = sniff_binary_mime(bytes) {
        return mime;
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    if let Some(mime) = sniff_media_or_archive_mime(&ext, bytes) {
        return mime;
    }
    let text = std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0);
    match ext.as_str() {
        "json" if text => "application/json",
        "csv" if text => "text/csv",
        "md" if text => "text/markdown",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ if text => "text/plain",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        _ if bytes.starts_with(b"PK\x03\x04") => "application/zip",
        _ => "application/octet-stream",
    }
}

fn sniff_media_or_archive_mime(ext: &str, bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"qt  " || ext == "mov" {
            return Some("video/quicktime");
        }
        if matches!(brand, b"M4A " | b"M4B ") || matches!(ext, "m4a" | "m4b") {
            return Some("audio/mp4");
        }
        return Some("video/mp4");
    }
    if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        return Some(if ext == "mkv" {
            "video/x-matroska"
        } else {
            "video/webm"
        });
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") {
        if &bytes[8..12] == b"WAVE" {
            return Some("audio/wav");
        }
        if &bytes[8..12] == b"AVI " {
            return Some("video/x-msvideo");
        }
    }
    if bytes.starts_with(b"OggS") {
        return Some(if ext == "ogv" {
            "video/ogg"
        } else {
            "audio/ogg"
        });
    }
    if bytes.starts_with(b"fLaC") {
        return Some("audio/flac");
    }
    if bytes.starts_with(b"ID3")
        || (ext == "mp3" && bytes.len() >= 2 && bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0)
    {
        return Some("audio/mpeg");
    }
    if bytes.starts_with(b"\x1f\x8b") {
        return Some("application/gzip");
    }
    if bytes.starts_with(b"\x28\xb5\x2f\xfd") {
        return Some("application/zstd");
    }
    if bytes.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Some("application/x-7z-compressed");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::mime;

    #[test]
    fn mime_detects_media_archives_office_and_fallbacks() {
        assert_eq!(
            mime(
                "workgroup-weird.mp4",
                b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00"
            ),
            "video/mp4"
        );
        assert_eq!(
            mime("clip.mov", b"\x00\x00\x00\x14ftypqt  \x00\x00\x00\x00"),
            "video/quicktime"
        );
        assert_eq!(
            mime("voice.m4a", b"\x00\x00\x00\x18ftypM4A \x00\x00\x00\x00"),
            "audio/mp4"
        );
        assert_eq!(
            mime("screen.webm", b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81"),
            "video/webm"
        );
        assert_eq!(
            mime("sound.wav", b"RIFF\x24\x00\x00\x00WAVEfmt "),
            "audio/wav"
        );
        assert_eq!(mime("track.mp3", b"ID3\x03\x00\x00\x00"), "audio/mpeg");
        assert_eq!(
            mime("sheet.xlsx", b"PK\x03\x04\x14\x00\x00\x00"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert_eq!(
            mime("bundle.zip", b"PK\x03\x04\x14\x00\x00\x00"),
            "application/zip"
        );
        assert_eq!(
            mime("raw.bin", &[0xff, 0x00, 0x01]),
            "application/octet-stream"
        );
    }
}
