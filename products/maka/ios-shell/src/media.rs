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

#[cfg(any(target_os = "ios", test))]
use crate::attachments::MAX_BYTES;
use nsh_core::element::blocking;
use nsh_core::{
    ImageData,
    element::{Instance, JsError, JsHost, JsOwned, Later, PropError, Ret, TsTypes},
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

#[cfg(target_os = "ios")]
mod ios;

fn error(message: impl ToString) -> JsError {
    JsError::Error(message.to_string())
}

struct StagedFile {
    _directory: TempDir,
    path: PathBuf,
}

impl StagedFile {
    fn new(name: &str) -> Result<Self, JsError> {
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

    #[cfg(any(target_os = "ios", test))]
    fn copy_from_provider(path: &Path) -> Result<Self, JsError> {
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

    #[cfg(target_os = "ios")]
    async fn write(name: String, blob: ImageData) -> Result<Self, JsError> {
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
        #[cfg(target_os = "ios")]
        return Later::new(ios::share(self.file.clone()));
        #[cfg(not(target_os = "ios"))]
        Later::new(async { Err::<(), _>(error("Sharing requires iOS")) })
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

pub(crate) fn document_name(mime: &str, name: &str) -> Option<String> {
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

#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) struct DocumentGallery {
    pub index: u32,
    pub count: u32,
    pub request: nsh_core::element::Callback<Option<u32>>,
    pub pages: tokio::sync::mpsc::Receiver<DocumentPage>,
}

#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) struct DocumentPage {
    pub index: u32,
    pub name: String,
    pub blob: ImageData,
    pub done: oneshot::Sender<Result<(), JsError>>,
}

#[cfg(target_os = "ios")]
async fn stage_document(name: String, blob: ImageData) -> Result<StagedFile, JsError> {
    if !(1..=32 * 1024 * 1024).contains(&blob.bytes().len()) {
        return Err(error("Invalid document size"));
    }
    StagedFile::write(name, blob).await
}

#[derive(Clone)]
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) enum PreviewItem {
    Document(String),
    Markup(&'static str),
}

pub(crate) struct PreviewResult(Option<nsh_core::picker::PickedFile>);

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

#[cfg(target_os = "ios")]
pub(crate) async fn preview_document(
    blob: ImageData,
    item: PreviewItem,
    cancel: CancellationToken,
    gallery: Option<DocumentGallery>,
) -> Result<PreviewResult, JsError> {
    if cancel.is_cancelled() {
        return Ok(PreviewResult(None));
    }
    let (name, editable) = match item {
        PreviewItem::Document(name) => (name, false),
        PreviewItem::Markup(name) => (name.into(), true),
    };
    let file = stage_document(name, blob).await?;
    let mut files =
        std::collections::VecDeque::from([(gallery.as_ref().map_or(0, |g| g.index), file)]);
    let result = ios::quick_look::show(&mut files, editable, cancel.clone(), gallery).await;
    blocking(move || {
        use std::io::Read;

        for (_, file) in files {
            file._directory.close().map_err(error)?;
        }
        let Some(copy) = result? else {
            return Ok(PreviewResult(None));
        };
        if cancel.is_cancelled() {
            return Ok(PreviewResult(None));
        }
        let mut bytes = Vec::new();
        copy.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        check_size(bytes.len() as u64)?;
        let image = nsh_platform_ios::prepare_image(bytes, "Markup", &Default::default())
            .filter(|image| image.size.width.0 > 0 && image.size.height.0 > 0)
            .ok_or_else(|| error("Invalid Markup image"))?;
        check_size(image.data.bytes().len() as u64)?;
        Ok(PreviewResult(Some(image)))
    })
    .await
    .map_err(error)?
}

#[cfg(not(target_os = "ios"))]
pub(crate) async fn preview_document(
    _: ImageData,
    _: PreviewItem,
    _: CancellationToken,
    _: Option<DocumentGallery>,
) -> Result<PreviewResult, JsError> {
    Err(error("Quick Look requires iOS"))
}

#[cfg(target_os = "ios")]
pub(crate) async fn share(blob: ImageData, name: String) -> Result<(), JsError> {
    ios::share(Arc::new(StagedFile::write(name, blob).await?)).await
}

#[cfg(not(target_os = "ios"))]
pub(crate) async fn share(_: ImageData, _: String) -> Result<(), JsError> {
    Err(error("Sharing requires iOS"))
}

pub(crate) struct MediaBlob {
    data: ImageData,
    mime: String,
}

impl Ret for MediaBlob {
    fn ts_type(_: &mut TsTypes) -> String {
        "Blob".into()
    }

    fn into_js(self, host: &dyn JsHost) -> Result<JsOwned<'_>, PropError> {
        Ok(JsOwned::new(host, host.new_blob(&self.data, &self.mime)?))
    }
}

#[cfg(any(target_os = "ios", test))]
fn check_size(size: u64) -> Result<(), JsError> {
    match size {
        0 => Err(error("Empty media")),
        n if n > MAX_BYTES as u64 => {
            Err(error("Media exceeds upload limit").with_code("too_large"))
        }
        _ => Ok(()),
    }
}

#[cfg(any(target_os = "ios", test))]
fn exported_video(path: &Path) -> Result<MediaBlob, JsError> {
    check_size(path.metadata().map_err(error)?.len())?;
    let bytes = std::fs::read(path).map_err(error)?;
    if bytes.get(4..8) != Some(b"ftyp")
        || !matches!(
            bytes.get(8..12),
            Some(b"mp41" | b"mp42" | b"isom" | b"avc1" | b"iso2" | b"iso5" | b"iso6" | b"M4V ")
        )
    {
        return Err(error("Expected an MPEG-4 movie"));
    }
    Ok(MediaBlob {
        data: ImageData::new(bytes),
        mime: "video/mp4".into(),
    })
}

#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
enum Source {
    Photo(MediaBlob),
    Video(Arc<StagedFile>),
}

struct Loaded {
    source: Source,
    metadata: Value,
}

struct Selection {
    #[cfg(target_os = "ios")]
    original: Option<Arc<StagedFile>>,
    #[cfg(target_os = "ios")]
    transfer: Option<objc2::rc::Retained<objc2_foundation::NSProgress>>,
    video: bool,
    name: String,
    loaded: Option<oneshot::Receiver<Result<Loaded, JsError>>>,
}

#[cfg(target_os = "ios")]
impl Drop for Selection {
    fn drop(&mut self) {
        if let Some(transfer) = &self.transfer {
            transfer.cancel();
        }
    }
}

#[nsh_core::element::class]
pub(crate) struct MediaPick {
    selection: Selection,
    source: Rc<OnceCell<Source>>,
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
        #[cfg(target_os = "ios")]
        let original = self.selection.original.clone();
        Later::new(async move {
            #[cfg(target_os = "ios")]
            if let Some(file) = original {
                return ios::share(file).await;
            }
            Err::<(), _>(error("No camera recording"))
        })
    }

    pub fn encode(&self) -> Later<MediaBlob> {
        let source = self.source.clone();
        let cancel = self.cancel.clone();
        Later::new(async move {
            match source.get().ok_or_else(|| error("Media not loaded"))? {
                Source::Photo(photo) => Ok(MediaBlob {
                    data: photo.data.clone(),
                    mime: photo.mime.clone(),
                }),
                Source::Video(file) => encode(file.clone(), cancel).await,
            }
        })
    }
}

#[cfg(target_os = "ios")]
async fn encode(file: Arc<StagedFile>, cancel: CancellationToken) -> Result<MediaBlob, JsError> {
    static EXPORT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = cancel
        .run_until_cancelled(EXPORT.acquire())
        .await
        .ok_or_else(|| error("Cancelled"))?
        .map_err(error)?;
    blocking(move || {
        let _permit = permit;
        ios::export(&file.path, cancel)
    })
    .await
    .map_err(error)?
}

#[cfg(not(target_os = "ios"))]
async fn encode(_: Arc<StagedFile>, _: CancellationToken) -> Result<MediaBlob, JsError> {
    Err(error("Video encoding requires iOS"))
}

#[cfg(target_os = "ios")]
pub(crate) async fn pick(camera: bool, limit: u32) -> Result<Vec<Instance<MediaPick>>, JsError> {
    if !(1..=4).contains(&limit) {
        return Err(error("Invalid media selection limit"));
    }
    Ok(ios::pick(camera, limit)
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

#[cfg(not(target_os = "ios"))]
pub(crate) async fn pick(_: bool, _: u32) -> Result<Vec<Instance<MediaPick>>, JsError> {
    Err(error("Media picker requires iOS"))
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

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn exported_mp4_brands_reach_the_host_as_video() {
        for brand in [b"mp42", b"iso5", b"iso6", b"M4V "] {
            let file = tempfile::NamedTempFile::new().unwrap();
            let mut bytes = b"\0\0\0\x14ftypmp42\0\0\0\0isom".to_vec();
            bytes[8..12].copy_from_slice(brand);
            std::fs::write(file.path(), &bytes).unwrap();
            let movie = exported_video(file.path()).unwrap();
            assert_eq!(
                maka_agent_facts::attachment::sniff_mime(movie.data.bytes()),
                Some("video/mp4")
            );
        }
    }

    #[test]
    fn only_nonempty_mp4_exports_within_upload_limit_are_admitted() {
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(exported_video(file.path()).is_err());
        for brand in [b"heic", b"qt  ", b"M4A "] {
            std::fs::write(file.path(), [b"\0\0\0\x14ftyp".as_slice(), brand].concat()).unwrap();
            assert!(exported_video(file.path()).is_err());
        }
        std::fs::write(file.path(), b"\0\0\0\x14ftypmp42\0\0\0\0isom").unwrap();
        assert_eq!(exported_video(file.path()).unwrap().mime, "video/mp4");
        assert!(check_size(MAX_BYTES as u64).is_ok());
        file.as_file().set_len(MAX_BYTES as u64 + 1).unwrap();
        assert_eq!(
            exported_video(file.path()).err().unwrap().code(),
            Some("too_large")
        );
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
