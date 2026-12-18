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
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_facts::attachment::{
    MAX_INLINE_EXTERNAL_TEXT_BYTES, native_image_extension, sanitize_attachment_filename,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

pub(super) struct PreparedPrompt<T> {
    pub(super) blocks: Vec<T>,
    pub(super) staging_dir: Option<PathBuf>,
}

struct CancelOnDrop(tokio_util::sync::CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Driver<'_> {
    pub(super) fn prompt_content<'a, T: DeserializeOwned + 'a>(
        &'a self,
        connection: &Connection,
    ) -> impl std::future::Future<Output = Result<PreparedPrompt<T>, Error>> + Send + 'a {
        let capabilities = match connection.peer.as_ref() {
            Some(Peer::V1(_, peer)) => Ok((
                peer.agent_capabilities.prompt_capabilities.image,
                peer.agent_capabilities.prompt_capabilities.audio,
                peer.agent_capabilities.prompt_capabilities.embedded_context,
            )),
            Some(Peer::V2(_, peer)) => Ok(peer
                .capabilities
                .session
                .as_ref()
                .and_then(|session| session.prompt.as_ref())
                .map_or((false, false, false), |caps| {
                    (
                        caps.image.is_some(),
                        caps.audio.is_some(),
                        caps.embedded_context.is_some(),
                    )
                })),
            None => Err(Error::Invalid("ACP peer has not initialized")),
        };
        async move {
            let prepared: Result<PreparedPrompt<T>, Error> = async {
                if self.context.cancellation.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let (image, audio, embedded) = capabilities?;
                let (attachments, inputs_directory) = if let Some(scope) = &self.context.call {
                    let attachments = self
                        .host
                        .callbacks
                        .prompt_attachments(scope)
                        .map_err(|error| Error::Output(executor::Error::Provider(error)))?;
                    let inputs_directory = if attachments.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(
                            self.host
                                .callbacks
                                .private_paths(scope)
                                .map_err(|error| {
                                    Error::Output(executor::Error::IsolationUnavailable(error))
                                })?
                                .inputs_directory,
                        ))
                    };
                    (attachments, inputs_directory)
                } else {
                    (vec![], None)
                };
                let text = prompt(
                    &self.request.content,
                    self.request.instructions.as_deref(),
                    self.request.language,
                )?;
                let (content, staging_dir) = if attachments.is_empty() {
                    (
                        text.into_iter()
                            .map(|text| json!({"type":"text","text":text}))
                            .collect(),
                        None,
                    )
                } else {
                    let mut ticket = self
                        .context
                        .call
                        .as_ref()
                        .map(|scope| {
                            scope.resources.reserve().map_err(|error| {
                                Error::Output(executor::Error::Provider(format!(
                                    "ACP attachment preparation worker rejected: {error}"
                                )))
                            })
                        })
                        .transpose()?;
                    if let Some(ticket) = ticket.as_mut() {
                        ticket.start();
                    }
                    let language = self.request.language;
                    let prep_cancel = self.context.cancellation.child_token();
                    let _cancel_on_drop = CancelOnDrop(prep_cancel.clone());
                    let worker_cancel = prep_cancel.clone();
                    tokio::task::spawn_blocking(move || {
                        let result = blocks(
                            text,
                            attachments,
                            inputs_directory.as_deref(),
                            image,
                            audio,
                            embedded,
                            language,
                            &worker_cancel,
                        );
                        let result = match result {
                            Ok((_, dir)) if worker_cancel.is_cancelled() => {
                                if let Some(dir) = dir
                                    && let Err(error) = remove_materialized_dir(&dir)
                                {
                                    eprintln!(
                                        "acp engine: stage=attachment_cleanup_failed path={} error={error}",
                                        dir.display()
                                    );
                                }
                                Err(Error::Cancelled)
                            }
                            other => other,
                        };
                        if let Some(ticket) = ticket {
                            ticket.complete(Ok(()));
                        }
                        result
                    })
                    .await
                    .map_err(|error| {
                        Error::Output(executor::Error::Provider(format!(
                            "ACP attachment preparation worker failed: {error}"
                        )))
                    })??
                };
                let decoded = content
                    .into_iter()
                    .map(|block| serde_json::from_value(block).map_err(Error::from))
                    .collect::<Result<Vec<T>, Error>>();
                match decoded {
                    Ok(blocks) => Ok(PreparedPrompt {
                        blocks,
                        staging_dir,
                    }),
                    Err(error) => {
                        if let Some(dir) = staging_dir
                            && let Err(cleanup_error) = remove_materialized_dir(&dir)
                        {
                            eprintln!(
                                "acp engine: stage=attachment_cleanup_failed path={} error={cleanup_error}",
                                dir.display()
                            );
                        }
                        Err(error)
                    }
                }
            }
            .await;
            prepared.map_err(|error| match error {
                error @ (Error::Invalid(_)
                | Error::Decode(_)
                | Error::AttachmentIo(_)
                | Error::AttachmentRead(_)) => Error::RejectedBeforePrompt(Box::new(error)),
                error => error,
            })
        }
    }
}

struct MaterializedFile {
    name: String,
    mime_type: String,
    bytes: usize,
    path: String,
}

/// Cumulative JSON-RPC payload budget for inline base64 ACP media blocks within
/// Maka ACP's 8 MiB line-delimited frame limit (reserving 256 KiB for envelope & text).
const MAX_ACP_INLINE_FRAME_BYTES: usize = 8 * 1024 * 1024 - 256 * 1024;

fn inline_media_frame_cost(raw_bytes: usize) -> usize {
    raw_bytes.div_ceil(3).saturating_mul(4).saturating_add(512)
}

fn json_block_bytes(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len().saturating_add(1))
}

#[allow(clippy::too_many_arguments)]
fn blocks(
    text: Vec<String>,
    attachments: Vec<crate::ports::PromptAttachment>,
    inputs_directory: Option<&Path>,
    image: bool,
    audio: bool,
    embedded: bool,
    language: maka_agent_facts::language::Language,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(Vec<Value>, Option<PathBuf>), Error> {
    let mut staging_dir: Option<PathBuf> = None;
    let result = (|| {
        let mut blocks: Vec<_> = text
            .into_iter()
            .map(|text| json!({"type":"text","text":text}))
            .collect();
        let initial_text_bytes: usize = blocks.iter().fold(0usize, |acc, block| {
            acc.saturating_add(json_block_bytes(block))
        });
        let mut remaining_frame_bytes =
            MAX_ACP_INLINE_FRAME_BYTES.saturating_sub(initial_text_bytes);
        let mut materialized_files = Vec::new();
        for (index, attachment) in attachments.into_iter().enumerate() {
            if attachment.name.is_empty()
                || attachment.name.chars().any(char::is_control)
                || attachment.mime_type.is_empty()
                || attachment.mime_type.chars().any(char::is_control)
            {
                return Err(Error::Invalid("ACP attachment metadata is invalid"));
            }
            let resource = attachment.resource;
            let total_bytes = resource.bytes();
            let is_native_image = native_image_extension(&attachment.mime_type).is_some();
            let is_audio = attachment.mime_type.starts_with("audio/");
            let is_embedded_media = attachment.mime_type.starts_with("video/")
                || attachment.mime_type == "application/pdf";
            let frame_cost = inline_media_frame_cost(total_bytes);
            let within_inline_budget = frame_cost <= remaining_frame_bytes;
            let is_small_text = (attachment.mime_type.starts_with("text/")
                || attachment.mime_type == "application/json")
                && total_bytes <= MAX_INLINE_EXTERNAL_TEXT_BYTES
                && total_bytes <= remaining_frame_bytes;

            let mut push_or_materialize =
                |label_block: Value, payload_block: Value, bytes: &[u8]| -> Result<(), Error> {
                    let actual_cost = json_block_bytes(&label_block)
                        .saturating_add(json_block_bytes(&payload_block));
                    if actual_cost <= remaining_frame_bytes {
                        remaining_frame_bytes = remaining_frame_bytes.saturating_sub(actual_cost);
                        blocks.push(label_block);
                        blocks.push(payload_block);
                    } else {
                        let path = materialize_bytes(
                            &mut staging_dir,
                            inputs_directory,
                            index,
                            &attachment.name,
                            bytes,
                        )?;
                        materialized_files.push(MaterializedFile {
                            name: attachment.name.clone(),
                            mime_type: attachment.mime_type.clone(),
                            bytes: total_bytes,
                            path,
                        });
                    }
                    Ok(())
                };

            if is_native_image && image && within_inline_budget {
                let bytes = read_all(resource.as_ref(), cancellation)?;
                let uri = format!("maka-attachment:{index}");
                let label = maka_agent_facts::i18n::history::acp_attachment_prefix(language);
                let label_block =
                    json!({"type":"text","text":format!("{label}{}", attachment.name)});
                let payload_block = json!({
                    "type":"image",
                    "data":STANDARD.encode(&bytes),
                    "mimeType":attachment.mime_type,
                    "uri":uri
                });
                push_or_materialize(label_block, payload_block, &bytes)?;
            } else if is_audio && within_inline_budget && (audio || embedded) {
                let bytes = read_all(resource.as_ref(), cancellation)?;
                let uri = format!("maka-attachment:{index}");
                let label = maka_agent_facts::i18n::history::acp_attachment_prefix(language);
                let label_block =
                    json!({"type":"text","text":format!("{label}{}", attachment.name)});
                let encoded = STANDARD.encode(&bytes);
                let payload_block = if audio {
                    json!({
                        "type":"audio",
                        "data":encoded,
                        "mimeType":attachment.mime_type
                    })
                } else {
                    json!({
                        "type":"resource",
                        "resource":{"uri":uri,"mimeType":attachment.mime_type,"blob":encoded}
                    })
                };
                push_or_materialize(label_block, payload_block, &bytes)?;
            } else if is_embedded_media && within_inline_budget && embedded {
                let bytes = read_all(resource.as_ref(), cancellation)?;
                let uri = format!("maka-attachment:{index}");
                let label = maka_agent_facts::i18n::history::acp_attachment_prefix(language);
                let label_block =
                    json!({"type":"text","text":format!("{label}{}", attachment.name)});
                let payload_block = json!({
                    "type":"resource",
                    "resource":{"uri":uri,"mimeType":attachment.mime_type,"blob":STANDARD.encode(&bytes)}
                });
                push_or_materialize(label_block, payload_block, &bytes)?;
            } else if is_small_text {
                let bytes = read_all(resource.as_ref(), cancellation)?;
                if let Some(text) = std::str::from_utf8(&bytes)
                    .ok()
                    .filter(|text| !text.contains('\0'))
                {
                    let uri = format!("maka-attachment:{index}");
                    let label = maka_agent_facts::i18n::history::acp_attachment_prefix(language);
                    let label_block =
                        json!({"type":"text","text":format!("{label}{}", attachment.name)});
                    let payload_block = if embedded {
                        json!({"type":"resource","resource":{"uri":uri,"mimeType":attachment.mime_type,"text":text}})
                    } else {
                        json!({"type":"text","text":text})
                    };
                    push_or_materialize(label_block, payload_block, &bytes)?;
                } else {
                    let path = materialize_bytes(
                        &mut staging_dir,
                        inputs_directory,
                        index,
                        &attachment.name,
                        &bytes,
                    )?;
                    materialized_files.push(MaterializedFile {
                        name: attachment.name,
                        mime_type: attachment.mime_type,
                        bytes: total_bytes,
                        path,
                    });
                }
            } else {
                let path = materialize_stream(
                    &mut staging_dir,
                    inputs_directory,
                    index,
                    &attachment.name,
                    resource.as_ref(),
                    cancellation,
                )?;
                materialized_files.push(MaterializedFile {
                    name: attachment.name,
                    mime_type: attachment.mime_type,
                    bytes: total_bytes,
                    path,
                });
            }
        }
        if !materialized_files.is_empty() {
            let mut summary =
                String::from("--- Attached files (read-only local copies for this turn) ---");
            for file in materialized_files {
                summary.push_str(&format!(
                    "\n- name: {}, mimeType: {}, bytes: {}, path: {}",
                    serde_json::to_string(&file.name).expect("attachment name"),
                    serde_json::to_string(&file.mime_type).expect("attachment mime type"),
                    file.bytes,
                    serde_json::to_string(&file.path).expect("attachment path"),
                ));
            }
            summary.push_str("\n--- End attached files ---");
            blocks.push(json!({"type":"text","text":summary}));
        }
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(blocks)
    })();
    match result {
        Ok(blocks) => Ok((blocks, staging_dir)),
        Err(error) => {
            if let Some(dir) = staging_dir
                && let Err(cleanup_error) = remove_materialized_dir(&dir)
            {
                eprintln!(
                    "acp engine: stage=attachment_cleanup_failed path={} error={cleanup_error}",
                    dir.display()
                );
            }
            Err(error)
        }
    }
}

fn read_all(
    resource: &dyn maka_capabilities::call::ReadResource,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::with_capacity(resource.bytes());
    for start in (0..resource.bytes()).step_by(64 * 1024) {
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let end = (start + 64 * 1024).min(resource.bytes());
        let chunk = match resource.read(start..end) {
            Ok(chunk) => chunk,
            Err(_) if cancellation.is_cancelled() => return Err(Error::Cancelled),
            Err(error) => return Err(Error::AttachmentRead(error)),
        };
        if chunk.len() != end - start {
            return Err(Error::Invalid("ACP attachment read is incomplete"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn create_local_file(
    staging_dir: &mut Option<PathBuf>,
    inputs_directory: Option<&Path>,
    index: usize,
    original_name: &str,
) -> Result<(std::fs::File, PathBuf, String), Error> {
    let inputs = inputs_directory.ok_or(Error::Invalid("ACP private inputs directory missing"))?;
    let root = match staging_dir.as_ref() {
        Some(dir) => dir.clone(),
        None => {
            let base = dunce::canonicalize(inputs).map_err(io_error)?;
            let dir = base.join(format!("maka-acp-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).map_err(io_error)?;
            *staging_dir = Some(dir.clone());
            dir
        }
    };
    let slot_dir = root.join(index.to_string());
    std::fs::create_dir(&slot_dir).map_err(io_error)?;
    let path = slot_dir.join(sanitize_attachment_filename(original_name));
    let file = std::fs::File::create_new(&path).map_err(io_error)?;
    let utf8 = path
        .clone()
        .into_os_string()
        .into_string()
        .map_err(|_| Error::Invalid("ACP attachment path is not UTF-8"))?;
    Ok((file, path, utf8))
}

fn materialize_bytes(
    staging_dir: &mut Option<PathBuf>,
    inputs_directory: Option<&Path>,
    index: usize,
    original_name: &str,
    bytes: &[u8],
) -> Result<String, Error> {
    let (mut file, path, utf8) =
        create_local_file(staging_dir, inputs_directory, index, original_name)?;
    file.write_all(bytes).map_err(io_error)?;
    file.flush().map_err(io_error)?;
    drop(file);
    mark_read_only(&path)?;
    Ok(utf8)
}

fn materialize_stream(
    staging_dir: &mut Option<PathBuf>,
    inputs_directory: Option<&Path>,
    index: usize,
    original_name: &str,
    resource: &dyn maka_capabilities::call::ReadResource,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<String, Error> {
    let (mut file, path, utf8) =
        create_local_file(staging_dir, inputs_directory, index, original_name)?;
    for start in (0..resource.bytes()).step_by(64 * 1024) {
        if cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let end = (start + 64 * 1024).min(resource.bytes());
        let chunk = match resource.read(start..end) {
            Ok(chunk) => chunk,
            Err(_) if cancellation.is_cancelled() => return Err(Error::Cancelled),
            Err(error) => return Err(Error::AttachmentRead(error)),
        };
        if chunk.len() != end - start {
            return Err(Error::Invalid("ACP attachment read is incomplete"));
        }
        file.write_all(&chunk).map_err(io_error)?;
    }
    file.flush().map_err(io_error)?;
    drop(file);
    mark_read_only(&path)?;
    Ok(utf8)
}

fn mark_read_only(path: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400)).map_err(io_error)?;
    }
    #[cfg(not(unix))]
    {
        let mut permissions = std::fs::metadata(path).map_err(io_error)?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(path, permissions).map_err(io_error)?;
    }
    Ok(())
}

pub fn remove_materialized_dir(dir: &Path) -> Result<(), std::io::Error> {
    #[cfg(not(unix))]
    clear_readonly_tree(dir);
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(not(unix))]
fn clear_readonly_tree(path: &Path) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            clear_readonly_tree(&child);
        } else if let Ok(metadata) = std::fs::metadata(&child) {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(&child, permissions);
            }
        }
    }
}

fn io_error(error: std::io::Error) -> Error {
    Error::AttachmentIo(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;
    use std::sync::Arc;

    struct VecResource(Vec<u8>);
    impl maka_capabilities::call::ReadResource for VecResource {
        fn resource_type(&self) -> maka_plugin_core::contract::ResourceType {
            maka_plugin_core::contract::ResourceType {
                name: "file".into(),
                version: 1,
            }
        }
        fn metadata(&self) -> serde_json::Value {
            json!({})
        }
        fn bytes(&self) -> usize {
            self.0.len()
        }
        fn read(&self, range: Range<usize>) -> std::result::Result<Vec<u8>, String> {
            Ok(self.0[range].to_vec())
        }
    }

    #[test]
    fn embedded_video_reaches_prompt_even_when_only_the_image_is_staged() {
        let temp = tempfile::tempdir().unwrap();
        let movie = b"\0\0\0\x14ftypmp42\0\0\0\0isom";
        let attachments = vec![
            crate::ports::PromptAttachment {
                name: "3.png".into(),
                mime_type: "image/png".into(),
                resource: Arc::new(VecResource(b"png".to_vec())),
            },
            crate::ports::PromptAttachment {
                name: "ScreenRecording_01-02-2026 12-34-56_1.mp4".into(),
                mime_type: "video/mp4".into(),
                resource: Arc::new(VecResource(movie.to_vec())),
            },
        ];
        let (prompt, staged) = blocks(
            vec!["review".into()],
            attachments,
            Some(temp.path()),
            false,
            false,
            true,
            maka_agent_facts::language::Language::EN,
            &tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
        let dir = staged.unwrap();
        let image = dir.join("0").join("3.png");
        assert_eq!(std::fs::read(&image).unwrap(), b"png");
        let summary = prompt.last().unwrap()["text"].as_str().unwrap();
        assert!(summary.contains(&serde_json::to_string(&image).unwrap()));
        let video = prompt.iter().find(|b| b["type"] == "resource").unwrap();
        assert_eq!(video["resource"]["mimeType"], "video/mp4");
        assert_eq!(video["resource"]["blob"], STANDARD.encode(movie));
        remove_materialized_dir(&dir).unwrap();
    }

    #[test]
    fn small_text_and_json_escaping_deduct_from_inline_frame_budget() {
        let temp = tempfile::tempdir().unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();

        // Five 64 KiB text attachments filled with quotes (2x JSON expansion -> ~640 KiB serialized),
        // plus one 5.7 MiB audio file (~7.6 MiB base64) that would exceed the 8 MiB ACP frame limit
        // if the text blocks were not deducted from remaining_frame_bytes.
        let mut attachments = Vec::new();
        for idx in 0..5 {
            attachments.push(crate::ports::PromptAttachment {
                name: format!("notes-{idx}.txt"),
                mime_type: "text/plain".into(),
                resource: Arc::new(VecResource(vec![b'"'; 64 * 1024])),
            });
        }
        attachments.push(crate::ports::PromptAttachment {
            name: "clip.wav".into(),
            mime_type: "audio/wav".into(),
            resource: Arc::new(VecResource(vec![0x55; 5_700_000])),
        });

        let (result_blocks, staging_dir) = blocks(
            vec!["hello".into()],
            attachments,
            Some(temp.path()),
            true,
            true,
            true,
            maka_agent_facts::language::Language::EN,
            &cancel,
        )
        .expect("blocks built");

        let serialized_len = serde_json::to_vec(&result_blocks).unwrap().len();
        assert!(
            serialized_len <= 8 * 1024 * 1024,
            "ACP prompt frame exceeded 8 MiB limit: {serialized_len}"
        );
        // Audio attachment must have been materialized instead of inlined.
        assert!(staging_dir.is_some());
        assert!(
            !result_blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("audio"))
        );
        if let Some(dir) = staging_dir {
            let _ = remove_materialized_dir(&dir);
        }
    }
}
