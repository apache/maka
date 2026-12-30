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

use crate::attachments::MAX_BYTES;
use nsh_core::{
    ImageData,
    element::{
        ClassDef, Instance, JsError, JsHost, JsOwned, Later, PropError, Ret, TsTypes, blocking,
    },
};
use serde_json::Value;
use std::{
    cell::OnceCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::platform::attachment_platform;

pub fn error(message: impl ToString) -> JsError {
    JsError::Error(message.to_string())
}

pub struct StagedFile {
    _directory: TempDir,
    path: PathBuf,
}

impl StagedFile {
    pub fn new(name: &str) -> Result<Self, JsError> {
        if Path::new(name).file_name().and_then(|s| s.to_str()) != Some(name)
            || name.contains(['\\', ':'])
            || name.chars().any(char::is_control)
        {
            return Err(error("Invalid attachment name"));
        }
        let directory = tempfile::tempdir().map_err(error)?;
        let path = directory.path().join(name);
        Ok(Self {
            _directory: directory,
            path,
        })
    }

    pub fn close(self) -> std::io::Result<()> {
        self._directory.close()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn copy_from_provider(path: &Path) -> Result<Self, JsError> {
        // PHPicker lends the URL only until its callback returns. Keep the actual
        // container extension for AVFoundation, not the eventual export's suffix.
        let name = Path::new("input").with_extension(path.extension().unwrap_or_default());
        let name = name
            .to_str()
            .ok_or_else(|| error("Invalid media extension"))?;
        let file = Self::new(name)?;
        std::fs::copy(path, &file.path).map_err(error)?;
        Ok(file)
    }

    pub async fn write(name: String, blob: ImageData) -> Result<Self, JsError> {
        blocking(move || {
            let file = Self::new(&name)?;
            std::fs::write(&file.path, blob.bytes()).map_err(error)?;
            Ok(file)
        })
        .await
        .map_err(error)?
    }
}

// Stage one Host range at a time: sharing a workspace file must not allocate
// the whole document in the UI VM or consume the attachment preview cache.
#[nsh_core::element::class]
pub(crate) struct WorkspaceExport {
    file: Arc<StagedFile>,
}

pub(crate) fn workspace_export(name: String) -> Later<Instance<WorkspaceExport>> {
    Later::new(async move {
        let file = blocking(move || StagedFile::new(&name))
            .await
            .map_err(error)??;
        Ok::<_, JsError>(Instance::new(WorkspaceExport {
            file: Arc::new(file),
        }))
    })
}

#[nsh_core::element::class]
impl WorkspaceExport {
    pub fn append(&self, data: String, length: u32) -> Later<()> {
        let file = self.file.clone();
        Later::new(async move {
            blocking(move || {
                use std::io::Write;
                let bytes =
                    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
                        .map_err(error)?;
                if bytes.len() != length as usize {
                    return Err(error("Invalid workspace file range length"));
                }
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&file.path)
                    .and_then(|mut out| out.write_all(&bytes))
                    .map_err(error)
            })
            .await
            .map_err(error)?
        })
    }

    pub fn share(&self) -> Later<()> {
        Later::new(attachment_platform().share_workspace_export(self.file.clone()))
    }
}

pub(crate) fn document_suffix(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/pdf" => "pdf",
        "text/plain" | "text/markdown" | "text/csv" | "application/json" => "txt",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        _ => return None,
    })
}

pub fn document_name(mime: &str, name: &str) -> Option<String> {
    let suffix = document_suffix(mime)?;
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.trim_matches([' ', '.']))
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 240
                && !s.contains(['\\', ':'])
                && !s.chars().any(char::is_control)
        })
        .unwrap_or("Document");
    Some(format!("{stem}.{suffix}"))
}

pub struct DocumentGallery {
    pub loading: String,
    pub index: u32,
    pub count: u32,
    pub request: nsh_core::element::Callback<Option<u32>>,
    pub pages: tokio::sync::mpsc::Receiver<DocumentPage>,
    pub closed: CancellationToken,
}

pub struct DocumentPage {
    pub index: u32,
    pub name: String,
    pub blob: ImageData,
    pub done: oneshot::Sender<Result<(), JsError>>,
}

#[derive(Clone)]
pub enum PreviewItem {
    Document(String),
    Markup(&'static str),
}

pub struct PreviewResult(pub Option<nsh_core::picker::PickedFile>);

impl Ret for PreviewResult {
    fn ts_type(_: &mut TsTypes) -> String {
        "File | null".into()
    }

    fn into_js(self, host: &dyn JsHost) -> Result<JsOwned<'_>, PropError> {
        let value = match self.0 {
            Some(file) => host.new_file(&file.data, &file.mime, &file.name, None)?,
            None => host.null(),
        };
        Ok(JsOwned::new(host, value))
    }
}

pub(crate) async fn preview_document(
    blob: ImageData,
    item: PreviewItem,
    cancel: CancellationToken,
    gallery: Option<DocumentGallery>,
) -> Result<PreviewResult, JsError> {
    attachment_platform()
        .preview_document(blob, item, gallery, cancel)
        .await
}

pub(crate) async fn share(blob: ImageData, name: String) -> Result<(), JsError> {
    attachment_platform().share_blob(blob, name).await
}

pub struct MediaBlob {
    pub data: ImageData,
    pub mime: String,
}

impl Ret for MediaBlob {
    fn ts_type(_: &mut TsTypes) -> String {
        "Blob".into()
    }

    fn into_js(self, host: &dyn JsHost) -> Result<JsOwned<'_>, PropError> {
        Ok(JsOwned::new(host, host.new_blob(&self.data, &self.mime)?))
    }
}

pub fn check_size(size: u64) -> Result<(), JsError> {
    match size {
        0 => Err(error("Empty media")),
        n if n > MAX_BYTES as u64 => {
            Err(error("Media exceeds upload limit").with_code("too_large"))
        }
        _ => Ok(()),
    }
}

#[nsh_core::element::class]
pub struct UploadFile {
    file: Arc<StagedFile>,
    name: String,
    mime: &'static str,
    size: usize,
    preview: CancellationToken,
}

impl Drop for UploadFile {
    fn drop(&mut self) {
        self.preview.cancel();
    }
}

#[nsh_core::element::class]
impl UploadFile {
    #[getter]
    pub fn name(&self) -> String {
        self.name.clone()
    }
    #[getter]
    pub fn mime(&self) -> String {
        self.mime.to_owned()
    }
    #[getter]
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn present(&self) -> Later<()> {
        let file = self.file.clone();
        let mime = self.mime;
        let name = self.name.clone();
        let cancel = self.preview.clone();
        Later::new(async move {
            attachment_platform()
                .present_staged(file, mime, name, cancel)
                .await
        })
    }
}

impl UploadFile {
    pub(crate) fn snapshot(&self) -> (Arc<StagedFile>, usize) {
        (self.file.clone(), self.size)
    }
}

impl StagedFile {
    pub(crate) fn open(&self) -> std::io::Result<std::fs::File> {
        std::fs::File::open(&self.path)
    }
}

pub struct PickedFiles(pub Vec<Picked>);

pub enum Picked {
    Small(String, &'static str, ImageData),
    Staged(UploadFile),
}

impl Ret for PickedFiles {
    fn ts_type(types: &mut TsTypes) -> String {
        format!(
            "(File | {})[]",
            <Instance<UploadFile> as Ret>::ts_type(types)
        )
    }
    fn classes(out: &mut Vec<&'static ClassDef>) {
        <Instance<UploadFile> as Ret>::classes(out);
    }
    fn into_js(self, host: &dyn JsHost) -> Result<JsOwned<'_>, PropError> {
        let mut items = Vec::with_capacity(self.0.len());
        for file in self.0 {
            items.push(match file {
                Picked::Small(name, mime, data) => {
                    JsOwned::new(host, host.new_file(&data, mime, &name, None)?)
                }
                Picked::Staged(file) => Instance::new(file).into_js(host)?,
            });
        }
        let raws = items.into_iter().map(JsOwned::into_raw).collect();
        Ok(JsOwned::new(host, host.new_array(raws)?))
    }
}

fn picked_file(path: PathBuf, inline_left: &mut usize) -> Result<Picked, JsError> {
    use std::io::Read;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| error("Invalid file name"))?
        .to_owned();
    let mut options = std::fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut input = options.read(true).open(&path).map_err(error)?;
    let meta = input.metadata().map_err(error)?;
    if !meta.is_file() {
        return Err(error("Expected a regular file"));
    }
    let size = usize::try_from(meta.len()).map_err(error)?;
    let mime = nsh_core::picker::mime_for_file(&name, &[]);
    // Preserve small inline previews without multiplying memory by the batch size.
    if size <= MAX_BYTES && size <= *inline_left && !mime.starts_with("video/") {
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes).map_err(error)?;
        if input.read(&mut [0]).map_err(error)? != 0 {
            return Err(error("Picked file changed"));
        }
        let mime = nsh_core::picker::mime_for_file(&name, &bytes);
        let Some(data) = attachment_platform().reserve_inline_bytes(bytes) else {
            use std::io::{Seek, SeekFrom};
            input.seek(SeekFrom::Start(0)).map_err(error)?;
            return stage_pick(input, name, mime, size);
        };
        *inline_left -= size;
        return Ok(Picked::Small(name, mime, data));
    }
    stage_pick(input, name, mime, size)
}

fn stage_pick(
    input: std::fs::File,
    name: String,
    mime: &'static str,
    size: usize,
) -> Result<Picked, JsError> {
    use std::io::Read;
    let file = StagedFile::new(&name)?;
    let mut output = std::fs::File::create(&file.path).map_err(error)?;
    if std::io::copy(
        &mut input.take((size as u64).saturating_add(1)),
        &mut output,
    )
    .map_err(error)?
        != size as u64
    {
        return Err(error("Picked file changed"));
    }
    Ok(Picked::Staged(UploadFile {
        file: Arc::new(file),
        preview: CancellationToken::new(),
        name,
        mime,
        size,
    }))
}

pub(crate) async fn pick_files(limit: u32, inline_left: usize) -> Result<PickedFiles, JsError> {
    attachment_platform().pick_files(limit, inline_left).await
}

pub async fn pick_files_default(
    limit: u32,
    mut inline_left: usize,
) -> Result<PickedFiles, JsError> {
    if !(1..=nsh_core::picker::MAX_PICKED).contains(&limit) {
        return Err(error("Invalid file selection limit"));
    }
    let dialog = nsh_core::file_dialog::FileDialog::new();
    let paths = if limit == 1 {
        dialog
            .open_file()
            .await
            .map_err(error)?
            .into_iter()
            .collect()
    } else {
        dialog.open_files().await.map_err(error)?
    };
    if paths.len() > limit as usize {
        return Err(error("Too many files selected").with_code("batch_limit"));
    }
    blocking(move || {
        paths
            .into_iter()
            .map(|path| picked_file(path, &mut inline_left))
            .collect::<Result<Vec<_>, _>>()
            .map(PickedFiles)
    })
    .await
    .map_err(error)?
}

pub fn pick_from_reader<R: std::io::Read>(
    name: String,
    reader: &mut R,
    inline_left: &mut usize,
) -> Result<Picked, JsError> {
    use std::io::{Read, Write};
    let guess = nsh_core::picker::mime_for_file(&name, &[]);
    let inline_cap = (*inline_left).min(MAX_BYTES);
    // Read up to inline_cap + 1 bytes first to decide inline vs staged without buffering huge files.
    if inline_cap > 0 && !guess.starts_with("video/") {
        let mut head = Vec::new();
        reader
            .by_ref()
            .take((inline_cap as u64).saturating_add(1))
            .read_to_end(&mut head)
            .map_err(error)?;
        if head.len() <= inline_cap {
            let size = head.len();
            let mime = nsh_core::picker::mime_for_file(&name, &head);
            if !mime.starts_with("video/") {
                if let Some(data) = attachment_platform().reserve_inline_bytes(head.clone()) {
                    *inline_left -= size;
                    return Ok(Picked::Small(name, mime, data));
                }
            }
            let file = StagedFile::new(&name)?;
            std::fs::write(&file.path, &head).map_err(error)?;
            return Ok(Picked::Staged(UploadFile {
                file: Arc::new(file),
                preview: CancellationToken::new(),
                name,
                mime,
                size,
            }));
        }
        // Exceeded inline budget: stream head + remainder directly into a staged file up to MAX_BYTES.
        let file = StagedFile::new(&name)?;
        let mime = nsh_core::picker::mime_for_file(&name, &head);
        let mut output = std::fs::File::create(&file.path).map_err(error)?;
        output.write_all(&head).map_err(error)?;
        let extra = std::io::copy(
            &mut reader
                .by_ref()
                .take((MAX_BYTES.saturating_sub(head.len()) as u64).saturating_add(1)),
            &mut output,
        )
        .map_err(error)?;
        let total = (head.len() as u64).saturating_add(extra);
        check_size(total)?;
        return Ok(Picked::Staged(UploadFile {
            file: Arc::new(file),
            preview: CancellationToken::new(),
            name,
            mime,
            size: usize::try_from(total).map_err(error)?,
        }));
    }
    // No inline budget left or video: stream directly into a staged file with MAX_BYTES cap.
    let mut probe = [0u8; 64];
    let mut probed = 0;
    while probed < probe.len() {
        let n = reader.read(&mut probe[probed..]).map_err(error)?;
        if n == 0 {
            break;
        }
        probed += n;
    }
    let mime = nsh_core::picker::mime_for_file(&name, &probe[..probed]);
    let file = StagedFile::new(&name)?;
    let mut output = std::fs::File::create(&file.path).map_err(error)?;
    output.write_all(&probe[..probed]).map_err(error)?;
    let extra = std::io::copy(
        &mut reader
            .by_ref()
            .take((MAX_BYTES.saturating_sub(probed) as u64).saturating_add(1)),
        &mut output,
    )
    .map_err(error)?;
    let total = (probed as u64).saturating_add(extra);
    check_size(total)?;
    Ok(Picked::Staged(UploadFile {
        file: Arc::new(file),
        preview: CancellationToken::new(),
        name,
        mime,
        size: usize::try_from(total).map_err(error)?,
    }))
}

pub fn exported_video(file: StagedFile) -> Result<UploadFile, JsError> {
    use std::io::Read;
    let mut input = file.open().map_err(error)?;
    let size = usize::try_from(input.metadata().map_err(error)?.len()).map_err(error)?;
    let mut bytes = [0; 12];
    input.read_exact(&mut bytes).map_err(error)?;
    if &bytes[4..8] != b"ftyp"
        || !matches!(
            &bytes[8..12],
            b"mp41" | b"mp42" | b"isom" | b"avc1" | b"iso2" | b"iso5" | b"iso6" | b"M4V "
        )
    {
        return Err(error("Expected an MPEG-4 movie"));
    }
    Ok(UploadFile {
        file: Arc::new(file),
        preview: CancellationToken::new(),
        name: "clip.mp4".into(),
        mime: "video/mp4",
        size,
    })
}

pub enum MediaSource {
    Photo(MediaBlob),
    Video(Arc<StagedFile>),
}

pub struct MediaLoaded {
    pub source: MediaSource,
    pub metadata: Value,
}

pub struct MediaSelection {
    pub original: Option<Arc<StagedFile>>,
    pub on_drop: Option<Box<dyn FnOnce() + Send>>,
    pub video: bool,
    pub name: String,
    pub loaded: Option<oneshot::Receiver<Result<MediaLoaded, JsError>>>,
}

impl Drop for MediaSelection {
    fn drop(&mut self) {
        if let Some(on_drop) = self.on_drop.take() {
            on_drop();
        }
    }
}

#[nsh_core::element::class]
pub(crate) struct MediaPick {
    selection: MediaSelection,
    source: Rc<OnceCell<MediaSource>>,
    cancel: CancellationToken,
}

impl Drop for MediaPick {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[nsh_core::element::class]
impl MediaPick {
    #[getter]
    pub fn video(&self) -> bool {
        self.selection.video
    }

    #[getter]
    pub fn name(&self) -> String {
        self.selection.name.clone()
    }

    pub fn load(&mut self) -> Later<Value> {
        let source = self.source.clone();
        let loaded = self.selection.loaded.take();
        let cancel = self.cancel.clone();
        Later::new(async move {
            let loaded = cancel
                .run_until_cancelled(loaded.ok_or_else(|| error("Already loaded"))?)
                .await
                .ok_or_else(|| error("Cancelled"))?
                .map_err(error)??;
            source
                .set(loaded.source)
                .map_err(|_| error("Already loaded"))?;
            Ok::<_, JsError>(loaded.metadata)
        })
    }

    pub fn share_original(&self) -> Later<()> {
        let original = self.selection.original.clone();
        Later::new(async move {
            if let Some(file) = original {
                return attachment_platform().share_staged(file).await;
            }
            Err::<(), _>(error("No camera recording"))
        })
    }

    pub fn photo(&self) -> Result<MediaBlob, JsError> {
        match self.source.get() {
            Some(MediaSource::Photo(photo)) => Ok(MediaBlob {
                data: photo.data.clone(),
                mime: photo.mime.clone(),
            }),
            _ => Err(error("Photo not loaded")),
        }
    }

    pub fn encode(&self) -> Later<Instance<UploadFile>> {
        let source = self.source.clone();
        let cancel = self.cancel.clone();
        Later::new(async move {
            let Some(MediaSource::Video(file)) = source.get() else {
                return Err(error("Video not loaded"));
            };
            attachment_platform()
                .encode_video(file.clone(), cancel)
                .await
                .map(Instance::new)
        })
    }
}

pub(crate) async fn pick(camera: bool, limit: u32) -> Result<Vec<Instance<MediaPick>>, JsError> {
    if !(1..=nsh_core::picker::MAX_PICKED).contains(&limit) {
        return Err(error("Invalid media selection limit"));
    }
    Ok(attachment_platform()
        .pick_media(camera, limit)
        .await?
        .into_iter()
        .map(|selection| {
            Instance::new(MediaPick {
                selection,
                source: Rc::default(),
                cancel: CancellationToken::new(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_a_local_basename_and_the_allowed_mime_extension() {
        assert_eq!(
            document_name("application/pdf", "../Report.html").as_deref(),
            Some("Report.pdf")
        );
        assert_eq!(
            document_name("text/plain", "a:b.txt").as_deref(),
            Some("Document.txt")
        );
        assert_eq!(document_name("text/html", "Report.pdf"), None);
    }

    #[test]
    fn provider_movie_survives_callback_cleanup_with_its_container_extension() {
        for name in ["movie.MOV", "movie.mp4", "movie.m4v"] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join(name);
            std::fs::write(&path, b"movie").unwrap();
            let staged = StagedFile::copy_from_provider(&path).unwrap();
            directory.close().unwrap();
            assert_eq!(staged.path.extension(), path.extension());
            assert_eq!(std::fs::read(&staged.path).unwrap(), b"movie");
        }
    }

    #[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
    #[test]
    fn exported_mp4_brands_reach_the_host_as_video() {
        for brand in [b"mp42", b"iso5", b"iso6", b"M4V "] {
            let file = StagedFile::new("clip.mp4").unwrap();
            let mut bytes = b"\0\0\0\x14ftypmp42\0\0\0\0isom".to_vec();
            bytes[8..12].copy_from_slice(brand);
            std::fs::write(&file.path, &bytes).unwrap();
            let movie = exported_video(file).unwrap();
            assert_eq!(
                maka_agent_facts::attachment::sniff_mime(&std::fs::read(&movie.file.path).unwrap()),
                Some("video/mp4")
            );
        }
    }

    #[test]
    fn only_nonempty_mp4_exports_are_admitted_and_large_movies_remain_staged() {
        let empty = StagedFile::new("empty.mp4").unwrap();
        std::fs::File::create(&empty.path).unwrap();
        assert!(exported_video(empty).is_err());
        for brand in [b"heic", b"qt  ", b"M4A "] {
            let file = StagedFile::new("clip.mp4").unwrap();
            std::fs::write(&file.path, [b"\0\0\0\x14ftyp".as_slice(), brand].concat()).unwrap();
            assert!(exported_video(file).is_err());
        }
        let file = StagedFile::new("clip.mp4").unwrap();
        std::fs::write(&file.path, b"\0\0\0\x14ftypmp42\0\0\0\0isom").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file.path)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        let path = file.path.clone();
        let movie = exported_video(file).unwrap();
        assert_eq!(movie.mime, "video/mp4");
        assert_eq!(movie.size, MAX_BYTES + 1);
        let (snapshot, _) = movie.snapshot();
        drop(movie);
        assert!(path.exists());
        drop(snapshot);
        assert!(!path.exists());
        assert!(check_size(MAX_BYTES as u64).is_ok());
        assert_eq!(
            check_size(MAX_BYTES as u64 + 1).unwrap_err().code(),
            Some("too_large")
        );
    }

    #[test]
    fn picker_charges_only_inline_files_and_stages_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("document.pdf");
        std::fs::write(&path, b"test").unwrap();
        let movie = dir.path().join("small.mov");
        std::fs::write(&movie, b"movie").unwrap();
        let mut left = 9;
        assert!(matches!(
            picked_file(movie, &mut left).unwrap(),
            Picked::Staged(_)
        ));
        assert_eq!(left, 9);
        for _ in 0..2 {
            let Picked::Small(_, mime, bytes) = picked_file(path.clone(), &mut left).unwrap()
            else {
                panic!("expected inline file");
            };
            assert_eq!(mime, "application/pdf");
            assert_eq!(bytes.bytes(), b"test");
        }
        let Picked::Staged(file) = picked_file(path.clone(), &mut left).unwrap() else {
            panic!("expected file-backed overflow");
        };
        assert_eq!(left, 1);
        std::fs::write(&path, b"changed").unwrap();
        assert_eq!(std::fs::read(&file.file.path).unwrap(), b"test");
        #[cfg(unix)]
        {
            let alias = dir.path().join("alias");
            std::os::unix::fs::symlink(path, &alias).unwrap();
            assert!(picked_file(alias, &mut left).is_err());
        }
    }

    #[test]
    fn share_names_cannot_escape_staging() {
        for name in [
            "",
            ".",
            "..",
            "/private/file",
            "../secret",
            "a/b",
            "a\\b",
            "x\0.mp4",
        ] {
            assert!(StagedFile::new(name).is_err());
        }
    }
}
