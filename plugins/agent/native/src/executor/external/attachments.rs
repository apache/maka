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
    artifact::ArtifactSource,
    attachment::{
        MAX_INLINE_EXTERNAL_TEXT_BYTES, StorageRef, native_image_extension,
        sanitize_attachment_filename,
    },
};
use maka_agent_state::artifacts::{ArtifactStore, SessionScope};
use std::{collections::BTreeSet, io::Write};

/// Cumulative JSON-RPC payload budget for inline base64 ACP media blocks within
/// Maka ACP's 8 MiB line-delimited frame limit (reserving 256 KiB for JSON-RPC envelope & text).
pub(super) const MAX_ACP_INLINE_FRAME_BYTES: u64 = 8 * 1024 * 1024 - 256 * 1024;

pub(super) fn inline_media_frame_cost(raw_bytes: u64) -> u64 {
    raw_bytes.div_ceil(3).saturating_mul(4).saturating_add(512)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Image {
    pub(crate) path: String,
    pub(crate) media_type: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MaterializedFile {
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub path: String,
}

pub(crate) struct Materials {
    pub message: String,
    pub images: Vec<Image>,
    pub files: Vec<MaterializedFile>,
    directory: Option<PathBuf>,
}
impl Materials {
    pub fn handoff(&mut self) -> Option<PathBuf> {
        self.directory.take()
    }

    pub fn append_files_to_message(&mut self) {
        append_file_summary(&mut self.message, &self.files);
    }
}

pub(crate) fn append_file_summary(message: &mut String, files: &[MaterializedFile]) {
    if files.is_empty() {
        return;
    }
    if !message.is_empty() {
        message.push_str("\n\n");
    }
    message.push_str("--- Attached files (read-only local copies for this turn) ---");
    for file in files {
        message.push_str(&format!(
            "\n- name: {}, mimeType: {}, bytes: {}, path: {}",
            serde_json::to_string(&file.name).expect("attachment name"),
            serde_json::to_string(&file.mime_type).expect("attachment mime type"),
            file.bytes,
            serde_json::to_string(&file.path).expect("attachment path"),
        ));
    }
    message.push_str("\n--- End attached files ---");
}
impl Drop for Materials {
    fn drop(&mut self) {
        if let Some(dir) = self.directory.take()
            && let Err(error) = remove_materialized_dir(&dir)
        {
            tracing::warn!(
                path = %dir.display(),
                %error,
                "Failed to remove unhanded external attachment directory"
            );
        }
    }
}

enum Media {
    Image(&'static str),
    InlineText,
    LocalFile,
}
impl Media {
    fn classify(mime: &str, bytes: u64) -> Self {
        if let Some(extension) = native_image_extension(mime) {
            return Self::Image(extension);
        }
        if (mime == "application/json" || mime.starts_with("text/"))
            && bytes <= MAX_INLINE_EXTERNAL_TEXT_BYTES as u64
        {
            return Self::InlineText;
        }
        Self::LocalFile
    }
}

pub(super) fn render_message_text(
    content: &maka_agent_facts::input::MessageInput,
    language: maka_agent_facts::language::Language,
) -> Result<String, Error> {
    let mut sections = Vec::new();
    if !content.text.is_empty() {
        sections.push(content.text.clone());
    }
    if let Some(quotes) = content.quotes.as_deref().filter(|q| !q.is_empty()) {
        sections.push(
            maka_agent_facts::input::render_quotes(quotes, language).map_err(Error::Invalid)?,
        );
    }
    if let Some(dirs) = content
        .directory_references
        .as_deref()
        .filter(|d| !d.is_empty())
    {
        sections.push(
            maka_agent_facts::input::render_directory_references(dirs, language)
                .map_err(Error::Invalid)?,
        );
    }
    if let Some(rendered) =
        maka_agent_facts::input::render_session_references(&content.text, language)
    {
        sections.push(rendered);
    }
    if let Some(rendered) = maka_agent_facts::input::render_note_references(&content.text) {
        sections.push(rendered);
    }
    if let Some(stage_ctx) = &content.stage_context {
        sections.push(
            maka_agent_facts::input::render_stage_context(stage_ctx).map_err(Error::Invalid)?,
        );
    }
    Ok(sections.join("\n\n"))
}

pub(crate) async fn prepare(
    store: &ArtifactStore,
    scope: &SessionScope,
    content: &maka_agent_facts::input::MessageInput,
    language: maka_agent_facts::language::Language,
    cancellation: &CancellationToken,
    material_root: &std::path::Path,
) -> Result<Materials, Error> {
    let mut materials = Materials {
        message: render_message_text(content, language)?,
        images: Vec::new(),
        files: Vec::new(),
        directory: None,
    };
    let mut materialized_files = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, attachment) in content.attachments.iter().flatten().enumerate() {
        let StorageRef::SessionFile {
            session_id,
            relative_path,
        } = &attachment.storage_ref
        else {
            return Err(Error::Invalid(
                "External agent attachment must be a session user upload".into(),
            ));
        };
        if session_id != &scope.session || !seen.insert(relative_path) {
            return Err(Error::Invalid(
                "External agent attachment must be a distinct upload owned by this session".into(),
            ));
        }
        let attachment = attachment.clone();
        let material_root = material_root.to_owned();
        let cancellation = cancellation.clone();
        // The artifact reader owns the blocking snapshot and all payload I/O;
        // metadata, source and digest are checked together, not in a second lookup.
        let (updated, local_file) = store
            .with_content(
                scope.clone(),
                relative_path.clone(),
                move |record, reader| -> Result<(Materials, Option<MaterializedFile>), Error> {
                    record
                        .validate_attachment(&attachment)
                        .map_err(|e| Error::Invalid(e.to_string()))?;
                    if record.source != ArtifactSource::UserUpload {
                        return Err(Error::Invalid(
                            "External agent attachment is not an immutable user upload".into(),
                        ));
                    }
                    let digest = record.summary.as_deref().ok_or_else(|| {
                        Error::Invalid("External agent upload digest missing".into())
                    })?;
                    let media = Media::classify(&attachment.mime_type, attachment.bytes);
                    let mut text = Vec::new();
                    let mut output = match media {
                        Media::InlineText => None,
                        Media::Image(extension) => {
                            let root =
                                canonical_material_dir(&mut materials.directory, &material_root)?;
                            let path =
                                root.join(format!("{}.{}", materials.images.len(), extension));
                            let file = std::fs::File::create_new(&path).map_err(io_error)?;
                            let utf8 =
                                path.clone().into_os_string().into_string().map_err(|_| {
                                    Error::Invalid("External agent image path is not UTF-8".into())
                                })?;
                            materials.images.push(Image {
                                path: utf8,
                                media_type: attachment.mime_type.clone(),
                            });
                            Some((file, path, None))
                        }
                        Media::LocalFile => {
                            let (file, path, utf8) = create_local_file(
                                &mut materials.directory,
                                &material_root,
                                index,
                                &attachment.name,
                            )?;
                            Some((file, path, Some(utf8)))
                        }
                    };
                    let mut hash = Sha256::new();
                    let mut remaining = attachment.bytes;
                    let mut buffer = [0u8; 64 * 1024];
                    while remaining > 0 {
                        if cancellation.is_cancelled() {
                            return Err(Error::Cancelled);
                        }
                        let length = remaining.min(buffer.len() as u64) as usize;
                        let chunk = &mut buffer[..length];
                        reader.read_exact(chunk).map_err(io_error)?;
                        hash.update(&*chunk);
                        match &mut output {
                            Some((file, _, _)) => file.write_all(chunk).map_err(io_error)?,
                            None => text.extend_from_slice(chunk),
                        }
                        remaining -= length as u64;
                    }
                    if format!("sha256:{}", hex::encode(hash.finalize())) != digest {
                        return Err(Error::Invalid(
                            "External agent upload digest mismatch".into(),
                        ));
                    }
                    let local_file = match output {
                        Some((mut file, path, Some(utf8))) => {
                            file.flush().map_err(io_error)?;
                            drop(file);
                            mark_read_only(&path)?;
                            Some(MaterializedFile {
                                name: attachment.name.clone(),
                                mime_type: attachment.mime_type.clone(),
                                bytes: attachment.bytes,
                                path: utf8,
                            })
                        }
                        Some((mut file, _, None)) => {
                            file.flush().map_err(io_error)?;
                            None
                        }
                        None => match String::from_utf8(text) {
                            Ok(text) if !text.contains('\0') => {
                                materials.message.push_str(&format!(
                                    "\n\n--- Attachment {} ({}) ---\n{}\n--- End attachment ---",
                                    serde_json::to_string(&attachment.name)
                                        .expect("attachment name"),
                                    attachment.mime_type,
                                    text,
                                ));
                                None
                            }
                            Ok(text) => Some(write_local_bytes(
                                &mut materials.directory,
                                &material_root,
                                index,
                                &attachment,
                                text.as_bytes(),
                            )?),
                            Err(error) => Some(write_local_bytes(
                                &mut materials.directory,
                                &material_root,
                                index,
                                &attachment,
                                error.as_bytes(),
                            )?),
                        },
                    };
                    Ok((materials, local_file))
                },
            )
            .await
            .map_err(|e| Error::Persistence(e.to_string()))?
            .ok_or_else(|| Error::Invalid("External agent user upload unavailable".into()))??;
        materials = updated;
        if let Some(local_file) = local_file {
            materialized_files.push(local_file);
        }
    }
    materials.files = materialized_files;
    if cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(materials)
}

fn ensure_directory<'a>(
    directory: &'a mut Option<PathBuf>,
    material_root: &std::path::Path,
) -> Result<&'a std::path::Path, Error> {
    if directory.is_none() {
        *directory = Some(
            tempfile::Builder::new()
                .prefix("maka-native-")
                .tempdir_in(material_root)
                .map_err(io_error)?
                .keep(),
        );
    }
    Ok(directory.as_deref().expect("material directory"))
}

fn canonical_material_dir(
    directory: &mut Option<PathBuf>,
    material_root: &std::path::Path,
) -> Result<PathBuf, Error> {
    let dir = ensure_directory(directory, material_root)?;
    maka_sandbox::canonical_policy_path(dir).map_err(io_error)
}

fn create_local_file(
    directory: &mut Option<PathBuf>,
    material_root: &std::path::Path,
    index: usize,
    original_name: &str,
) -> Result<(std::fs::File, PathBuf, String), Error> {
    let root = canonical_material_dir(directory, material_root)?;
    let files_dir = root.join("files");
    match std::fs::create_dir(&files_dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io_error(error)),
    }
    let slot_dir = files_dir.join(index.to_string());
    std::fs::create_dir(&slot_dir).map_err(io_error)?;
    let path = slot_dir.join(sanitize_attachment_filename(original_name));
    let file = std::fs::File::create_new(&path).map_err(io_error)?;
    let utf8 = path
        .clone()
        .into_os_string()
        .into_string()
        .map_err(|_| Error::Invalid("External agent attachment path is not UTF-8".into()))?;
    Ok((file, path, utf8))
}

fn write_local_bytes(
    directory: &mut Option<PathBuf>,
    material_root: &std::path::Path,
    index: usize,
    attachment: &maka_agent_facts::attachment::AttachmentRef,
    bytes: &[u8],
) -> Result<MaterializedFile, Error> {
    let (mut file, path, utf8) =
        create_local_file(directory, material_root, index, &attachment.name)?;
    file.write_all(bytes).map_err(io_error)?;
    file.flush().map_err(io_error)?;
    drop(file);
    mark_read_only(&path)?;
    Ok(MaterializedFile {
        name: attachment.name.clone(),
        mime_type: attachment.mime_type.clone(),
        bytes: attachment.bytes,
        path: utf8,
    })
}

fn mark_read_only(path: &std::path::Path) -> Result<(), Error> {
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

pub(crate) fn remove_materialized_dir(dir: &std::path::Path) -> Result<(), std::io::Error> {
    #[cfg(not(unix))]
    clear_readonly_tree(dir);
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(not(unix))]
fn clear_readonly_tree(path: &std::path::Path) {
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
    Error::Provider(format!("External agent attachment I/O failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialized_local_file_path_omits_windows_verbatim_prefix() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut dir = None;
        let (file, path, utf8) =
            create_local_file(&mut dir, root.path(), 0, "report.pdf").expect("create_local_file");
        assert!(
            !utf8.starts_with(r"\\?\"),
            "materialized attachment path must not contain Windows verbatim prefix: {utf8}"
        );
        assert!(path.is_file());
        assert!(std::path::Path::new(&utf8).is_file());
        drop(file);
        if let Some(materialized) = dir.as_deref() {
            remove_materialized_dir(materialized).expect("cleanup");
        }
    }
}
