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

//! Captured directory observations; the worker owns watcher settlement.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use maka_capabilities::call::Scope;
use maka_fs_tools::files::{
    Directory, FileCapture, FileRangeCapture, MAX_RANGE_BYTES, MAX_SPREADSHEET_PAGE_ROWS,
    MAX_SPREADSHEET_ROWS, RegularFileCapture, SpreadsheetCapture, SpreadsheetReadOptions, Watch,
};
use maka_host_runtime::application::Context;
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

// The existing readFile byte quantum also targets path-observation batches.
pub(super) const FILE_STREAM_BYTES: usize = 32 * 1024;
const MAX_SAFE_JSON_OFFSET: u64 = 9_007_199_254_740_991;
const MAX_ATTACHMENT_TEXT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ATTACHMENT_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum DraftWorkspace {
    Directory {
        path: String,
        identity: maka_fs_tools::directory::Observation,
    },
    Session {
        workspace: Box<Workspace>,
        identity: maka_fs_tools::directory::Observation,
    },
}
impl DraftWorkspace {
    fn path(&self) -> &str {
        match self {
            Self::Directory { path, .. } => path,
            Self::Session { workspace, .. } => &workspace.path,
        }
    }
    fn directory_identity(&self) -> &maka_fs_tools::directory::Observation {
        match self {
            Self::Directory { identity, .. } | Self::Session { identity, .. } => identity,
        }
    }
    fn worktree(&self) -> Option<&maka_fs_tools::worktree::Binding> {
        match self {
            Self::Directory { .. } => None,
            Self::Session { workspace, .. } => workspace.worktree.as_deref(),
        }
    }
    pub(super) fn workspace(&self) -> Option<&Workspace> {
        match self {
            Self::Directory { .. } => None,
            Self::Session { workspace, .. } => Some(workspace),
        }
    }
    pub(super) fn directory(&self) -> maka_skills_api::contract::CandidateDirectory {
        maka_skills_api::contract::CandidateDirectory {
            path: self.path().into(),
        }
    }
}

enum CandidateContext {
    Session(Box<ResolvedConfiguration>),
    Draft(DraftWorkspace),
}

impl Owner {
    pub(super) async fn draft_completion_workspace(
        &self,
        selection: Option<&WorkspaceSelection>,
        scope: &Scope,
    ) -> Result<Option<DraftWorkspace>, String> {
        if scope.identity.agent().is_some() {
            return Err("agent_completion_user_required".into());
        }
        if scope.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_completion_cancelled".into());
        }
        let Some(selection) = selection else {
            return Ok(None);
        };
        if let WorkspaceSelection::Session { session_id } = selection {
            let workspace = self.session(session_id).await?.configuration.workspace;
            if !self.project_accepts_session(&workspace).await? {
                return Err("agent_workspace_unavailable".into());
            }
            let (_, _, identity) =
                workspace::open_workspace_observation(&workspace, &self.managed_worktrees).await?;
            return Ok(Some(DraftWorkspace::Session {
                workspace: Box::new(workspace),
                identity,
            }));
        }
        let path = match selection {
            WorkspaceSelection::Directory { path } | WorkspaceSelection::IsolatedGit { path } => {
                path.clone()
            }
            WorkspaceSelection::Project { project_id, path } => {
                self.project_selection(*project_id, path)
                    .await?
                    .ok_or("agent_project_unavailable")?
                    .1
            }
            WorkspaceSelection::Session { .. } => unreachable!("session workspace handled above"),
        };
        let excluded = self.private_exclusions()?;
        let observed = workspace::observed(&path, self.home.as_deref(), &excluded)
            .await?
            .ok_or("agent_workspace_unavailable")?;
        Ok(Some(DraftWorkspace::Directory {
            path: observed.path,
            identity: observed.identity,
        }))
    }

    pub async fn save_file(
        &self,
        input: SaveFile,
        context: &Context,
    ) -> Result<SaveFileResult, String> {
        let scope = context.scope();
        if !matches!(
            scope.identity,
            maka_capabilities::call::Identity::Native
                | maka_capabilities::call::Identity::Remote { .. }
        ) {
            return Err("Only the workspace client may save an edited file.".into());
        }
        let (original, directory) = self.file_directory(&input.session_id, None, scope).await?;
        let sandbox = self
            .capture_sandbox(&original, scope.sandbox_floor())
            .await?;
        self.check_file_session(&input.session_id, &original, scope)
            .await?;
        let content = context
            .attachments()
            .get("content")
            .ok_or("Missing file content.")?
            .clone();
        worktrees::blocking(scope, &self.stop, move |cancel| {
            let policy = match sandbox {
                maka_sandbox::Sandbox::Managed { filesystem, .. } => {
                    Some(filesystem.compile().map_err(|e| e.to_string())?)
                }
                maka_sandbox::Sandbox::Disabled => None,
                maka_sandbox::Sandbox::External { .. } => {
                    return Err("File editing requires a local workspace.".into());
                }
            };
            let bytes = content.read(0..content.bytes())?;
            let text = std::str::from_utf8(&bytes).map_err(|_| "files_invalid_text")?;
            match directory.save_text(
                &input.path,
                &input.expected_version,
                text,
                policy.as_ref(),
                &cancel,
            ) {
                Ok(Some(version)) => Ok(SaveFileResult::Saved { version }),
                Ok(None) => Ok(SaveFileResult::Conflict),
                Err(e) => Err(e.to_string()),
            }
        })
        .await
    }

    pub async fn resolve_reveal_target(
        &self,
        input: WorkspaceFileReveal,
        scope: &Scope,
    ) -> Result<String, String> {
        require_user_file_client(&scope.identity)?;
        let (original, directory) = self.file_directory(&input.session_id, None, scope).await?;
        let sandbox = self
            .capture_sandbox(&original, scope.sandbox_floor())
            .await?;
        let selected = worktrees::blocking(scope, &self.stop, move |cancel| {
            let policy = reveal_policy(&sandbox)?;
            let target = match &input.path {
                FileReadPath::Workspace(path) => {
                    directory.reveal_target(path, policy.as_ref(), &cancel)
                }
                FileReadPath::External { absolute } => {
                    Directory::reveal_external_target(Path::new(absolute))
                }
            };
            target
                .map_err(|e| {
                    if e.kind() == io::ErrorKind::NotFound {
                        "agent_reveal_missing".to_owned()
                    } else {
                        file_failure(e)
                    }
                })?
                .into_os_string()
                .into_string()
                .map_err(|_| "agent_files_invalid_path".to_owned())
        })
        .await?;
        self.check_file_session(&input.session_id, &original, scope)
            .await?;
        Ok(selected)
    }

    pub async fn resolve_file_link(
        &self,
        input: FileLinkRead,
        scope: &Scope,
    ) -> Result<FileReadPath, String> {
        require_user_file_client(&scope.identity)?;
        let (original, directory) = self.file_directory(&input.session_id, None, scope).await?;
        let sandbox = self
            .capture_sandbox(&original, scope.sandbox_floor())
            .await?;
        let home = self.home.clone();
        let selected = worktrees::blocking(scope, &self.stop, move |_| {
            require_local_preview_workspace(&sandbox)?;
            let bytes = STANDARD
                .decode(&input.path_bytes)
                .map_err(|_| "agent_files_invalid_path")?;
            directory
                .resolve_link(bytes, home.as_deref())
                .map_err(file_failure)
        })
        .await?;
        self.check_file_session(&input.session_id, &original, scope)
            .await?;
        Ok(selected)
    }

    pub async fn read_file(
        self: &Arc<Self>,
        input: FileRead,
        context: Context,
    ) -> Result<Value, String> {
        let scope = context.scope().clone();
        require_user_file_client(&scope.identity)?;
        self.resource_work(&scope, move |owner, scope| {
            Box::pin(async move {
                if let FileReadTarget::Attachment { attachment } = &input.path {
                    return owner
                        .read_attachment_file(&input, attachment, &scope, &context)
                        .await;
                }
                let (original, directory) = owner
                    .file_directory(&input.session_id, None, &scope)
                    .await?;
                let sandbox = owner
                    .capture_sandbox(&original, scope.sandbox_floor())
                    .await?;
                let capture = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                    let version = input.expected_version.as_deref();
                    match &input.path {
                        FileReadTarget::Workspace(path) => {
                            let policy = read_policy(&sandbox)?;
                            directory.read_permitted_file(
                                path,
                                version,
                                policy.as_ref(),
                                input.image_only,
                                &cancel,
                            )
                        }
                        FileReadTarget::External { absolute } => {
                            require_local_preview_workspace(&sandbox)?;
                            Directory::read_external_file(
                                Path::new(absolute),
                                version,
                                input.image_only,
                                &cancel,
                            )
                        }
                        FileReadTarget::Attachment { .. } => {
                            unreachable!("attachment read handled before workspace capture")
                        }
                    }
                    .map_err(file_failure)
                })
                .await;
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                let snapshot = match capture? {
                    FileCapture::Ready(value) => value,
                    value => {
                        let part = match value {
                            FileCapture::Absent => FileReadPart::Absent,
                            FileCapture::Changed => FileReadPart::Changed,
                            FileCapture::Binary { bytes } => FileReadPart::Binary { bytes },
                            FileCapture::Unsupported { file_kind } => {
                                FileReadPart::Unsupported { file_kind }
                            }
                            FileCapture::Ready(_) => unreachable!("ready capture handled above"),
                        };
                        owner.emit_file_part(part, &context).await?;
                        return Ok(Value::Null);
                    }
                };
                let bytes = snapshot.data.len() as u64;
                owner
                    .emit_file_part(
                        FileReadPart::Begin {
                            version: snapshot.version.clone(),
                            digest: snapshot.digest.clone(),
                            bytes,
                            content: snapshot.content.clone(),
                        },
                        &context,
                    )
                    .await?;
                let text = matches!(snapshot.content, FileContent::Text)
                    .then(|| std::str::from_utf8(&snapshot.data).expect("captured text is UTF-8"));
                let mut offset = 0;
                while offset < snapshot.data.len() {
                    let mut end = (offset + FILE_STREAM_BYTES).min(snapshot.data.len());
                    if let Some(text) = text {
                        while !text.is_char_boundary(end) {
                            end -= 1;
                        }
                    }
                    owner
                        .emit_file_part(
                            FileReadPart::Chunk {
                                offset: offset as u64,
                                data: STANDARD.encode(&snapshot.data[offset..end]),
                            },
                            &context,
                        )
                        .await?;
                    offset = end;
                }
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                owner
                    .emit_file_part(
                        FileReadPart::End {
                            version: snapshot.version,
                            digest: snapshot.digest,
                            bytes,
                        },
                        &context,
                    )
                    .await?;
                Ok(Value::Null)
            })
        })
        .await
    }

    async fn read_attachment_file(
        &self,
        input: &FileRead,
        attachment: &AttachmentImageSource,
        scope: &Scope,
        context: &Context,
    ) -> Result<Value, String> {
        let (record, bytes, is_supported_image) =
            match crate::service::history::read_attachment_bytes(
                self,
                scope,
                &input.session_id,
                attachment,
                input.expected_version.as_deref(),
                crate::service::history::AttachmentReadMode::FilePreview {
                    image_only: input.image_only,
                    max_text_bytes: MAX_ATTACHMENT_TEXT_BYTES,
                    max_image_bytes: MAX_ATTACHMENT_IMAGE_BYTES,
                },
                &self.stop,
            )
            .await?
            {
                crate::service::history::AttachmentReadOutcome::Absent => {
                    self.emit_file_part(FileReadPart::Absent, context).await?;
                    return Ok(Value::Null);
                }
                crate::service::history::AttachmentReadOutcome::VersionMismatch { .. } => {
                    self.emit_file_part(FileReadPart::Changed, context).await?;
                    return Ok(Value::Null);
                }
                crate::service::history::AttachmentReadOutcome::TooLarge { total_bytes }
                | crate::service::history::AttachmentReadOutcome::Binary { total_bytes } => {
                    self.emit_file_part(FileReadPart::Binary { bytes: total_bytes }, context)
                        .await?;
                    return Ok(Value::Null);
                }
                crate::service::history::AttachmentReadOutcome::Ready {
                    record,
                    bytes,
                    is_supported_image,
                } => (record, bytes, is_supported_image),
            };
        let version = record.payload.digest.clone();
        let digest = version.clone();
        let total = record.payload.bytes;
        let content = if is_supported_image {
            match maka_fs_tools::image::validate(&bytes) {
                Ok(mime_type) => FileContent::Image {
                    mime_type: mime_type.into(),
                },
                Err(_) => {
                    self.emit_file_part(FileReadPart::Binary { bytes: total }, context)
                        .await?;
                    return Ok(Value::Null);
                }
            }
        } else if !bytes.contains(&0) && std::str::from_utf8(&bytes).is_ok() {
            FileContent::Text
        } else {
            self.emit_file_part(FileReadPart::Binary { bytes: total }, context)
                .await?;
            return Ok(Value::Null);
        };
        self.emit_file_part(
            FileReadPart::Begin {
                version: version.clone(),
                digest: digest.clone(),
                bytes: total,
                content: content.clone(),
            },
            context,
        )
        .await?;
        let text = matches!(content, FileContent::Text)
            .then(|| std::str::from_utf8(&bytes).expect("verified UTF-8 attachment text"));
        let mut offset = 0;
        while offset < bytes.len() {
            let mut end = (offset + FILE_STREAM_BYTES).min(bytes.len());
            if let Some(text) = text {
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
            }
            self.emit_file_part(
                FileReadPart::Chunk {
                    offset: offset as u64,
                    data: STANDARD.encode(&bytes[offset..end]),
                },
                context,
            )
            .await?;
            offset = end;
        }
        self.scoped_session(scope, &input.session_id).await?;
        self.emit_file_part(
            FileReadPart::End {
                version,
                digest,
                bytes: total,
            },
            context,
        )
        .await?;
        Ok(Value::Null)
    }

    pub async fn read_file_range(
        self: &Arc<Self>,
        input: FileRangeRead,
        scope: &Scope,
    ) -> Result<FileRangeResult, String> {
        require_user_file_client(&scope.identity)?;
        let limit = usize::try_from(input.limit).map_err(|_| "agent_files_invalid_range")?;
        if limit == 0 || limit > MAX_RANGE_BYTES || input.offset > MAX_SAFE_JSON_OFFSET {
            return Err("agent_files_invalid_range".into());
        }
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                if let FileReadTarget::Attachment { attachment } = &input.path {
                    return owner
                        .read_attachment_file_range(&input, attachment, &scope)
                        .await;
                }
                let (original, directory) = owner
                    .file_directory(&input.session_id, None, &scope)
                    .await?;
                let sandbox = owner
                    .capture_sandbox(&original, scope.sandbox_floor())
                    .await?;
                let capture = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                    let version = input.expected_version.as_deref();
                    match &input.path {
                        FileReadTarget::Workspace(path) => {
                            let policy = read_policy(&sandbox)?;
                            directory.read_permitted_file_range(
                                path,
                                input.offset,
                                limit,
                                version,
                                policy.as_ref(),
                                &cancel,
                            )
                        }
                        FileReadTarget::External { absolute } => {
                            require_local_preview_workspace(&sandbox)?;
                            Directory::read_external_file_range(
                                Path::new(absolute),
                                input.offset,
                                limit,
                                version,
                                &cancel,
                            )
                        }
                        FileReadTarget::Attachment { .. } => {
                            unreachable!("attachment range read handled before workspace capture")
                        }
                    }
                    .map_err(file_failure)
                })
                .await;
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                Ok(match capture? {
                    FileRangeCapture::Ready(slice) => FileRangeResult::Ready {
                        data_base64: STANDARD.encode(&slice.data),
                        offset: slice.offset,
                        bytes_read: slice.bytes_read,
                        total_bytes: slice.total_bytes,
                        eof: slice.eof,
                        version: slice.version,
                        mime_type: slice.mime_type,
                    },
                    FileRangeCapture::VersionMismatch {
                        current_version,
                        total_bytes,
                    } => FileRangeResult::VersionMismatch {
                        current_version,
                        total_bytes,
                    },
                    FileRangeCapture::Absent => FileRangeResult::Absent,
                    FileRangeCapture::Unsupported { file_kind } => {
                        FileRangeResult::Unsupported { file_kind }
                    }
                })
            })
        })
        .await
    }

    async fn read_attachment_file_range(
        &self,
        input: &FileRangeRead,
        attachment: &AttachmentImageSource,
        scope: &Scope,
    ) -> Result<FileRangeResult, String> {
        let fetched = crate::service::history::attachment_chunk(
            self,
            scope,
            &input.session_id,
            attachment,
            input.offset,
            input.limit,
        )
        .await;
        let chunk = match fetched {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return Ok(FileRangeResult::Absent),
            Err(err) if input.offset > 0 => {
                let Some(head) = crate::service::history::attachment_chunk(
                    self,
                    scope,
                    &input.session_id,
                    attachment,
                    0,
                    1,
                )
                .await?
                else {
                    return Ok(FileRangeResult::Absent);
                };
                if input.offset < head.total_bytes {
                    return Err(err);
                }
                let version = head.record.payload.digest;
                if input
                    .expected_version
                    .as_deref()
                    .is_some_and(|expected| expected != version)
                {
                    return Ok(FileRangeResult::VersionMismatch {
                        current_version: version,
                        total_bytes: head.total_bytes,
                    });
                }
                let mime_type = head
                    .record
                    .artifact
                    .mime_type
                    .unwrap_or_else(|| "application/octet-stream".into());
                return Ok(FileRangeResult::Ready {
                    data_base64: String::new(),
                    offset: input.offset,
                    bytes_read: 0,
                    total_bytes: head.total_bytes,
                    eof: true,
                    version,
                    mime_type,
                });
            }
            Err(err) => return Err(err),
        };
        let version = chunk.record.payload.digest;
        if input
            .expected_version
            .as_deref()
            .is_some_and(|expected| expected != version)
        {
            return Ok(FileRangeResult::VersionMismatch {
                current_version: version,
                total_bytes: chunk.total_bytes,
            });
        }
        let mime_type = chunk
            .record
            .artifact
            .mime_type
            .unwrap_or_else(|| "application/octet-stream".into());
        let bytes_read = chunk.bytes.len() as u64;
        let eof = input.offset.saturating_add(bytes_read) >= chunk.total_bytes;
        Ok(FileRangeResult::Ready {
            data_base64: STANDARD.encode(&chunk.bytes),
            offset: input.offset,
            bytes_read,
            total_bytes: chunk.total_bytes,
            eof,
            version,
            mime_type,
        })
    }

    pub async fn read_docx_preview(
        self: &Arc<Self>,
        input: DocxPreviewRead,
        scope: &Scope,
    ) -> Result<DocxPreviewResult, String> {
        require_user_file_client(&scope.identity)?;
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                if let FileReadTarget::Attachment { attachment } = &input.path {
                    let (record, bytes) = match crate::service::history::read_attachment_bytes(
                        &owner,
                        &scope,
                        &input.session_id,
                        attachment,
                        None,
                        crate::service::history::AttachmentReadMode::Raw {
                            max_bytes: MAX_ATTACHMENT_IMAGE_BYTES,
                        },
                        &owner.stop,
                    )
                    .await?
                    {
                        crate::service::history::AttachmentReadOutcome::Absent => {
                            return Ok(DocxPreviewResult::Absent);
                        }
                        crate::service::history::AttachmentReadOutcome::VersionMismatch {
                            ..
                        } => {
                            return Ok(DocxPreviewResult::Changed);
                        }
                        crate::service::history::AttachmentReadOutcome::TooLarge {
                            total_bytes,
                        } => {
                            return Ok(DocxPreviewResult::Invalid {
                                bytes: total_bytes,
                                reason: DocxInvalidReason::XmlTooLarge,
                            });
                        }
                        crate::service::history::AttachmentReadOutcome::Binary { .. } => {
                            unreachable!("raw attachment read does not emit Binary")
                        }
                        crate::service::history::AttachmentReadOutcome::Ready {
                            record,
                            bytes,
                            ..
                        } => (record, bytes),
                    };
                    let total = record.payload.bytes;
                    let version = record.payload.digest;
                    let parsed = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                        Ok(maka_docx_preview::parse_docx(
                            std::io::Cursor::new(bytes),
                            &cancel,
                        ))
                    })
                    .await?;
                    owner.scoped_session(&scope, &input.session_id).await?;
                    return Ok(match parsed {
                        Ok(doc) => DocxPreviewResult::Ready {
                            range_version: version.clone(),
                            version,
                            bytes: total,
                            markdown: doc.markdown,
                            title: doc.title,
                            author: doc.author,
                            paragraph_count: doc.paragraph_count,
                            word_count: doc.word_count,
                            truncated: doc.truncated,
                        },
                        Err(maka_docx_preview::DocxParseError::Encrypted) => {
                            DocxPreviewResult::Encrypted { bytes: total }
                        }
                        Err(maka_docx_preview::DocxParseError::Invalid(reason)) => {
                            DocxPreviewResult::Invalid {
                                bytes: total,
                                reason: map_docx_invalid_reason(reason),
                            }
                        }
                        Err(maka_docx_preview::DocxParseError::Cancelled) => {
                            return Err("agent_files_cancelled".into());
                        }
                    });
                }
                let (original, directory) = owner
                    .file_directory(&input.session_id, None, &scope)
                    .await?;
                let sandbox = owner
                    .capture_sandbox(&original, scope.sandbox_floor())
                    .await?;
                let capture = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                    match &input.path {
                        FileReadTarget::Workspace(path) => {
                            let policy = read_policy(&sandbox)?;
                            directory.read_permitted_regular_file(
                                path,
                                policy.as_ref(),
                                &cancel,
                                |file, bytes| read_disk_docx(file, bytes, &cancel),
                            )
                        }
                        FileReadTarget::External { absolute } => {
                            require_local_preview_workspace(&sandbox)?;
                            Directory::read_external_regular_file(
                                Path::new(absolute),
                                &cancel,
                                |file, bytes| read_disk_docx(file, bytes, &cancel),
                            )
                        }
                        FileReadTarget::Attachment { .. } => {
                            unreachable!("attachment docx read handled before workspace capture")
                        }
                    }
                    .map_err(file_failure)
                })
                .await;
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                Ok(match capture? {
                    RegularFileCapture::Ready(snapshot) => match snapshot.value {
                        Ok(DiskDocx { doc, digest }) => DocxPreviewResult::Ready {
                            version: format!(
                                "sha256:{}",
                                hex::encode(digest.chain_update(&snapshot.version).finalize())
                            ),
                            range_version: snapshot.version,
                            bytes: snapshot.bytes,
                            markdown: doc.markdown,
                            title: doc.title,
                            author: doc.author,
                            paragraph_count: doc.paragraph_count,
                            word_count: doc.word_count,
                            truncated: doc.truncated,
                        },
                        Err(maka_docx_preview::DocxParseError::Encrypted) => {
                            DocxPreviewResult::Encrypted {
                                bytes: snapshot.bytes,
                            }
                        }
                        Err(maka_docx_preview::DocxParseError::Invalid(reason)) => {
                            DocxPreviewResult::Invalid {
                                bytes: snapshot.bytes,
                                reason: map_docx_invalid_reason(reason),
                            }
                        }
                        Err(maka_docx_preview::DocxParseError::Cancelled) => {
                            return Err("agent_files_cancelled".into());
                        }
                    },
                    RegularFileCapture::Absent => DocxPreviewResult::Absent,
                    RegularFileCapture::Changed => DocxPreviewResult::Changed,
                    RegularFileCapture::Unsupported { file_kind } => {
                        DocxPreviewResult::Unsupported { file_kind }
                    }
                })
            })
        })
        .await
    }

    pub async fn preview_spreadsheet(
        self: &Arc<Self>,
        input: SpreadsheetPreviewRead,
        scope: &Scope,
    ) -> Result<SpreadsheetPreviewResult, String> {
        require_user_file_client(&scope.identity)?;
        if input.row_limit == 0
            || input.row_limit > MAX_SPREADSHEET_PAGE_ROWS
            || input.row_offset > MAX_SPREADSHEET_ROWS
        {
            return Err("agent_files_invalid_range".into());
        }
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let options = SpreadsheetReadOptions {
                    sheet: input.sheet,
                    row_offset: input.row_offset,
                    row_limit: input.row_limit,
                    expected_version: input.expected_version,
                };
                if let FileReadTarget::Attachment { attachment } = &input.path {
                    let (record, bytes) = match crate::service::history::read_attachment_bytes(
                        &owner,
                        &scope,
                        &input.session_id,
                        attachment,
                        options.expected_version.as_deref(),
                        crate::service::history::AttachmentReadMode::Raw {
                            max_bytes: maka_fs_tools::files::MAX_SPREADSHEET_FILE_BYTES,
                        },
                        &owner.stop,
                    )
                    .await?
                    {
                        crate::service::history::AttachmentReadOutcome::Absent => {
                            return Ok(SpreadsheetPreviewResult::Absent);
                        }
                        crate::service::history::AttachmentReadOutcome::VersionMismatch {
                            current_version,
                            total_bytes,
                        } => {
                            return Ok(SpreadsheetPreviewResult::VersionMismatch {
                                current_version,
                                total_bytes,
                            });
                        }
                        crate::service::history::AttachmentReadOutcome::TooLarge {
                            total_bytes,
                        } => {
                            return Ok(SpreadsheetPreviewResult::TooLarge {
                                bytes: total_bytes,
                                max_bytes: maka_fs_tools::files::MAX_SPREADSHEET_FILE_BYTES,
                            });
                        }
                        crate::service::history::AttachmentReadOutcome::Binary { .. } => {
                            unreachable!("raw attachment read does not emit Binary")
                        }
                        crate::service::history::AttachmentReadOutcome::Ready {
                            record,
                            bytes,
                            ..
                        } => (record, bytes),
                    };
                    let version = record.payload.digest;
                    let extension = std::path::Path::new(&record.artifact.name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(str::to_ascii_lowercase);
                    let capture = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                        Directory::preview_spreadsheet_bytes(
                            &bytes,
                            extension.as_deref(),
                            &version,
                            &options,
                            &cancel,
                        )
                        .map_err(file_failure)
                    })
                    .await?;
                    owner.scoped_session(&scope, &input.session_id).await?;
                    return Ok(match capture {
                        SpreadsheetCapture::Ready(preview) => SpreadsheetPreviewResult::Ready {
                            version: preview.version,
                            file_bytes: preview.file_bytes,
                            sheets: preview.sheets,
                            total_sheets: preview.total_sheets,
                            sheets_truncated: preview.sheets_truncated,
                            active_sheet: preview.active_sheet,
                            active_sheet_index: preview.active_sheet_index,
                            headers: preview.headers,
                            rows: preview.rows,
                            row_offset: preview.row_offset,
                            total_rows: preview.total_rows,
                            total_cols: preview.total_cols,
                            rows_truncated: preview.rows_truncated,
                            cols_truncated: preview.cols_truncated,
                            omitted_rows: preview.omitted_rows,
                            omitted_cols: preview.omitted_cols,
                            cells_truncated: preview.cells_truncated,
                        },
                        SpreadsheetCapture::VersionMismatch {
                            current_version,
                            total_bytes,
                        } => SpreadsheetPreviewResult::VersionMismatch {
                            current_version,
                            total_bytes,
                        },
                        SpreadsheetCapture::TooLarge { bytes, max_bytes } => {
                            SpreadsheetPreviewResult::TooLarge { bytes, max_bytes }
                        }
                        SpreadsheetCapture::Invalid { reason, bytes } => {
                            SpreadsheetPreviewResult::Invalid { reason, bytes }
                        }
                        SpreadsheetCapture::Absent => SpreadsheetPreviewResult::Absent,
                        SpreadsheetCapture::Unsupported { file_kind } => {
                            SpreadsheetPreviewResult::Unsupported { file_kind }
                        }
                    });
                }
                let (original, directory) = owner
                    .file_directory(&input.session_id, None, &scope)
                    .await?;
                let sandbox = owner
                    .capture_sandbox(&original, scope.sandbox_floor())
                    .await?;
                let capture = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                    match &input.path {
                        FileReadTarget::Workspace(path) => {
                            let policy = read_policy(&sandbox)?;
                            directory.preview_permitted_spreadsheet(
                                path,
                                &options,
                                policy.as_ref(),
                                &cancel,
                            )
                        }
                        FileReadTarget::External { absolute } => {
                            require_local_preview_workspace(&sandbox)?;
                            Directory::preview_external_spreadsheet(
                                Path::new(absolute),
                                &options,
                                &cancel,
                            )
                        }
                        FileReadTarget::Attachment { .. } => {
                            unreachable!(
                                "attachment spreadsheet read handled before workspace capture"
                            )
                        }
                    }
                    .map_err(file_failure)
                })
                .await;
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                Ok(match capture? {
                    SpreadsheetCapture::Ready(preview) => SpreadsheetPreviewResult::Ready {
                        version: preview.version,
                        file_bytes: preview.file_bytes,
                        sheets: preview.sheets,
                        total_sheets: preview.total_sheets,
                        sheets_truncated: preview.sheets_truncated,
                        active_sheet: preview.active_sheet,
                        active_sheet_index: preview.active_sheet_index,
                        headers: preview.headers,
                        rows: preview.rows,
                        row_offset: preview.row_offset,
                        total_rows: preview.total_rows,
                        total_cols: preview.total_cols,
                        rows_truncated: preview.rows_truncated,
                        cols_truncated: preview.cols_truncated,
                        omitted_rows: preview.omitted_rows,
                        omitted_cols: preview.omitted_cols,
                        cells_truncated: preview.cells_truncated,
                    },
                    SpreadsheetCapture::VersionMismatch {
                        current_version,
                        total_bytes,
                    } => SpreadsheetPreviewResult::VersionMismatch {
                        current_version,
                        total_bytes,
                    },
                    SpreadsheetCapture::TooLarge { bytes, max_bytes } => {
                        SpreadsheetPreviewResult::TooLarge { bytes, max_bytes }
                    }
                    SpreadsheetCapture::Invalid { reason, bytes } => {
                        SpreadsheetPreviewResult::Invalid { reason, bytes }
                    }
                    SpreadsheetCapture::Absent => SpreadsheetPreviewResult::Absent,
                    SpreadsheetCapture::Unsupported { file_kind } => {
                        SpreadsheetPreviewResult::Unsupported { file_kind }
                    }
                })
            })
        })
        .await
    }

    pub(super) async fn emit_file_part(
        &self,
        part: FileReadPart,
        context: &Context,
    ) -> Result<(), String> {
        if context.scope().cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_files_cancelled".into());
        }
        let value = serde_json::to_value(part).map_err(|_| "agent_files_output_unavailable")?;
        maka_plugin_core::json::exact_numbers(&value)
            .map_err(|_| "agent_files_output_unavailable")?;
        tokio::select! {
            biased;
            _ = context.scope().cancellation.cancelled() => Err("agent_files_cancelled".into()),
            _ = self.stop.cancelled() => Err("agent_files_cancelled".into()),
            result = context.emit(value) => result,
        }
    }

    pub async fn list_files(
        self: &Arc<Self>,
        input: FileListRead,
        scope: &Scope,
    ) -> Result<FilePage, String> {
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let (original, directory) = owner
                    .file_directory(&input.session_id, input.path, &scope)
                    .await?;
                let result = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                    directory
                        .list(input.after.as_ref(), &cancel)
                        .map_err(file_failure)
                })
                .await;
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                result
            })
        })
        .await
    }

    fn effective_preview_policy(
        &self,
        sandbox: &maka_sandbox::Sandbox,
    ) -> Result<maka_sandbox::filesystem::Compiled, String> {
        let effective = match sandbox {
            maka_sandbox::Sandbox::Managed { .. } => sandbox
                .intersect(&self.private_path_protection)
                .map_err(|e| e.to_string())?,
            maka_sandbox::Sandbox::Disabled => self.private_path_protection.clone(),
            maka_sandbox::Sandbox::External { .. } => {
                return Err("File preview requires a local workspace.".into());
            }
        };
        match effective {
            maka_sandbox::Sandbox::Managed { filesystem, .. } => {
                filesystem.compile().map_err(|e| e.to_string())
            }
            _ => Err("File preview requires a local workspace.".into()),
        }
    }

    pub async fn list_directory(
        self: &Arc<Self>,
        input: DirectoryListRead,
        scope: &Scope,
    ) -> Result<DirectoryListPage, String> {
        require_user_file_client(&scope.identity)?;
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                let (original, result) = match input.path {
                    None => {
                        let (original, directory) = owner
                            .file_directory(&input.session_id, None, &scope)
                            .await?;
                        let sandbox = owner
                            .capture_sandbox(&original, scope.sandbox_floor())
                            .await?;
                        let policy = owner.effective_preview_policy(&sandbox)?;
                        let after = input.after;
                        let result = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                            directory
                                .list_permitted(after.as_ref(), Some(&policy), &cancel)
                                .map_err(file_failure)
                        })
                        .await;
                        (original, result)
                    }
                    Some(FileReadPath::Workspace(path)) => {
                        let (original, directory) = owner
                            .file_directory(&input.session_id, Some(path), &scope)
                            .await?;
                        let sandbox = owner
                            .capture_sandbox(&original, scope.sandbox_floor())
                            .await?;
                        let policy = owner.effective_preview_policy(&sandbox)?;
                        let after = input.after;
                        let result = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                            directory
                                .list_permitted(after.as_ref(), Some(&policy), &cancel)
                                .map_err(file_failure)
                        })
                        .await;
                        (original, result)
                    }
                    Some(FileReadPath::External { absolute }) => {
                        let (original, directory) = owner
                            .file_directory(&input.session_id, None, &scope)
                            .await?;
                        let sandbox = owner
                            .capture_sandbox(&original, scope.sandbox_floor())
                            .await?;
                        let policy = owner.effective_preview_policy(&sandbox)?;
                        let excluded = owner.private_exclusions()?;
                        let root = owner
                            .store
                            .owned_root()
                            .map_err(|_| "agent_root_unavailable")?;
                        let control = root.control_directory().to_owned();
                        let allowed_root = original
                            .workspace
                            .worktree
                            .as_ref()
                            .map(|_| directory.root_path().to_path_buf());
                        let after = input.after;
                        let result = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                            let target_path = Path::new(&absolute);
                            if target_path.is_absolute() {
                                if let Ok((captured_path, _, captured_id)) =
                                    maka_fs_tools::directory::capture_directory(target_path)
                                {
                                    let same_root = &captured_id == directory.directory_identity()
                                        || maka_sandbox::policy_path_from_resolved(&captured_path)
                                            .ok()
                                            .zip(
                                                maka_sandbox::policy_path_from_resolved(
                                                    directory.root_path(),
                                                )
                                                .ok(),
                                            )
                                            .is_some_and(|(a, b)| a == b);
                                    if same_root {
                                        return directory
                                            .list_permitted(after.as_ref(), Some(&policy), &cancel)
                                            .map_err(file_failure);
                                    }
                                }
                            }
                            Directory::list_external_directory(
                                target_path,
                                after.as_ref(),
                                Some(&policy),
                                &excluded,
                                allowed_root.as_deref(),
                                &control,
                                &cancel,
                            )
                            .map_err(file_failure)
                        })
                        .await;
                        (original, result)
                    }
                };
                owner
                    .check_file_session(&input.session_id, &original, &scope)
                    .await?;
                result
            })
        })
        .await
    }
    pub async fn file_candidates(
        self: &Arc<Self>,
        input: FileCandidatesRead,
        context: Context,
    ) -> Result<Value, String> {
        let scope = context.scope().clone();
        self.resource_work(&scope, move |owner, scope| {
            Box::pin(async move {
                // A typed path completes like a shell: within that directory only.
                let typed = input.directory.is_some();
                let (original, directory) = match input.directory {
                    Some(home) if home.is_home() => {
                        let home_dir = owner.home.clone().ok_or("agent_files_invalid_path")?;
                        let (original, root) =
                            owner.candidate_directory(&input.target, None, &scope).await?;
                        let child = {
                            let root = root.clone();
                            worktrees::blocking(&scope, &owner.stop, move |_| {
                                root.home_path(&home, &home_dir).map_err(file_failure)
                            })
                            .await?
                        };
                        match child {
                            None => (original, root),
                            Some(path) => {
                                owner
                                    .candidate_directory(&input.target, Some(path), &scope)
                                    .await?
                            }
                        }
                    }
                    path => {
                        owner
                            .candidate_directory(&input.target, path, &scope)
                            .await?
                    }
                };
                // One batch can wait for the emitter; its consumer's backpressure
                // stops the filesystem producer without capping the result set.
                let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
                let directories_only = input.directories_only.unwrap_or(false);
                let scan = worktrees::blocking(&scope, &owner.stop, move |cancel| {
                    let mut entries = Vec::new();
                    let mut bytes = 0;
                    let emit = |entry| {
                        bytes += serde_json::to_vec(&entry).map_err(io::Error::other)?.len();
                        entries.push(entry);
                        if bytes >= FILE_STREAM_BYTES {
                            sender
                                .blocking_send(FileCandidates {
                                    entries: std::mem::take(&mut entries),
                                })
                                .map_err(|_| io::Error::other("files_cancelled"))?;
                            bytes = 0;
                        }
                        Ok(())
                    };
                    if typed {
                        directory.child_candidates(&input.query, directories_only, &cancel, emit)
                    } else if directories_only {
                        directory.directory_candidates(&input.query, &cancel, emit)
                    } else {
                        directory.candidates(&input.query, &cancel, emit)
                    }
                    .map_err(file_failure)?;
                    if !entries.is_empty() {
                        sender
                            .blocking_send(FileCandidates { entries })
                            .map_err(|_| "agent_files_cancelled".to_owned())?;
                    }
                    Ok(())
                });
                tokio::pin!(scan);
                let mut completed = None;
                let emitted = loop {
                    let batch = tokio::select! {
                        biased;
                        _ = scope.cancellation.cancelled() => break Err("agent_files_cancelled".to_owned()),
                        _ = owner.stop.cancelled() => break Err("agent_files_cancelled".to_owned()),
                        result = &mut scan, if completed.is_none() => {
                            let failed = result.is_err();
                            completed = Some(result);
                            if failed { break Ok(()); }
                            continue;
                        },
                        batch = receiver.recv() => batch,
                    };
                    let Some(batch) = batch else { break Ok(()) };
                    let value = match serde_json::to_value(batch) {
                        Ok(value) => value,
                        Err(_) => break Err("agent_files_output_unavailable".to_owned()),
                    };
                    let result = tokio::select! {
                        biased;
                        _ = scope.cancellation.cancelled() => Err("agent_files_cancelled".to_owned()),
                        _ = owner.stop.cancelled() => Err("agent_files_cancelled".to_owned()),
                        result = context.emit(value) => result,
                    };
                    if result.is_err() { break result; }
                };
                // Release a producer blocked in blocking_send before waiting for
                // physical worker settlement, including cancellation and errors.
                drop(receiver);
                let scanned = match completed {
                    Some(result) => result,
                    None => scan.await,
                };
                emitted?;
                scanned?;
                owner
                    .check_candidate_context(&input.target, &original, &scope)
                    .await?;
                Ok(Value::Null)
            })
        })
        .await
    }

    async fn candidate_directory(
        &self,
        target: &CompletionTarget,
        path: Option<WorkspacePath>,
        scope: &Scope,
    ) -> Result<(CandidateContext, Arc<Directory>), String> {
        match target {
            CompletionTarget::Session { session_id } => {
                self.scoped_session(scope, session_id).await?;
                let (original, directory) = self.file_directory(session_id, path, scope).await?;
                Ok((CandidateContext::Session(Box::new(original)), directory))
            }
            CompletionTarget::Draft { workspace } => {
                if let Some(path) = &path {
                    path.validate().map_err(|_| "agent_files_invalid_path")?;
                }
                let original = self
                    .draft_completion_workspace(workspace.as_ref(), scope)
                    .await?
                    .ok_or("agent_completion_workspace_required")?;
                let root = self
                    .store
                    .owned_root()
                    .map_err(|_| "agent_root_unavailable")?;
                let private = root.canonical_path().to_owned();
                let control = root.control_directory().to_owned();
                let selected = original.clone();
                let directory = worktrees::blocking(scope, &self.stop, move |cancel| {
                    Directory::open(
                        Path::new(selected.path()),
                        selected.directory_identity(),
                        &private,
                        &control,
                        selected.worktree(),
                        path.as_ref(),
                        &cancel,
                    )
                    .map(Arc::new)
                    .map_err(file_failure)
                })
                .await?;
                self.check_candidate_context(
                    target,
                    &CandidateContext::Draft(original.clone()),
                    scope,
                )
                .await?;
                Ok((CandidateContext::Draft(original), directory))
            }
        }
    }

    async fn check_candidate_context(
        &self,
        target: &CompletionTarget,
        original: &CandidateContext,
        scope: &Scope,
    ) -> Result<(), String> {
        match (target, original) {
            (CompletionTarget::Session { session_id }, CandidateContext::Session(original)) => {
                self.check_file_session(session_id, original, scope).await
            }
            (CompletionTarget::Draft { workspace }, CandidateContext::Draft(original)) => {
                if self
                    .draft_completion_workspace(workspace.as_ref(), scope)
                    .await?
                    .as_ref()
                    != Some(original)
                {
                    return Err("agent_files_changed".into());
                }
                Ok(())
            }
            _ => unreachable!("candidate capture belongs to its target"),
        }
    }

    pub async fn watch_files(
        self: &Arc<Self>,
        input: FileWatch,
        context: Context,
    ) -> Result<Value, String> {
        let scope = context.scope().clone();
        self.resource_work(&scope, move |owner, scope| {
            Box::pin(async move {
                let (original, directory) = owner
                    .file_directory(&input.session_id, input.path, &scope)
                    .await?;
                let capture = directory.clone();
                let mut watch = worktrees::blocking(&scope, &owner.stop, move |_| {
                    capture.watch().map_err(file_failure)
                })
                .await?;
                let result = owner
                    .observe_files(
                        &input.session_id,
                        &original,
                        &directory,
                        &mut watch,
                        &context,
                    )
                    .await;
                // Never abandon cleanup when the observer or Owner stops. On
                // supported backends this waits for normal watch/callback
                // quiescence; it does not claim a portable native thread join.
                watch.close().await.map_err(file_failure)?;
                result
            })
        })
        .await
    }

    pub(super) async fn file_directory(
        &self,
        session: &str,
        path: Option<WorkspacePath>,
        scope: &Scope,
    ) -> Result<(ResolvedConfiguration, Arc<Directory>), String> {
        if let Some(path) = &path {
            path.validate().map_err(|_| "agent_files_invalid_path")?;
        }
        let original = self.scoped_session(scope, session).await?.configuration;
        self.check_file_session(session, &original, scope).await?;
        let root = self
            .store
            .owned_root()
            .map_err(|_| "agent_root_unavailable")?;
        let private = root.canonical_path().to_owned();
        let control = root.control_directory().to_owned();
        let (resolved_path, _, observed) =
            workspace::open_workspace_observation(&original.workspace, &self.managed_worktrees)
                .await?;
        let selected = original.workspace.clone();
        let directory = worktrees::blocking(scope, &self.stop, move |cancel| {
            Directory::open(
                &resolved_path,
                &observed,
                &private,
                &control,
                selected.worktree.as_deref(),
                path.as_ref(),
                &cancel,
            )
            .map(Arc::new)
            .map_err(file_failure)
        })
        .await?;
        self.check_file_session(session, &original, scope).await?;
        Ok((original, directory))
    }

    pub(super) async fn check_file_session(
        &self,
        session: &str,
        original: &ResolvedConfiguration,
        scope: &Scope,
    ) -> Result<(), String> {
        if scope.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_files_cancelled".into());
        }
        workspace::validate(&original.workspace, &self.managed_worktrees).await?;
        let current = self.session(session).await?.configuration;
        if current.workspace != original.workspace
            || current.permission_basis() != original.permission_basis()
        {
            return Err("agent_files_changed".into());
        }
        if scope.cancellation.is_cancelled() || self.stop.is_cancelled() {
            return Err("agent_files_cancelled".into());
        }
        Ok(())
    }

    async fn observe_files(
        &self,
        session: &str,
        original: &ResolvedConfiguration,
        directory: &Arc<Directory>,
        watch: &mut Watch,
        context: &Context,
    ) -> Result<Value, String> {
        #[cfg(target_os = "macos")]
        let mut snapshot = None;
        let result = async {
            // Subscribe before revalidating the captured Session. Earlier changes
            // are caught by the read; later changes remain pending on this receiver.
            let mut commits = self.store.session(session).await.map_err(|error| error.to_string())?.subscribe_commits().map_err(|error| error.to_string())?;
            commits.borrow_and_update();
            let native_hints = true;
            #[cfg(target_os = "macos")]
            let mut next_scan;
            #[cfg(target_os = "macos")]
            {
                self.check_file_session(session, original, context.scope()).await?;
                let capture = directory.clone();
                let baseline = worktrees::blocking(context.scope(), &self.stop, move |cancel| {
                    let started = std::time::Instant::now();
                    let current = capture.snapshot(&cancel).map_err(file_failure)?;
                    Ok((current, started.elapsed()))
                }).await;
                let (current, elapsed) = match baseline {
                    Ok(value) => value,
                    Err(error) => {
                        self.check_file_session(session, original, context.scope()).await?;
                        if error == "agent_files_changed" {
                            return self.emit_file_change(FileChange::Unavailable {
                                reason: FileUnavailable::DirectoryChanged,
                            }, context).await;
                        }
                        return Err(error);
                    }
                };
                snapshot = Some(current);
                next_scan = next_file_scan(elapsed);
                self.check_file_session(session, original, context.scope()).await?;
            }
            let mut change = Some(FileChange::Ready {
                directory_identity: directory.directory_identity().clone(),
            });
            loop {
                let capture = directory.clone();
                let valid = worktrees::blocking(context.scope(), &self.stop, move |_| {
                    capture.validate().map_err(file_failure)
                })
                .await;
                self.check_file_session(session, original, context.scope())
                    .await?;
                match valid {
                    Ok(()) => {}
                    Err(error) if error == "agent_files_changed" => {
                        let terminal = FileChange::Unavailable {
                            reason: FileUnavailable::DirectoryChanged,
                        };
                        return self.emit_file_change(terminal, context).await;
                    }
                    Err(error) => return Err(error),
                }
                if let Some(change) = change {
                    self.emit_file_change(change, context).await?;
                }
                change = tokio::select! {
                    biased;
                    _ = context.scope().cancellation.cancelled() => return Err("agent_files_cancelled".into()),
                    _ = self.stop.cancelled() => return Err("agent_files_cancelled".into()),
                    // A due scan precedes advisory/commit traffic. Non-macOS has no
                    // snapshot or timer; this permanently pending branch is inert.
                    _ = async {
                        #[cfg(target_os = "macos")]
                        tokio::time::sleep_until(next_scan).await;
                        #[cfg(not(target_os = "macos"))]
                        std::future::pending::<()>().await;
                    } => {
                        #[cfg(target_os = "macos")]
                        {
                            self.check_file_session(session, original, context.scope()).await?;
                            let capture = directory.clone();
                            let previous = snapshot.take().expect("baseline snapshot");
                            let current = worktrees::blocking(context.scope(), &self.stop, move |cancel| {
                                let started = std::time::Instant::now();
                                let current = capture.snapshot(&cancel).map_err(file_failure)?;
                                let changed = previous != current;
                                drop(previous);
                                Ok((current, changed, started.elapsed()))
                            }).await;
                            let changed = match current {
                                Ok((current, changed, elapsed)) => {
                                    snapshot = Some(current);
                                    next_scan = next_file_scan(elapsed);
                                    Ok(changed)
                                }
                                Err(error) => Err(error),
                            };
                            self.check_file_session(session, original, context.scope()).await?;
                            match changed {
                                Ok(changed) => changed.then_some(FileChange::Changed),
                                Err(error) if error == "agent_files_changed" => {
                                    return self.emit_file_change(FileChange::Unavailable {
                                        reason: FileUnavailable::DirectoryChanged,
                                    }, context).await;
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        #[cfg(not(target_os = "macos"))]
                        unreachable!("reconciliation is macOS only")
                    },
                    result = watch.changed(), if native_hints => {
                        // A native observation failure ends the stream. Reconnect
                        // starts with a fresh read, never an invented replay cursor.
                        result.map_err(file_failure)?;
                        Some(FileChange::Changed)
                    },
                    result = commits.changed() => {
                        result.map_err(|_| "agent_observation_closed")?;
                        commits.borrow_and_update();
                        None
                    },
                };
            }
        }.await;
        #[cfg(target_os = "macos")]
        if let Some(snapshot) = snapshot.take() {
            worktrees::blocking(context.scope(), &self.stop, move |_| {
                drop(snapshot);
                Ok(())
            })
            .await?;
        }
        result
    }

    async fn emit_file_change(
        &self,
        change: FileChange,
        context: &Context,
    ) -> Result<Value, String> {
        let value = serde_json::to_value(change).map_err(|_| "agent_files_output_unavailable")?;
        tokio::select! {
            biased;
            _ = context.scope().cancellation.cancelled() => Err("agent_files_cancelled".into()),
            _ = self.stop.cancelled() => Err("agent_files_cancelled".into()),
            result = context.emit(value.clone()) => {
                result?;
                Ok(value)
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn next_file_scan(elapsed: std::time::Duration) -> tokio::time::Instant {
    // Keep small active directories fresh. Large scans rest for nine times
    // their duration, targeting 10% scan duty per subscription rather than
    // consuming a core continuously; native hints remain active between scans.
    let pause = std::time::Duration::from_secs(1).max(elapsed.saturating_mul(9));
    tokio::time::Instant::now() + pause
}

pub(super) fn require_user_file_client(
    identity: &maka_capabilities::call::Identity,
) -> Result<(), String> {
    use maka_capabilities::call::Identity;
    match identity {
        // User-facing Workbench/Web clients reach the Host via Native or Remote transport.
        // Agent/background runs must use their sandboxed tools, never UI preview RPCs.
        Identity::Native | Identity::Remote { .. } => Ok(()),
        _ => Err("Only a user client may access file previews or reveal targets.".into()),
    }
}

fn require_local_preview_workspace(sandbox: &maka_sandbox::Sandbox) -> Result<(), String> {
    if matches!(sandbox, maka_sandbox::Sandbox::External { .. }) {
        return Err("File preview requires a local workspace.".into());
    }
    Ok(())
}

fn reveal_policy(
    sandbox: &maka_sandbox::Sandbox,
) -> Result<Option<maka_sandbox::filesystem::Compiled>, String> {
    if matches!(sandbox, maka_sandbox::Sandbox::External { .. }) {
        return Err("Revealing a file in the file manager requires a local workspace.".into());
    }
    read_policy(sandbox)
}

fn read_policy(
    sandbox: &maka_sandbox::Sandbox,
) -> Result<Option<maka_sandbox::filesystem::Compiled>, String> {
    match sandbox {
        maka_sandbox::Sandbox::Managed { filesystem, .. } => {
            filesystem.compile().map(Some).map_err(|e| e.to_string())
        }
        maka_sandbox::Sandbox::Disabled => Ok(None),
        maka_sandbox::Sandbox::External { .. } => {
            Err("File preview requires a local workspace.".into())
        }
    }
}

struct DiskDocx {
    doc: maka_docx_preview::ParsedDocx,
    digest: Sha256,
}

fn read_disk_docx(
    file: &mut (impl io::Read + io::Seek),
    bytes: u64,
    cancel: &AtomicBool,
) -> io::Result<Result<DiskDocx, maka_docx_preview::DocxParseError>> {
    let doc = match maka_docx_preview::parse_docx(&mut *file, cancel) {
        Ok(doc) => doc,
        Err(error) => return Ok(Err(error)),
    };
    file.rewind()?;
    let mut digest = Sha256::new();
    digest.update(bytes.to_le_bytes());
    let mut remaining = bytes;
    let mut buffer = [0; FILE_STREAM_BYTES];
    while remaining != 0 {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Err(maka_docx_preview::DocxParseError::Cancelled));
        }
        let count = remaining.min(buffer.len() as u64) as usize;
        match file.read_exact(&mut buffer[..count]) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(io::Error::other("files_changed"));
            }
            result => result?,
        }
        digest.update(&buffer[..count]);
        remaining -= count as u64;
    }
    // An in-place write can preserve metadata between ZIP extraction and the sequential read.
    let title = doc.title.as_deref().unwrap_or_default();
    digest.update((title.len() as u64).to_le_bytes());
    digest.update(title);
    digest.update(&doc.markdown);
    Ok(Ok(DiskDocx { doc, digest }))
}

// Only backend-owned static causes cross the service boundary. OS paths and
// arbitrary error Display strings never become a client error or log payload.
fn map_docx_invalid_reason(reason: maka_docx_preview::DocxInvalidReason) -> DocxInvalidReason {
    match reason {
        maka_docx_preview::DocxInvalidReason::CorruptArchive => DocxInvalidReason::CorruptArchive,
        maka_docx_preview::DocxInvalidReason::MissingDocument => DocxInvalidReason::MissingDocument,
        maka_docx_preview::DocxInvalidReason::MalformedXml => DocxInvalidReason::MalformedXml,
        maka_docx_preview::DocxInvalidReason::XmlTooLarge => DocxInvalidReason::XmlTooLarge,
    }
}

fn file_failure(error: io::Error) -> String {
    let cause = match error.to_string().as_str() {
        "files_invalid_path" => "agent_files_invalid_path",
        "files_invalid_cursor" => "agent_files_invalid_cursor",
        "files_invalid_range" => "agent_files_invalid_range",
        "files_private" => "agent_files_private",
        "files_permission_denied" => "agent_files_permission_denied",
        "files_not_found" => "agent_files_not_found",
        "files_not_directory" => "agent_files_not_directory",
        "files_changed" => "agent_files_changed",
        "files_cancelled" => "agent_files_cancelled",
        "files_watch_unavailable" => "agent_files_watch_unavailable",
        _ if error.kind() == io::ErrorKind::PermissionDenied => "agent_files_permission_denied",
        _ if error.kind() == io::ErrorKind::NotFound => "agent_files_not_found",
        _ if error.kind() == io::ErrorKind::NotADirectory => "agent_files_not_directory",
        _ => "agent_files_unavailable",
    };

    if cause != "agent_files_cancelled" {
        tracing::warn!(stage = "files_read", cause, io_kind = ?error.kind(),
            os_code = error.raw_os_error(), "Workspace file observation failed");
    }
    cause.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::durable::RunId;
    use maka_capabilities::call::Identity;
    use maka_event_log::{
        ROOT_MIGRATIONS,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{
        Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        operation::{OperationOutcome, OperationResult, Receipt},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    fn test_pkg(id: &str, declaration: Declaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": declaration,
        });
        let files = BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]);
        Package::new(files).expect("test package")
    }

    fn returned_result(
        reply: &maka_plugin_core::operation::OperationReply,
    ) -> Result<Value, String> {
        match &reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value.clone()),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(diagnostic.clone()),
            other => panic!("unexpected operation receipt: {other:?}"),
        }
    }

    struct FileRangeFixture {
        _dir: tempfile::TempDir,
        ws_dir: std::path::PathBuf,
        outside_dir: std::path::PathBuf,
        control_dir: std::path::PathBuf,
        state: maka_agent_state::Store,
        _host: Arc<Host>,
        services: NativeServices,
    }

    impl FileRangeFixture {
        async fn start() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let ws_dir = dir.path().join("ws");
            let outside_dir = dir.path().join("outside");
            std::fs::create_dir_all(&ws_dir).expect("create workspace");
            std::fs::create_dir_all(&outside_dir).expect("create outside dir");
            let root = Arc::new(
                RootOwner::create(
                    &dir.path().join("root"),
                    &RootNamespaces {
                        ownership: dir.path().join("ownership"),
                        control: dir.path().join("control"),
                    },
                )
                .expect("create root"),
            );

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let control_dir = root.control_directory().to_owned();
            let store = Arc::new(
                RootStore::open(root, &migrations)
                    .await
                    .expect("open store"),
            );
            let data = store.data_writer().expect("data writer");
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data.clone()).expect("driver domain"),
            )
            .expect("agent state");
            let test_state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).expect("driver domain"),
            )
            .expect("test agent state");

            let (tx, rx) = tokio::sync::oneshot::channel();
            let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));
            let mut native = NativeRegistry::default();
            crate::provide(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
                )),
                state,
                std::env::current_exe().expect("current exe"),
            )
            .expect("provide agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let tx = tx.clone();
                        Box::pin(async move {
                            if let Some(sender) = tx.lock().await.take() {
                                let _ = sender.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let agent_pkg = test_pkg(
                "test.agent",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            crate::EXPORT.into(),
                            Export {
                                contract: crate::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let gateway_pkg = test_pkg(
                "test.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.gateway".into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([(
                            "agent".into(),
                            Import {
                                contract: crate::contract(),
                                cardinality: Cardinality::One,
                            },
                        )]),
                        exports: BTreeMap::new(),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );

            let deployment = Uuid::new_v4();
            let gateway_key = Uuid::from_u128(1);
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": Uuid::from_u128(2),
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "permissions": {
                                            "access": "read_only",
                                            "requestPermissions": false
                                        },
                                        "tools": []
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{"kind": "instance", "path": ["agent"], "export": crate::EXPORT}]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");

            let configuration = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [gateway_key],
                        "import": "agent",
                        "grant": {
                            "methods": ["create", "uploadAttachment", "attachmentDescriptor", "send", "history", "readFile", "readFileRange", "readDocxPreview", "previewSpreadsheet", "saveFile", "resolveRevealTarget", "readRemoteImage"],
                            "recovery": false
                        }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");

            let host = Host::open_with_options(
                store.clone(),
                deployment,
                native,
                None,
                configuration,
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open host");

            let services = rx.await.expect("gateway services");
            Self {
                _dir: dir,
                ws_dir,
                outside_dir,
                control_dir,
                state: test_state,
                _host: host,
                services,
            }
        }

        fn native_req(&self) -> NativeRequest {
            self.services
                .request(Identity::Native, CancellationToken::new())
                .expect("native request")
        }

        fn remote_req(&self) -> NativeRequest {
            self.services
                .request(
                    Identity::Remote {
                        request_id: Uuid::new_v4(),
                    },
                    CancellationToken::new(),
                )
                .expect("remote request")
        }

        fn agent_req(&self, session_id: &str) -> NativeRequest {
            self.services
                .request(
                    Identity::Agent {
                        execution: ExecutionIdentity {
                            session_id: session_id.into(),
                            turn_id: "turn-1".into(),
                            run_id: RunId::new(),
                        },
                        operation_id: Some("op-1".into()),
                    },
                    CancellationToken::new(),
                )
                .expect("agent request")
        }

        async fn query(
            &self,
            req: &NativeRequest,
            method: &str,
            input: Value,
        ) -> Result<Value, String> {
            req.call("agent", 0, method.into(), input, Attachments::new())
                .map_err(|error| error.to_string())?
                .await
                .map_err(|error| error.to_string())
        }

        async fn read_file_parts(
            &self,
            req: &NativeRequest,
            input: Value,
        ) -> Result<Vec<Value>, String> {
            let mut sub = req
                .subscribe("agent", 0, "readFile".into(), input, Attachments::new())
                .map_err(|error| error.to_string())?
                .await
                .map_err(|error| error.to_string())?;
            let mut parts = Vec::new();
            while let Some(value) = sub.recv().await {
                if !value.is_null() {
                    parts.push(value);
                }
            }
            Ok(parts)
        }

        async fn upload_attachment(&self, session_id: &str, name: &str, bytes: &[u8]) -> String {
            let user = self.remote_req();
            let digest = maka_agent_facts::artifact::content_digest(bytes);
            let mut attachments = Attachments::new();
            attachments.insert(
                "file".into(),
                maka_capabilities::call::immutable_bytes(name.into(), bytes.to_vec()),
            );
            let reply = user
                .mutate(
                    "agent",
                    0,
                    "uploadAttachment".into(),
                    json!({
                        "sessionId": session_id,
                        "name": name,
                        "bytes": bytes.len(),
                        "digest": digest,
                    }),
                    Uuid::new_v4(),
                    json!({}),
                    attachments,
                )
                .expect("upload call")
                .await
                .expect("upload reply");
            let uploaded = returned_result(&reply).expect("uploaded attachment");
            assert_eq!(uploaded["kind"], "uploaded", "{uploaded}");
            uploaded["attachment"]["id"]
                .as_str()
                .expect("attachment id")
                .to_owned()
        }

        async fn mutate(
            &self,
            req: &NativeRequest,
            method: &str,
            input: Value,
        ) -> Result<Value, String> {
            let reply = req
                .mutate(
                    "agent",
                    0,
                    method.into(),
                    input,
                    Uuid::new_v4(),
                    json!({}),
                    Attachments::new(),
                )
                .map_err(|error| error.to_string())?
                .await
                .map_err(|error| error.to_string())?;
            returned_result(&reply)
        }

        async fn subscribe_error(
            &self,
            req: &NativeRequest,
            method: &str,
            input: Value,
        ) -> Result<Vec<Value>, String> {
            let mut sub = req
                .subscribe("agent", 0, method.into(), input, Attachments::new())
                .map_err(|error| error.to_string())?
                .await
                .map_err(|error| error.to_string())?;
            let mut parts = Vec::new();
            while let Some(value) = sub.recv().await {
                if !value.is_null() {
                    parts.push(value);
                }
            }
            sub.completion().await.result.map(|_| parts)
        }

        async fn create_session_record(&self, kind: Option<&str>) -> Value {
            let mut input = json!({
                "title": "file-range-test",
                "automaticTitle": false,
                "labels": [],
                "tools": [],
                "workspace": { "kind": "directory", "path": self.ws_dir.to_string_lossy() }
            });
            if let Some(kind) = kind {
                input["kind"] = json!(kind);
            }
            let created = self
                .mutate(&self.remote_req(), "create", input)
                .await
                .expect("created session");
            assert_eq!(created["kind"], "created", "{created}");
            created["session"].clone()
        }

        async fn create_session(&self) -> String {
            self.create_session_record(None).await["id"]
                .as_str()
                .expect("session id")
                .to_owned()
        }

        async fn create_room(&self) -> String {
            self.create_session_record(Some("room")).await["id"]
                .as_str()
                .expect("room id")
                .to_owned()
        }

        async fn admit_history_attachment(
            &self,
            session: &Value,
            artifact_id: &str,
            name: &str,
            mime_type: &str,
            bytes_len: u64,
        ) -> (u64, Value) {
            use maka_agent_facts::{
                attachment::{AttachmentKind, AttachmentRef, StorageRef},
                durable::{
                    BackendSpec, Budget, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Trigger,
                    UnixMillis,
                },
                execution::{CollaborationMode, ModelBinding},
                input::{DeliveredMessage, MessageInput, RunInput},
                language::Language,
                message::{MessageDisposition, Placement, RootSourceMessage},
            };
            use maka_agent_state::{Admission, ContentBlob};
            let session_id = session["id"].as_str().expect("session id").to_owned();
            let owner = RunOwner {
                deployment: session["dataSource"]["deployment"]
                    .as_str()
                    .expect("deployment")
                    .parse()
                    .expect("deployment uuid"),
                namespace: serde_json::from_value(session["dataSource"]["namespace"].clone())
                    .expect("namespace instance id"),
            };
            let mut content = MessageInput::from("attached document");
            content.attachments = Some(vec![AttachmentRef {
                kind: AttachmentKind::Other,
                name: name.to_owned(),
                mime_type: mime_type.to_owned(),
                bytes: bytes_len,
                storage_ref: StorageRef::SessionFile {
                    session_id: session_id.clone(),
                    relative_path: artifact_id.to_owned(),
                },
            }]);
            let msg_id = format!("hist-msg-{}", Uuid::new_v4());
            let source_msg = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: msg_id.clone(),
                    content: content.clone(),
                    submitted_content_digest: ContentBlob::json(&content)
                        .expect("digest blob")
                        .reference()
                        .digest
                        .clone(),
                    origin: None,
                },
                unprepared_content: content.clone(),
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::TurnStarted,
                submitted_intent: None,
                from_channel: false,
            };
            let dummy = ContentBlob::new(b"test".to_vec());
            let input = ContentBlob::json(&RunInput::Message {
                content,
                request_fingerprint: None,
                source_messages: vec![source_msg],
            })
            .expect("input blob");
            let spec = RunSpec {
                schema_version: SCHEMA_VERSION,
                session_id: session_id.clone(),
                owner: owner.clone(),
                turn_id: format!("turn-{}", Uuid::new_v4()),
                origin: RunOrigin::Local,
                trigger: Trigger::Message { message_id: msg_id },
                workspace: self.ws_dir.to_string_lossy().into_owned(),
                permission_basis: maka_sandbox::workspace::PermissionBasis {
                    boundary_revision: 1,
                    binding: maka_sandbox::workspace::BindingStamp {
                        id: Uuid::new_v4(),
                        permission_epoch: 1,
                    },
                },
                permission_ceiling: maka_sandbox::Permissions {
                    sandbox: maka_sandbox::Sandbox::Disabled,
                    approval: maka_sandbox::Approval::Never,
                },
                host_capabilities: Default::default(),
                network_approval_ceiling: None,
                filesystem_approval_ceiling: None,
                backend: BackendSpec::Model {
                    binding: ModelBinding {
                        host_root_id: None,
                        connection_id: "c1".into(),
                        connection_slug: "test".into(),
                        model: "test".into(),
                    },
                    descriptor: dummy.reference().clone(),
                },
                collaboration: CollaborationMode::Agent,
                language: Language::EN,
                tool_discovery: false,
                allowed_tools: None,
                mcp_revision: None,
                compaction_prompt: None,
                memory_projection: None,
                work_facts_delta: None,
                memory_admission: Default::default(),
                automatic_memory_epoch: None,
                system_prompt: dummy.reference().clone(),
                tool_selection: dummy.reference().clone(),
                input: input.reference().clone(),
                budget: Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                budget_basis: None,
            };
            self.state
                .admit(Admission::with_identity(
                    RunId::new(),
                    spec,
                    UnixMillis(100),
                    vec![dummy, input],
                ))
                .await
                .expect("admit history run");

            let page = self
                .query(
                    &self.remote_req(),
                    "history",
                    json!({
                        "sessionId": session_id,
                        "position": { "kind": "tail" },
                    }),
                )
                .await
                .expect("read history page");
            assert_eq!(page["kind"], "ready", "{page}");
            let through = page["through"].as_u64().expect("through");
            let position = page["chunks"][0]["position"].clone();
            (through, position)
        }
    }

    fn ws_path(rel: &str) -> Value {
        json!({ "bytesBase64": STANDARD.encode(rel.as_bytes()) })
    }

    #[tokio::test]
    async fn read_file_range_rpc_enforces_auth_bounds_routing_and_error_mapping() {
        let fx = FileRangeFixture::start().await;
        let session_id = fx.create_session().await;

        std::fs::write(fx.ws_dir.join("sample.pdf"), b"%PDF-1.7\nworkspace-body")
            .expect("write workspace pdf");
        let ext_pdf = fx.outside_dir.join("external.pdf");
        std::fs::write(&ext_pdf, b"%PDF-1.7\nexternal-body").expect("write external pdf");

        // Native user client reads workspace path through RPC routing.
        let ws_raw = fx
            .query(
                &fx.native_req(),
                "readFileRange",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("sample.pdf"),
                    "offset": 9,
                    "limit": 64,
                }),
            )
            .await
            .expect("native workspace read ok");
        let FileRangeResult::Ready {
            data_base64,
            offset,
            bytes_read,
            eof,
            mime_type,
            ..
        } = serde_json::from_value(ws_raw).expect("decode workspace result")
        else {
            panic!("expected Ready for workspace path");
        };
        assert_eq!(offset, 9);
        assert_eq!(bytes_read, 14);
        assert!(eof);
        assert_eq!(mime_type, "application/pdf");
        assert_eq!(STANDARD.decode(&data_base64).unwrap(), b"workspace-body");

        // Remote user client reads external Host-local path through RPC routing.
        let ext_raw = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": ext_pdf.to_string_lossy() },
                    "offset": 9,
                    "limit": 64,
                }),
            )
            .await
            .expect("remote external read ok");
        let FileRangeResult::Ready {
            data_base64,
            mime_type,
            eof,
            ..
        } = serde_json::from_value(ext_raw).expect("decode external result")
        else {
            panic!("expected Ready for external path");
        };
        assert_eq!(STANDARD.decode(&data_base64).unwrap(), b"external-body");
        assert_eq!(mime_type, "application/pdf");
        assert!(eof);

        // Agent identity must be rejected by require_user_file_client.
        let agent_err = fx
            .query(
                &fx.agent_req(&session_id),
                "readFileRange",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("sample.pdf"),
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .unwrap_err();
        assert!(
            agent_err.contains("user client"),
            "expected user client authorization failure, got: {agent_err}"
        );

        // Invalid limit (0, > MAX_RANGE_BYTES) and offset (> MAX_SAFE_JSON_OFFSET) are rejected.
        for (offset, limit) in [
            (0_u64, 0_u64),
            (0_u64, (MAX_RANGE_BYTES as u64) + 1),
            (MAX_SAFE_JSON_OFFSET + 1, 64_u64),
        ] {
            let res = fx
                .query(
                    &fx.remote_req(),
                    "readFileRange",
                    json!({
                        "sessionId": session_id,
                        "path": ws_path("sample.pdf"),
                        "offset": offset,
                        "limit": limit,
                    }),
                )
                .await;
            assert!(
                res.is_err(),
                "expected offset={offset} limit={limit} to fail"
            );
        }

        // Workspace traversal maps through file_failure to static agent_files_invalid_path cause.
        let traversal = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("../outside/external.pdf"),
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(traversal, "agent_files_invalid_path");
    }

    #[tokio::test]
    async fn read_file_and_range_support_session_attachments_with_strict_isolation() {
        let fx = FileRangeFixture::start().await;
        let session_a = fx.create_session().await;
        let session_b = fx.create_session().await;

        let md_bytes = b"# Quarterly Notes\nRevenue,Q1\nAlpha,42\n";
        let pdf_bytes = b"%PDF-1.7\n\x00binary-pdf-payload-for-range-reads";
        let md_id = fx.upload_attachment(&session_a, "notes.md", md_bytes).await;
        let pdf_id = fx
            .upload_attachment(&session_a, "spec.pdf", pdf_bytes)
            .await;

        let md_path = json!({ "attachment": { "kind": "uploaded", "id": md_id } });
        let pdf_path = json!({ "attachment": { "kind": "uploaded", "id": pdf_id } });

        // Text attachment streams Begin(text) + Chunk + End via readFile.
        let parts = fx
            .read_file_parts(
                &fx.remote_req(),
                json!({ "sessionId": session_a, "path": md_path }),
            )
            .await
            .expect("read text attachment");
        assert_eq!(parts[0]["kind"], "begin");
        assert_eq!(parts[0]["content"]["kind"], "text");
        assert_eq!(parts[0]["bytes"], md_bytes.len());
        let mut assembled = Vec::new();
        for part in &parts[1..parts.len() - 1] {
            assert_eq!(part["kind"], "chunk");
            assembled.extend(STANDARD.decode(part["data"].as_str().unwrap()).unwrap());
        }
        assert_eq!(assembled, md_bytes);
        assert_eq!(parts.last().unwrap()["kind"], "end");

        // Binary attachment short-circuits to FileReadPart::Binary in readFile.
        let pdf_parts = fx
            .read_file_parts(
                &fx.remote_req(),
                json!({ "sessionId": session_a, "path": pdf_path }),
            )
            .await
            .expect("read binary attachment");
        assert_eq!(pdf_parts.len(), 1);
        assert_eq!(pdf_parts[0]["kind"], "binary");
        assert_eq!(pdf_parts[0]["bytes"], pdf_bytes.len());

        // readFileRange paginates binary attachment bytes, checks version mismatch, and handles past-EOF.
        let first = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": pdf_path,
                    "offset": 0,
                    "limit": 10,
                }),
            )
            .await
            .expect("first range");
        assert_eq!(first["kind"], "ready");
        assert_eq!(first["bytesRead"], 10);
        assert_eq!(first["totalBytes"], pdf_bytes.len());
        assert_eq!(first["eof"], false);
        assert_eq!(
            STANDARD
                .decode(first["dataBase64"].as_str().unwrap())
                .unwrap(),
            &pdf_bytes[..10]
        );
        let version = first["version"].as_str().unwrap().to_owned();

        let tail = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": pdf_path,
                    "offset": 10,
                    "limit": 128,
                    "expectedVersion": version,
                }),
            )
            .await
            .expect("tail range");
        assert_eq!(tail["kind"], "ready");
        assert_eq!(tail["eof"], true);
        assert_eq!(
            STANDARD
                .decode(tail["dataBase64"].as_str().unwrap())
                .unwrap(),
            &pdf_bytes[10..]
        );

        let past_eof = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": pdf_path,
                    "offset": pdf_bytes.len() + 64,
                    "limit": 32,
                }),
            )
            .await
            .expect("past eof range");
        assert_eq!(past_eof["kind"], "ready");
        assert_eq!(past_eof["bytesRead"], 0);
        assert_eq!(past_eof["eof"], true);

        let stale = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": pdf_path,
                    "offset": 0,
                    "limit": 10,
                    "expectedVersion": format!("sha256:{}", "0".repeat(64)),
                }),
            )
            .await
            .expect("version mismatch");
        assert_eq!(stale["kind"], "version_mismatch");

        // Cross-session access must never read another session's attachment.
        let cross_session = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_b,
                    "path": pdf_path,
                    "offset": 0,
                    "limit": 10,
                }),
            )
            .await
            .expect("cross-session query");
        assert_eq!(cross_session["kind"], "absent");

        // Agent identities remain blocked from user file preview RPCs.
        let denied = fx
            .query(
                &fx.agent_req(&session_a),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": pdf_path,
                    "offset": 0,
                    "limit": 10,
                }),
            )
            .await
            .unwrap_err();
        assert!(denied.contains("user client"), "unexpected error: {denied}");
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFF_u32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            let crc = crc32(data);
            let len = data.len() as u32;
            out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_len = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    #[tokio::test]
    async fn disk_docx_version_detects_in_place_overwrites_with_unchanged_range_hints() {
        let fx = FileRangeFixture::start().await;
        let session_id = fx.create_session().await;
        let request = fx.native_req();
        let docx = |days: u32| {
            let xml = format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>within {days} days</w:t></w:r></w:p></w:body></w:document>"#
            );
            build_stored_zip(&[("word/document.xml", xml.as_bytes())])
        };
        let before = docx(30);
        let after = docx(60);
        assert_eq!(before.len(), after.len());
        let workspace = fx.ws_dir.join("terms.docx");
        let external = fx.outside_dir.join("terms.docx");
        for (file, path) in [
            (&workspace, ws_path("terms.docx")),
            (&external, json!({ "absolute": external })),
        ] {
            let preview = async || {
                let input = json!({ "sessionId": session_id, "path": path });
                let result = fx.query(&request, "readDocxPreview", input).await.unwrap();
                assert_eq!(result["kind"], "ready", "{result}");
                result
            };
            let range = async || {
                let input =
                    json!({ "sessionId": session_id, "path": path, "offset": 0, "limit": 1 });
                let result = fx.query(&request, "readFileRange", input).await.unwrap();
                assert_eq!(result["kind"], "ready", "{result}");
                result
            };
            std::fs::write(file, &before).unwrap();
            let modified = std::fs::metadata(file).unwrap().modified().unwrap();
            let initial = preview().await;
            let hint = range().await;
            assert_eq!(initial["rangeVersion"], hint["version"]);
            assert_eq!(
                initial["markdown"].as_str().unwrap().trim(),
                "within 30 days"
            );
            assert_eq!(preview().await["version"], initial["version"]);

            std::fs::write(file, &after).unwrap();
            std::fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            assert_eq!(range().await, hint);
            let replaced = preview().await;
            assert_eq!(replaced["rangeVersion"], hint["version"]);
            assert_eq!(
                replaced["markdown"].as_str().unwrap().trim(),
                "within 60 days"
            );
            assert_ne!(replaced["version"], initial["version"], "{file:?}");
        }
    }

    #[tokio::test]
    async fn read_docx_preview_rpc_enforces_auth_routing_and_error_mapping() {
        let fx = FileRangeFixture::start().await;
        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:r><w:t>Design Spec</w:t></w:r></w:p>
    <w:p><w:r><w:t>Hello Maka Stage</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let docx_bytes = build_stored_zip(&[("word/document.xml", doc_xml)]);
        std::fs::write(fx.ws_dir.join("spec.docx"), &docx_bytes).expect("write workspace docx");
        let ext_docx = fx.outside_dir.join("external.docx");
        std::fs::write(&ext_docx, &docx_bytes).expect("write external docx");
        let corrupt_docx = fx.ws_dir.join("corrupt.docx");
        std::fs::write(&corrupt_docx, b"not a zip").expect("write corrupt docx");

        let session_id = fx.create_session().await;

        let ws_raw = fx
            .query(
                &fx.native_req(),
                "readDocxPreview",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("spec.docx"),
                }),
            )
            .await
            .expect("native workspace readDocxPreview");
        let ws_res: DocxPreviewResult = serde_json::from_value(ws_raw).expect("decode result");
        match ws_res {
            DocxPreviewResult::Ready {
                markdown,
                paragraph_count,
                word_count,
                truncated,
                ..
            } => {
                assert!(markdown.contains("# Design Spec"));
                assert!(markdown.contains("Hello Maka Stage"));
                assert_eq!(paragraph_count, 2);
                assert_eq!(word_count, 5);
                assert!(!truncated);
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        let ext_raw = fx
            .query(
                &fx.remote_req(),
                "readDocxPreview",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": ext_docx.to_string_lossy() },
                }),
            )
            .await
            .expect("remote external readDocxPreview");
        let ext_res: DocxPreviewResult = serde_json::from_value(ext_raw).expect("decode result");
        assert!(matches!(ext_res, DocxPreviewResult::Ready { .. }));

        let corrupt_raw = fx
            .query(
                &fx.native_req(),
                "readDocxPreview",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("corrupt.docx"),
                }),
            )
            .await
            .expect("corrupt readDocxPreview");
        let corrupt_res: DocxPreviewResult =
            serde_json::from_value(corrupt_raw).expect("decode result");
        assert!(matches!(
            corrupt_res,
            DocxPreviewResult::Invalid {
                reason: DocxInvalidReason::CorruptArchive,
                ..
            }
        ));

        let agent_err = fx
            .query(
                &fx.agent_req(&session_id),
                "readDocxPreview",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("spec.docx"),
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(
            agent_err,
            "Only a user client may access file previews or reveal targets."
        );

        let traversal = fx
            .query(
                &fx.remote_req(),
                "readDocxPreview",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("../outside/external.docx"),
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(traversal, "agent_files_invalid_path");
    }

    #[tokio::test]
    async fn preview_spreadsheet_rpc_enforces_auth_bounds_and_routing() {
        let fx = FileRangeFixture::start().await;
        let session_id = fx.create_session().await;

        let corrupted_ws = fx.ws_dir.join("broken.xlsx");
        std::fs::write(&corrupted_ws, b"not-a-valid-xlsx").expect("write broken xlsx");
        let corrupted_ext = fx.outside_dir.join("ext_broken.xlsx");
        std::fs::write(&corrupted_ext, b"not-a-valid-xlsx").expect("write ext broken xlsx");

        let ws_raw = fx
            .query(
                &fx.native_req(),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("broken.xlsx"),
                    "rowOffset": 0,
                    "rowLimit": 100,
                }),
            )
            .await
            .expect("workspace previewSpreadsheet ok");
        assert!(matches!(
            serde_json::from_value::<SpreadsheetPreviewResult>(ws_raw).expect("decode result"),
            SpreadsheetPreviewResult::Invalid {
                reason: SpreadsheetInvalidReason::Corrupted,
                bytes: 16
            }
        ));

        let ext_raw = fx
            .query(
                &fx.remote_req(),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": corrupted_ext.to_string_lossy() },
                }),
            )
            .await
            .expect("external previewSpreadsheet ok");
        assert!(matches!(
            serde_json::from_value::<SpreadsheetPreviewResult>(ext_raw).expect("decode ext result"),
            SpreadsheetPreviewResult::Invalid {
                reason: SpreadsheetInvalidReason::Corrupted,
                bytes: 16
            }
        ));

        let agent_err = fx
            .query(
                &fx.agent_req(&session_id),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("broken.xlsx"),
                }),
            )
            .await
            .unwrap_err();
        assert!(
            agent_err.contains("user client"),
            "expected user client failure, got: {agent_err}"
        );

        for (offset, limit) in [
            (0_u32, 0_u32),
            (0_u32, MAX_SPREADSHEET_PAGE_ROWS + 1),
            (MAX_SPREADSHEET_ROWS + 1, 10_u32),
        ] {
            let res = fx
                .query(
                    &fx.remote_req(),
                    "previewSpreadsheet",
                    json!({
                        "sessionId": session_id,
                        "path": ws_path("broken.xlsx"),
                        "rowOffset": offset,
                        "rowLimit": limit,
                    }),
                )
                .await;
            assert!(
                res.is_err(),
                "expected rowOffset={offset} rowLimit={limit} to fail"
            );
        }

        let traversal = fx
            .query(
                &fx.remote_req(),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_id,
                    "path": ws_path("../outside/ext_broken.xlsx"),
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(traversal, "agent_files_invalid_path");
    }

    #[tokio::test]
    async fn attachment_variants_enforce_cross_session_isolation_and_reject_write_or_reveal_rpcs() {
        let fx = FileRangeFixture::start().await;
        let session_a_rec = fx.create_session_record(None).await;
        let session_a = session_a_rec["id"].as_str().expect("session_a").to_owned();
        let session_b = fx.create_session().await;
        let room_a = fx.create_room().await;

        // 1. Artifact source variant: readable in owning session, absent in another session.
        let artifact_bytes = b"artifact-scope-report-body";
        let artifact_id = fx
            .upload_attachment(&session_a, "report.txt", artifact_bytes)
            .await;
        let artifact_path = json!({ "attachment": { "kind": "artifact", "id": artifact_id } });
        let art_ok = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": artifact_path,
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .expect("artifact range read in owner session");
        assert_eq!(art_ok["kind"], "ready");
        assert_eq!(
            STANDARD
                .decode(art_ok["dataBase64"].as_str().unwrap())
                .unwrap(),
            artifact_bytes
        );
        let art_cross = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_b,
                    "path": artifact_path,
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .expect("artifact cross-session range read");
        assert_eq!(art_cross["kind"], "absent");

        // 2. Room source variant: readable via owning room message, absent across sessions or OOB index.
        let room_bytes = b"room-shared-notes-csv,1,2
";
        let room_att_id = fx
            .upload_attachment(&room_a, "room-notes.csv", room_bytes)
            .await;
        let posted = fx
            .mutate(
                &fx.remote_req(),
                "send",
                json!({
                    "sessionId": room_a,
                    "message": "sharing csv",
                    "attachments": [room_att_id],
                }),
            )
            .await
            .expect("post room message");
        assert_eq!(posted["kind"], "posted", "{posted}");
        let message_id = posted["messageId"].as_str().expect("room messageId");
        let room_path = json!({
            "attachment": {
                "kind": "room",
                "messageId": message_id,
                "attachmentIndex": 0,
            }
        });
        let room_parts = fx
            .read_file_parts(
                &fx.remote_req(),
                json!({ "sessionId": room_a, "path": room_path }),
            )
            .await
            .expect("read room attachment");
        assert_eq!(room_parts[0]["kind"], "begin");
        assert_eq!(room_parts[0]["bytes"], room_bytes.len());
        let room_cross = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_b,
                    "path": room_path,
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .expect("room attachment cross-session query");
        assert_eq!(room_cross["kind"], "absent");
        let room_oob = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": room_a,
                    "path": {
                        "attachment": {
                            "kind": "room",
                            "messageId": message_id,
                            "attachmentIndex": 1,
                        }
                    },
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .expect("room oob index query");
        assert_eq!(room_oob["kind"], "absent");

        // 3. History source variant: readable in owning session, rejected across sessions.
        let (through, position) = fx
            .admit_history_attachment(
                &session_a_rec,
                &artifact_id,
                "report.txt",
                "text/plain",
                artifact_bytes.len() as u64,
            )
            .await;
        let history_path = json!({
            "attachment": {
                "kind": "history",
                "through": through,
                "position": position,
                "attachmentIndex": 0,
            }
        });
        let hist_ok = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_a,
                    "path": history_path,
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await
            .expect("history attachment range read");
        assert_eq!(hist_ok["kind"], "ready");
        assert_eq!(
            STANDARD
                .decode(hist_ok["dataBase64"].as_str().unwrap())
                .unwrap(),
            artifact_bytes
        );
        let hist_cross = fx
            .query(
                &fx.remote_req(),
                "readFileRange",
                json!({
                    "sessionId": session_b,
                    "path": history_path,
                    "offset": 0,
                    "limit": 64,
                }),
            )
            .await;
        assert!(
            hist_cross.is_err() || hist_cross.as_ref().is_ok_and(|v| v["kind"] == "absent"),
            "cross-session history attachment must be denied or absent, got: {hist_cross:?}"
        );

        // 4. saveFile and resolveRevealTarget strictly reject Attachment payloads at the RPC boundary.
        let uploaded_target = json!({ "attachment": { "kind": "uploaded", "id": artifact_id } });
        let save_err = fx
            .mutate(
                &fx.remote_req(),
                "saveFile",
                json!({
                    "sessionId": session_a,
                    "path": uploaded_target,
                    "content": "must-not-write",
                    "expectedVersion": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                }),
            )
            .await;
        assert!(
            save_err.is_err(),
            "saveFile must reject attachment target, got: {save_err:?}"
        );
        let reveal_err = fx
            .query(
                &fx.native_req(),
                "resolveRevealTarget",
                json!({
                    "sessionId": session_a,
                    "path": uploaded_target,
                }),
            )
            .await;
        assert!(
            reveal_err.is_err(),
            "resolveRevealTarget must reject attachment target, got: {reveal_err:?}"
        );
    }

    #[tokio::test]
    async fn office_previews_support_session_attachments_with_strict_isolation() {
        let fx = FileRangeFixture::start().await;
        let session_a = fx.create_session().await;
        let session_b = fx.create_session().await;

        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Attachment Word Doc</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let docx_bytes = build_stored_zip(&[("word/document.xml", doc_xml)]);
        let docx_id = fx
            .upload_attachment(&session_a, "handoff.docx", &docx_bytes)
            .await;
        // attachmentDescriptor preserves the real filename for opaque attachment:<id> links with strict isolation.
        let desc = fx
            .query(
                &fx.remote_req(),
                "attachmentDescriptor",
                json!({ "sessionId": session_a, "id": docx_id }),
            )
            .await
            .expect("attachmentDescriptor in owner session");
        assert_eq!(desc["name"], "handoff.docx");
        assert_eq!(desc["isImage"], false);
        assert_eq!(desc["bytes"], docx_bytes.len());
        let desc_cross = fx
            .query(
                &fx.remote_req(),
                "attachmentDescriptor",
                json!({ "sessionId": session_b, "id": docx_id }),
            )
            .await
            .expect("attachmentDescriptor cross-session");
        assert!(
            desc_cross.is_null(),
            "expected null across sessions, got {desc_cross}"
        );

        let docx_target = json!({ "attachment": { "kind": "artifact", "id": docx_id } });

        let docx_raw = fx
            .query(
                &fx.remote_req(),
                "readDocxPreview",
                json!({
                    "sessionId": session_a,
                    "path": docx_target,
                }),
            )
            .await
            .expect("docx attachment preview");
        let docx_res: DocxPreviewResult = serde_json::from_value(docx_raw).expect("decode docx");
        match docx_res {
            DocxPreviewResult::Ready { markdown, .. } => {
                assert!(markdown.contains("Attachment Word Doc"), "{markdown}");
            }
            other => panic!("expected Ready docx attachment preview, got {other:?}"),
        }

        let docx_cross: DocxPreviewResult = serde_json::from_value(
            fx.query(
                &fx.remote_req(),
                "readDocxPreview",
                json!({
                    "sessionId": session_b,
                    "path": docx_target,
                }),
            )
            .await
            .expect("cross-session docx query"),
        )
        .expect("decode cross-session docx");
        assert!(matches!(docx_cross, DocxPreviewResult::Absent));

        let docx_agent_err = fx
            .query(
                &fx.agent_req(&session_a),
                "readDocxPreview",
                json!({
                    "sessionId": session_a,
                    "path": docx_target,
                }),
            )
            .await
            .unwrap_err();
        assert!(docx_agent_err.contains("user client"), "{docx_agent_err}");

        // Spreadsheet attachment preview (valid minimal .xlsx ZIP + cross-session Absent + agent denied).
        let xlsx_bytes = build_stored_zip(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Summary" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Metric</t></is></c><c r="B1" t="inlineStr"><is><t>Value</t></is></c></row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>Revenue</t></is></c><c r="B2"><v>42</v></c></row>
  </sheetData>
</worksheet>"#,
            ),
        ]);
        let xlsx_id = fx
            .upload_attachment(&session_a, "metrics.xlsx", &xlsx_bytes)
            .await;
        let xlsx_target = json!({ "attachment": { "kind": "uploaded", "id": xlsx_id } });

        let xlsx_res: SpreadsheetPreviewResult = serde_json::from_value(
            fx.query(
                &fx.remote_req(),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_a,
                    "path": xlsx_target,
                }),
            )
            .await
            .expect("xlsx attachment preview"),
        )
        .expect("decode xlsx");
        match xlsx_res {
            SpreadsheetPreviewResult::Ready {
                active_sheet,
                headers,
                rows,
                ..
            } => {
                assert_eq!(active_sheet, "Summary");
                assert_eq!(headers, vec!["A", "B"]);
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0][0], "Metric");
                assert_eq!(rows[1][1], "42");
            }
            other => panic!("expected Ready xlsx attachment preview, got {other:?}"),
        }

        let xlsx_cross: SpreadsheetPreviewResult = serde_json::from_value(
            fx.query(
                &fx.remote_req(),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_b,
                    "path": xlsx_target,
                }),
            )
            .await
            .expect("cross-session xlsx query"),
        )
        .expect("decode cross-session xlsx");
        assert!(matches!(xlsx_cross, SpreadsheetPreviewResult::Absent));

        let xlsx_agent_err = fx
            .query(
                &fx.agent_req(&session_a),
                "previewSpreadsheet",
                json!({
                    "sessionId": session_a,
                    "path": xlsx_target,
                }),
            )
            .await
            .unwrap_err();
        assert!(xlsx_agent_err.contains("user client"), "{xlsx_agent_err}");
    }

    #[tokio::test]
    async fn read_remote_image_rpc_enforces_user_auth_session_scope_and_ssrf_url_guard() {
        let fx = FileRangeFixture::start().await;
        let session_a = fx.create_session().await;

        // Agent identity is rejected at RPC boundary.
        let agent_err = fx
            .subscribe_error(
                &fx.agent_req(&session_a),
                "readRemoteImage",
                json!({
                    "sessionId": session_a,
                    "url": "https://127.0.0.1/blocked.png",
                }),
            )
            .await
            .unwrap_err();
        assert!(agent_err.contains("user client"), "{agent_err}");

        // Unknown session is rejected before any URL fetch.
        let missing_session_err = fx
            .subscribe_error(
                &fx.remote_req(),
                "readRemoteImage",
                json!({
                    "sessionId": "nonexistent-session",
                    "url": "https://127.0.0.1/blocked.png",
                }),
            )
            .await;
        assert!(
            missing_session_err.is_err(),
            "unknown session must be rejected"
        );

        // Offline SSRF / non-raster / non-443 URLs are rejected immediately without network I/O.
        for (url, expected_code) in [
            (
                "http://cdn.example.com/a.png",
                "agent_remote_image_invalid_url",
            ),
            ("https://127.0.0.1/a.png", "agent_remote_image_host_denied"),
            (
                "https://169.254.169.254/a.png",
                "agent_remote_image_host_denied",
            ),
            (
                "https://cdn.example.com:8443/a.png",
                "agent_remote_image_port_denied",
            ),
            (
                "https://cdn.example.com/a.svg",
                "agent_remote_image_unsupported_type",
            ),
            (
                "https://cdn.example.com/notapng",
                "agent_remote_image_unsupported_type",
            ),
        ] {
            let err = fx
                .subscribe_error(
                    &fx.remote_req(),
                    "readRemoteImage",
                    json!({
                        "sessionId": session_a,
                        "url": url,
                    }),
                )
                .await
                .unwrap_err();
            assert_eq!(err, expected_code, "url={url}");
        }
    }

    #[tokio::test]
    async fn list_directory_rpc_enforces_auth_policy_consistency_and_workspace_root_routing() {
        let fx = FileRangeFixture::start().await;
        let session_id = fx.create_session().await;

        std::fs::create_dir_all(fx.ws_dir.join("sub")).expect("create ws sub");
        std::fs::write(fx.ws_dir.join("sub/file.rs"), "fn main() {}").expect("write ws file");
        std::fs::write(fx.outside_dir.join("ext.txt"), "hello").expect("write ext file");

        let agent_err = fx
            .query(
                &fx.agent_req(&session_id),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": null,
                    "after": null,
                }),
            )
            .await
            .unwrap_err();
        assert!(agent_err.contains("user client"), "unexpected: {agent_err}");

        let root_via_ext = fx
            .query(
                &fx.remote_req(),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": fx.ws_dir.to_str().unwrap() },
                    "after": null,
                }),
            )
            .await
            .expect("list workspace root via external path");
        let root_page: DirectoryListPage =
            serde_json::from_value(root_via_ext).expect("decode workspace root page");
        assert!(
            root_page.workspace_root,
            "workspace root must keep Workspace semantics"
        );
        assert!(
            root_page
                .entries
                .iter()
                .any(|e| e.name == "sub" && matches!(e.path, FileReadPath::Workspace(_)))
        );

        let root_via_null = fx
            .query(
                &fx.remote_req(),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": null,
                    "after": null,
                }),
            )
            .await
            .expect("list workspace root via null");
        let null_page: DirectoryListPage =
            serde_json::from_value(root_via_null).expect("decode null root page");
        assert_eq!(null_page.directory_identity, root_page.directory_identity);
        assert!(null_page.workspace_root);

        let ext_raw = fx
            .query(
                &fx.remote_req(),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": fx.outside_dir.to_str().unwrap() },
                    "after": null,
                }),
            )
            .await
            .expect("list external dir");
        let ext_page: DirectoryListPage = serde_json::from_value(ext_raw).expect("decode ext page");
        assert!(!ext_page.workspace_root);
        assert!(
            ext_page
                .entries
                .iter()
                .any(|e| e.name == "ext.txt" && matches!(e.path, FileReadPath::External { .. }))
        );

        let not_dir_err = fx
            .query(
                &fx.remote_req(),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": fx.outside_dir.join("ext.txt").to_str().unwrap() },
                    "after": null,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(not_dir_err, "agent_files_not_directory");

        let private_err = fx
            .query(
                &fx.remote_req(),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": fx._dir.path().join("root").to_str().unwrap() },
                    "after": null,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(private_err, "agent_files_private");
        let control_err = fx
            .query(
                &fx.remote_req(),
                "listDirectory",
                json!({
                    "sessionId": session_id,
                    "path": { "absolute": fx.control_dir.to_str().unwrap() },
                    "after": null,
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(control_err, "agent_files_private");
    }
    #[test]
    fn file_failure_maps_static_range_and_policy_causes() {
        for (engine_cause, expected_rpc_cause) in [
            ("files_invalid_range", "agent_files_invalid_range"),
            ("files_invalid_path", "agent_files_invalid_path"),
            ("files_private", "agent_files_private"),
            ("files_permission_denied", "agent_files_permission_denied"),
            ("files_not_found", "agent_files_not_found"),
            ("files_not_directory", "agent_files_not_directory"),
            ("files_changed", "agent_files_changed"),
            ("files_cancelled", "agent_files_cancelled"),
            ("/raw/os/path/must/not/leak", "agent_files_unavailable"),
        ] {
            assert_eq!(
                file_failure(io::Error::other(engine_cause)),
                expected_rpc_cause
            );
        }
    }
}
