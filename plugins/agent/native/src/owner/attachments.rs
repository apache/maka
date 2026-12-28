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

    pub(in crate::owner) async fn authorize_session_attachment_read(
        &self,
        caller_session_id: &str,
        target_session_id: &str,
    ) -> Result<(), String> {
        if target_session_id == caller_session_id {
            return Ok(());
        }
        self.session(target_session_id).await.map(|_| ())
    }

    /// Validates and prepares zero-byte `CopyArtifact` projections for a Baka `SendUser`
    /// message without mutating storage. Callers commit the returned copies only after
    /// every message in the `SendUser` batch passes validation.
    pub(super) async fn prepare_baka_outbox_attachments(
        &self,
        baka_session_id: &str,
        ids: &[String],
        call_digest: &str,
        msg_index: usize,
        at: u64,
    ) -> Result<
        (
            Vec<crate::contract::BakaAttachment>,
            Vec<maka_agent_state::artifacts::CopyArtifact>,
        ),
        String,
    > {
        use sha2::{Digest as _, Sha256};
        if ids.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let artifacts = self.durable.artifacts();
        let target_scope = SessionScope {
            owner: self.run_owner(),
            session: baka_session_id.to_owned(),
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut delivered = Vec::with_capacity(ids.len());
        let mut pending_copies = Vec::new();

        for raw in ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("attachments must not contain empty references".into());
            }
            let (source_session, id_or_prefix) =
                match parse_explicit_attachment_input(trimmed, baka_session_id)? {
                    Some((src, id)) => {
                        self.authorize_session_attachment_read(baka_session_id, &src)
                            .await?;
                        (src, id)
                    }
                    None => {
                        if maka_agent_facts::interaction::entity_id(trimmed).is_err() {
                            return Err(format!("invalid attachment reference: {trimmed}"));
                        }
                        (baka_session_id.to_owned(), trimmed.to_owned())
                    }
                };
            let src_scope = SessionScope {
                owner: self.run_owner(),
                session: source_session.clone(),
            };
            let resolved = artifacts
                .resolve(src_scope.clone(), id_or_prefix)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("attachment not found: {trimmed}"))?;
            let source = artifacts
                .reference_copy_source(src_scope, resolved.id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("attachment unavailable: {trimmed}"))?;
            let (art_session, art_id, name, mime_type, size_bytes) = {
                let art = &source.record().artifact;
                let mime_type = art
                    .mime_type
                    .clone()
                    .ok_or_else(|| format!("attachment lacks MIME type: {trimmed}"))?;
                (
                    art.session_id.clone(),
                    art.id.clone(),
                    art.name.clone(),
                    mime_type,
                    art.size_bytes,
                )
            };
            if !seen.insert((art_session.clone(), art_id.clone())) {
                return Err(format!("duplicate attachment reference: {trimmed}"));
            }
            let kind = AttachmentKind::from_metadata(&mime_type, &name);

            let baka_artifact_id = if source.is_session_registration_in(baka_session_id) {
                art_id
            } else {
                let mut hasher = Sha256::new();
                hasher.update(b"baka_outbox_copy_v1\0");
                hasher.update(call_digest.as_bytes());
                hasher.update(b"\0");
                hasher.update((msg_index as u64).to_be_bytes());
                hasher.update(b"\0");
                hasher.update(art_session.as_bytes());
                hasher.update(b"\0");
                hasher.update(art_id.as_bytes());
                let digest = hex::encode(hasher.finalize());
                let copy_key = format!("baka_outbox_{}", &digest[..32]);
                let copy = maka_agent_state::artifacts::CopyArtifact::new(
                    source,
                    target_scope.clone(),
                    copy_key,
                    at,
                );
                let id = copy.artifact().id.clone();
                pending_copies.push(copy);
                id
            };

            delivered.push(crate::contract::BakaAttachment {
                id: baka_artifact_id,
                name,
                mime_type,
                bytes: size_bytes,
                kind,
            });
        }
        Ok((delivered, pending_copies))
    }

    /// Resolves input attachments for local `SessionSend` and Room sends.
    ///
    /// Accepts raw artifact IDs (preferring an existing registration on `target_session`,
    /// then falling back to an Agent caller's own session), `attachment:<id>`,
    /// `maka://attachment/<id>`, and authorized cross-session
    /// `maka://session/<src>/attachments/<id>` URIs. Any artifact not already
    /// registered canonically in `target_session` (including Run-produced tool/cell
    /// artifacts) is projected via zero-byte `CopyArtifact`.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_message_attachments(
        &self,
        target_session: &str,
        ids: Vec<String>,
        scope: &maka_capabilities::call::Scope,
        copy_key_prefix: &str,
        at: u64,
        artifacts: &maka_agent_state::artifacts::ArtifactStore,
        forbid_incognito_sources: bool,
    ) -> Result<
        (
            Option<Vec<AttachmentRef>>,
            Vec<maka_agent_state::artifacts::CopySource>,
            Vec<maka_agent_state::artifacts::CopyArtifact>,
        ),
        String,
    > {
        if ids.is_empty() {
            return Ok((None, Vec::new(), Vec::new()));
        }
        self.scoped_session(scope, target_session).await?;
        let caller_session = scope.identity.agent().map(|e| e.session_id.as_str());
        let mut seen = std::collections::BTreeSet::new();
        let mut refs = Vec::with_capacity(ids.len());
        let mut sources = Vec::with_capacity(ids.len());
        let mut copies = Vec::new();
        let target_scope = SessionScope {
            owner: self.run_owner(),
            session: target_session.to_owned(),
        };

        for (index, raw) in ids.iter().enumerate() {
            let source = self
                .resolve_attachment_copy_source(
                    target_session,
                    caller_session,
                    raw,
                    scope,
                    artifacts,
                )
                .await?;
            let art = &source.record().artifact;
            if forbid_incognito_sources
                && self
                    .scoped_session(scope, &art.session_id)
                    .await?
                    .configuration
                    .incognito
            {
                return Err("Private Session attachments cannot be forwarded across Roots".into());
            }
            if !seen.insert((art.session_id.clone(), art.id.clone())) {
                return Err("agent_attachments_invalid".into());
            }
            let mime_type = art
                .mime_type
                .clone()
                .ok_or("agent_attachment_unavailable")?;
            if source.is_session_registration_in(target_session) {
                let attachment = AttachmentRef {
                    kind: AttachmentKind::from_metadata(&mime_type, &art.name),
                    name: art.name.clone(),
                    mime_type,
                    bytes: art.size_bytes,
                    storage_ref: StorageRef::SessionFile {
                        session_id: target_session.to_owned(),
                        relative_path: art.id.clone(),
                    },
                };
                art.validate_attachment(&attachment)
                    .map_err(|_| "agent_attachment_invalid")?;
                refs.push(attachment);
                sources.push(source);
            } else {
                let copy_key = format!("{copy_key_prefix}_{index}");
                let copy = maka_agent_state::artifacts::CopyArtifact::new(
                    source.clone(),
                    target_scope.clone(),
                    copy_key,
                    at,
                );
                let attachment = AttachmentRef {
                    kind: AttachmentKind::from_metadata(&mime_type, &art.name),
                    name: art.name.clone(),
                    mime_type,
                    bytes: art.size_bytes,
                    storage_ref: StorageRef::SessionFile {
                        session_id: target_session.to_owned(),
                        relative_path: copy.artifact().id.clone(),
                    },
                };
                copy.artifact()
                    .validate_attachment(&attachment)
                    .map_err(|_| "agent_attachment_invalid")?;
                refs.push(attachment);
                sources.push(source);
                copies.push(copy);
            }
        }
        Ok((Some(refs), sources, copies))
    }

    async fn resolve_attachment_copy_source(
        &self,
        target_session: &str,
        caller_session: Option<&str>,
        raw: &str,
        scope: &maka_capabilities::call::Scope,
        artifacts: &maka_agent_state::artifacts::ArtifactStore,
    ) -> Result<maka_agent_state::artifacts::CopySource, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("agent_attachments_invalid".into());
        }
        if let Some((source_session, id_or_prefix)) =
            parse_explicit_attachment_input(trimmed, caller_session.unwrap_or(target_session))?
        {
            if source_session != target_session && caller_session != Some(source_session.as_str()) {
                self.scoped_session(scope, &source_session).await?;
            }
            let src_scope = SessionScope {
                owner: self.run_owner(),
                session: source_session,
            };
            let resolved = artifacts
                .resolve(src_scope.clone(), id_or_prefix)
                .await
                .map_err(|error| error.to_string())?
                .ok_or("agent_attachment_unavailable")?;
            return artifacts
                .reference_copy_source(src_scope, resolved.id)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "agent_attachment_unavailable".to_owned());
        }

        if maka_agent_facts::interaction::entity_id(trimmed).is_err() {
            return Err("agent_attachments_invalid".into());
        }
        let target_scope = SessionScope {
            owner: self.run_owner(),
            session: target_session.to_owned(),
        };
        if let Some(source) = artifacts
            .reference_copy_source(target_scope, trimmed.to_owned())
            .await
            .map_err(|error| error.to_string())?
        {
            return Ok(source);
        }
        let Some(caller_id) = caller_session.filter(|id| *id != target_session) else {
            return Err("agent_attachment_unavailable".into());
        };
        let caller_scope = SessionScope {
            owner: self.run_owner(),
            session: caller_id.to_owned(),
        };
        artifacts
            .reference_copy_source(caller_scope, trimmed.to_owned())
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "agent_attachment_unavailable".to_owned())
    }
}
/// Parses an `attachment:<id>` or `maka://...` session attachment reference into
/// `(target_session_id, id_or_prefix)`. Returns `Ok(None)` for non-resource paths.
pub(in crate::owner) fn parse_session_attachment_ref(
    source: &str,
    caller_session_id: &str,
    media_label: &str,
) -> Result<Option<(String, String)>, String> {
    if let Some(id) = source.strip_prefix("attachment:") {
        let id = id.trim();
        if id.is_empty() {
            return Err("Invalid attachment reference".into());
        }
        return Ok(Some((caller_session_id.to_owned(), id.to_owned())));
    }
    if source.starts_with("maka://") {
        let parsed = maka_agent_facts::read::ResourceAddress::parse(source)
            .map_err(|e| format!("Invalid Maka resource URI: {e}"))?;
        return match parsed {
            Some(maka_agent_facts::read::ResourceAddress::SessionAttachment {
                session_id,
                attachment_id,
            }) => Ok(Some((session_id, attachment_id))),
            Some(maka_agent_facts::read::ResourceAddress::Attachment(id)) => {
                Ok(Some((caller_session_id.to_owned(), id)))
            }
            _ => Err(format!("Unsupported {media_label} resource URI: {source}")),
        };
    }
    Ok(None)
}

pub(in crate::owner) fn parse_explicit_attachment_input(
    source: &str,
    default_session_id: &str,
) -> Result<Option<(String, String)>, String> {
    parse_session_attachment_ref(source, default_session_id, "attachment")
        .map_err(|_| "agent_attachments_invalid".to_owned())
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
