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
                    let (mime, prepared) =
                        stream_verified_upload(&*resource, &input, &cancellation, &stop)?;
                    let record = Artifact {
                        id: upload_artifact_id(&input.session_id, &logical_id),
                        session_id: input.session_id,
                        turn_id: format!("upload_{logical_id}"),
                        created_at: now(),
                        name: normalize_name(&input.name),
                        kind: ArtifactKind::from_mime(mime),
                        size_bytes: prepared.logical_bytes(),
                        mime_type: Some(mime.into()),
                        source: ArtifactSource::UserUpload,
                        summary: Some(input.digest),
                    };
                    Ok::<_, String>((record, prepared))
                })
                .await
                .map_err(|error| format!("agent_attachment_worker_failed: {error}"))?;
                if owner.stop.is_cancelled() || scope.cancellation.is_cancelled() {
                    return rejected(AttachmentRejection::Closed);
                }
                let Ok((record, prepared)) = material else {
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
                let upload = Upload::from_prepared_stream(
                    SessionScope {
                        owner: owner.run_owner(),
                        session,
                    },
                    identity.clone(),
                    identity,
                    record,
                    prepared,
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
struct ResourceStreamReader<'a> {
    resource: &'a dyn ReadResource,
    offset: usize,
    total: usize,
    cancellation: &'a CancellationToken,
    stop: &'a CancellationToken,
}

impl std::io::Read for ResourceStreamReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancellation.is_cancelled() || self.stop.is_cancelled() {
            // Must not return ErrorKind::Interrupted because std::io::Read::read_exact retries it.
            return Err(std::io::Error::other("agent_attachment_cancelled"));
        }
        if self.offset >= self.total || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(64 * 1024).min(self.total - self.offset);
        let chunk = self
            .resource
            .read(self.offset..self.offset + want)
            .map_err(std::io::Error::other)?;
        if chunk.len() != want {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "agent_attachment_invalid",
            ));
        }
        buf[..want].copy_from_slice(&chunk);
        self.offset += want;
        Ok(want)
    }
}

fn stream_verified_upload(
    resource: &dyn ReadResource,
    input: &UploadAttachment,
    cancellation: &CancellationToken,
    stop: &CancellationToken,
) -> Result<(&'static str, maka_event_log::content::PreparedStreamContent), String> {
    if resource.resource_type() != maka_plugin_core::contract::binary_resource_type()
        || resource.encoding() != ResourceEncoding::Bytes
        || resource.bytes() != input.bytes
        || input.name.is_empty()
        || input.name.chars().any(char::is_control)
    {
        return Err("agent_attachment_invalid".into());
    }
    let total = input.bytes as u64;
    let probed = maka_agent_facts::attachment::probe_media_mime(total, |offset, len| {
        if cancellation.is_cancelled() || stop.is_cancelled() {
            return Err(std::io::Error::other("agent_attachment_cancelled"));
        }
        let start =
            usize::try_from(offset).map_err(|_| std::io::Error::other("offset overflow"))?;
        let end = start.saturating_add(len).min(input.bytes);
        resource.read(start..end).map_err(std::io::Error::other)
    })
    .map_err(|e| e.to_string())?;
    let detected_mime = if let Some(mime) = probed {
        mime
    } else {
        let head = resource.read(0..input.bytes.min(64 * 1024))?;
        let truncated = input.bytes > head.len();
        sniff_mime_prefix(&input.name, &head, truncated)
    };
    let mut reader = ResourceStreamReader {
        resource,
        offset: 0,
        total: input.bytes,
        cancellation,
        stop,
    };
    let prepared = if maka_agent_facts::attachment::is_already_compressed_media_mime(detected_mime)
    {
        maka_event_log::content::prepare_stream_raw(Some(&input.digest), total, &mut reader)
    } else {
        maka_event_log::content::prepare_stream(&input.digest, total, &mut reader)
    }
    .map_err(|e| e.to_string())?;
    Ok((detected_mime, prepared))
}

pub(super) fn sniff_mime(name: &str, bytes: &[u8]) -> &'static str {
    sniff_mime_prefix(name, bytes, false)
}

fn sniff_mime_prefix(name: &str, bytes: &[u8], truncated: bool) -> &'static str {
    if let Some(mime) = sniff_binary_mime(bytes) {
        return mime;
    }
    let utf8_ok = match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(err) => truncated && err.error_len().is_none(),
    };
    let text = utf8_ok && !bytes.contains(&0);
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "json" if text => "application/json",
        "csv" if text => "text/csv",
        "md" if text => "text/markdown",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ if text => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    struct DummyResource(Vec<u8>);
    impl ReadResource for DummyResource {
        fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
            maka_plugin_core::contract::binary_resource_type()
        }
        fn encoding(&self) -> ResourceEncoding {
            ResourceEncoding::Bytes
        }
        fn metadata(&self) -> serde_json::Value {
            serde_json::Value::Null
        }
        fn bytes(&self) -> usize {
            self.0.len()
        }
        fn read(&self, range: std::ops::Range<usize>) -> Result<Vec<u8>, String> {
            Ok(self.0[range].to_vec())
        }
    }

    #[test]
    fn sniff_mime_prefix_handles_multibyte_utf8_cut_at_boundary() {
        let mut s = "中文文档测试".repeat(12_000);
        s.push('终');
        let bytes = s.as_bytes();
        // Cut right inside a 3-byte UTF-8 char.
        let cut = &bytes[..65_536];
        assert!(std::str::from_utf8(cut).is_err());
        assert_eq!(sniff_mime_prefix("notes.md", cut, true), "text/markdown");
        assert_eq!(
            sniff_mime_prefix("notes.md", cut, false),
            "application/octet-stream"
        );
    }

    #[test]
    fn cancelled_resource_stream_reader_does_not_spin_in_read_exact() {
        let resource = DummyResource(vec![0xAA; 1024]);
        let cancel = CancellationToken::new();
        let stop = CancellationToken::new();
        cancel.cancel();
        let mut reader = ResourceStreamReader {
            resource: &resource,
            offset: 0,
            total: resource.0.len(),
            cancellation: &cancel,
            stop: &stop,
        };
        let mut buf = [0u8; 64];
        let err = reader
            .read_exact(&mut buf)
            .expect_err("cancelled read must fail immediately");
        assert_ne!(err.kind(), std::io::ErrorKind::Interrupted);
    }
}
