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

use crate::{
    bridge::AttachmentHost,
    media::{self, MediaPick, StagedFile, UploadFile},
    platform::attachment_platform,
};
use nsh_core::element::{JsHost, JsOwned, Ret};

pub struct Scan(pub Option<ImageData>);

impl Ret for Scan {
    fn ts_type(_: &mut TsTypes) -> String {
        "File | null".into()
    }

    fn into_js<'a>(self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let file = match self.0 {
            Some(data) => host.new_file(&data, "application/pdf", "Scan.pdf", None)?,
            None => host.null(),
        };
        Ok(JsOwned::new(host, file))
    }
}
use bytes::Bytes;
use maka_remote_client::{Attachments, ReadResource, RemoteClientError};
use nsh_core::{
    ImageData,
    element::{
        Arg, Callback, Instance, JsError, JsIn, JsKind, Later, NodeRef, PropError, Registry,
        System, TsTypes, blocking,
    },
};
use nsh_extra::share::{self, ShareRequest};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    future::ready,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

pub const MAX_SIZE: nsh_core::ByteSize = nsh_core::ByteSize::mib(16);
pub const MAX_BYTES: usize = MAX_SIZE.bytes() as usize;
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60);

struct PickedBlob(ImageData);

impl Arg for PickedBlob {
    fn ts_type(types: &mut TsTypes) -> String {
        <String as Arg>::ts_type(types)
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let url = <String as Arg>::from_js(value)?;
        value
            .host()
            .blob_bytes(&url)
            .map(Self)
            .ok_or_else(|| PropError("expected a live blob URL from this app".into()))
    }
}

impl AsRef<[u8]> for PickedBlob {
    fn as_ref(&self) -> &[u8] {
        self.0.bytes()
    }
}

enum UploadSource {
    Blob(PickedBlob),
    File(Arc<StagedFile>, usize),
}

impl Arg for UploadSource {
    fn ts_type(types: &mut TsTypes) -> String {
        format!("string | {}", <Instance<UploadFile> as Arg>::ts_type(types))
    }
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if matches!(value.kind(), JsKind::String) {
            return PickedBlob::from_js(value).map(Self::Blob);
        }
        let instance = Instance::<UploadFile>::from_js(value)?;
        if instance.is_disposed() {
            return Err(PropError("Disposed attachment".into()));
        }
        let (file, size) = instance.with(UploadFile::snapshot);
        Ok(Self::File(file, size))
    }
}

impl UploadSource {
    fn prepare(self, cancelled: impl Fn() -> bool) -> Result<(String, usize, ReadResource), Value> {
        use std::io::{Read, Seek};
        let mut digest = Sha256::new();
        let mut update = |part: &[u8]| {
            if cancelled() {
                return Err(status("not_submitted"));
            }
            digest.update(part);
            Ok(())
        };
        let (size, resource) = match self {
            Self::Blob(blob) => {
                let bytes = blob.as_ref();
                if bytes.len() > MAX_BYTES {
                    return Err(status("too_large"));
                }
                for part in bytes.chunks(64 * 1024) {
                    update(part)?;
                }
                (bytes.len(), ReadResource::binary(Bytes::from_owner(blob)))
            }
            Self::File(snapshot, size) => {
                let failed = |err: std::io::Error| {
                    log::warn!("read staged attachment: {err}");
                    status("not_submitted")
                };
                let mut file = snapshot.open().map_err(failed)?;
                let mut buffer = vec![0; 64 * 1024];
                let mut remaining = size;
                while remaining > 0 {
                    let len = buffer.len().min(remaining);
                    file.read_exact(&mut buffer[..len]).map_err(failed)?;
                    update(&buffer[..len])?;
                    remaining -= len;
                }
                if file.read(&mut [0]).map_err(failed)? != 0 {
                    return Err(status("not_submitted"));
                }
                file.rewind().map_err(failed)?;
                (size, ReadResource::file(file, size))
            }
        };
        Ok((
            format!("sha256:{}", hex::encode(digest.finalize())),
            size,
            resource,
        ))
    }
}

type Attempts = Arc<Mutex<BTreeMap<String, UploadState>>>;

#[derive(PartialEq, Eq)]
enum UploadPhase {
    Preparing,
    Confirming,
}

struct UploadState {
    cancel: CancellationToken,
    phase: UploadPhase,
}

struct UploadAttempt {
    attempts: Attempts,
    id: String,
    cancel: CancellationToken,
}

impl UploadAttempt {
    fn begin_confirm(&self) -> bool {
        let mut attempts = self.attempts.lock().expect("upload attempts");
        let state = attempts
            .get_mut(&self.id)
            .expect("registered upload attempt");
        if state.cancel.is_cancelled() {
            return false;
        }
        state.phase = UploadPhase::Confirming;
        true
    }
}

impl Drop for UploadAttempt {
    fn drop(&mut self) {
        self.attempts
            .lock()
            .expect("upload attempts")
            .remove(&self.id);
        self.cancel.cancel();
    }
}

struct GalleryPages {
    send: tokio::sync::mpsc::Sender<media::DocumentPage>,
    closed: CancellationToken,
}

impl GalleryPages {
    fn supply(
        &self,
        index: u32,
        name: String,
        blob: ImageData,
    ) -> Result<impl std::future::Future<Output = Result<(), JsError>> + 'static, JsError> {
        let closed = self.closed.clone();
        let (done, result) = tokio::sync::oneshot::channel();
        let result = if closed.is_cancelled() {
            None
        } else {
            match self.send.try_send(media::DocumentPage {
                index,
                name,
                blob,
                done,
            }) {
                Ok(()) => Some(result),
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) if closed.is_cancelled() => {
                    None
                }
                Err(err) => return Err(media::error(err)),
            }
        };
        Ok(async move {
            match result {
                None => Ok(()),
                Some(result) => match result.await {
                    Ok(result) => result,
                    Err(_) if closed.is_cancelled() => Ok(()),
                    Err(err) => Err(media::error(err)),
                },
            }
        })
    }
}

#[nsh_core::element::class]
struct DocumentPreview {
    pages: Option<GalleryPages>,

    item: media::PreviewItem,
    cancel: CancellationToken,
}

impl Drop for DocumentPreview {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[nsh_core::element::class]
impl DocumentPreview {
    pub fn present(&self, blob: PickedBlob) -> Later<media::PreviewResult> {
        Later::new(media::preview_document(
            blob.0,
            self.item.clone(),
            self.cancel.clone(),
            None,
        ))
    }

    pub fn present_gallery(
        &mut self,
        blob: PickedBlob,
        index: u32,
        count: u32,
        request: Callback<Option<u32>>,
        loading: String,
    ) -> Result<Later<()>, JsError> {
        if index >= count {
            return Err(JsError::Error("Invalid document index".into()));
        }
        let (send, pages) = tokio::sync::mpsc::channel(1);
        let closed = CancellationToken::new();
        self.pages = Some(GalleryPages {
            send,
            closed: closed.clone(),
        });
        let preview = media::preview_document(
            blob.0,
            self.item.clone(),
            self.cancel.clone(),
            Some(media::DocumentGallery {
                loading,
                index,
                count,
                request,
                pages,
                closed,
            }),
        );
        Ok(Later::new(async move { preview.await.map(|_| ()) }))
    }

    pub fn supply(
        &self,
        index: u32,
        blob: PickedBlob,
        mime_type: String,
        name: String,
    ) -> Result<Later<()>, JsError> {
        let name = media::document_name(&mime_type, &name)
            .ok_or_else(|| JsError::Error("Unsupported document".into()))?;
        let supply = self
            .pages
            .as_ref()
            .ok_or_else(|| JsError::Error("Missing gallery".into()))?
            .supply(index, name, blob.0)?;
        Ok(Later::new(supply))
    }
}

#[nsh_core::element::class]
struct IosAttachments {
    host: Option<AttachmentHost>,
    scan: Option<CancellationToken>,
    attempts: Attempts,
    slot: Arc<Semaphore>,
}

pub fn registry(host: Option<AttachmentHost>) -> Registry {
    let mut registry = Registry::ui_set("maka/host");
    let slot = Arc::new(Semaphore::new(1));
    registry.value("iosAttachments", move || {
        Instance::new(IosAttachments {
            host: host.clone(),
            scan: None,
            attempts: Default::default(),
            slot: slot.clone(),
        })
    });
    registry
}

impl Drop for IosAttachments {
    fn drop(&mut self) {
        self.cancel_scan();
        for state in self.attempts.lock().expect("upload attempts").values() {
            state.cancel.cancel();
        }
    }
}

struct UploadRequest {
    root: String,
    generation: u64,
    session: String,
    name: String,
    source: UploadSource,
}

#[nsh_core::element::class]
impl IosAttachments {
    pub fn reference_drag(
        &self,
        node: NodeRef,
        scope: String,
        key: String,
        event: Option<Callback<String>>,
    ) -> Later<()> {
        Later::new(attachment_platform().reference_drag(node, scope, key, event))
    }

    pub fn image_drag(&self, node: NodeRef, blob: PickedBlob) -> Later<()> {
        Later::new(attachment_platform().image_drag(node, blob.0))
    }

    pub fn pick_media(&self, camera: bool, limit: u32) -> Later<Vec<Instance<MediaPick>>> {
        Later::new(media::pick(camera, limit))
    }

    pub fn supports_document(&self, mime_type: String) -> bool {
        attachment_platform().supports_document_preview()
            && media::document_suffix(&mime_type).is_some()
    }

    pub fn pick_files(
        &self,
        sys: System,
        limit: u32,
        inline_bytes: usize,
    ) -> Result<Later<media::PickedFiles>, JsError> {
        if !sys.access.allows_picker() {
            return Err(JsError::access_denied(
                "Picker is not granted",
                "picker",
                "",
            ));
        }
        Ok(Later::new(media::pick_files(limit, inline_bytes)))
    }

    pub fn document_preview(
        &self,
        mime_type: String,
        name: String,
    ) -> Option<Instance<DocumentPreview>> {
        if !attachment_platform().supports_document_preview() {
            return None;
        }
        Some(Instance::new(DocumentPreview {
            pages: None,
            item: match mime_type.as_str() {
                "image/jpeg" => media::PreviewItem::Markup("Image.jpg"),
                "image/png" => media::PreviewItem::Markup("Image.png"),
                _ => media::PreviewItem::Document(media::document_name(&mime_type, &name)?),
            },
            cancel: CancellationToken::new(),
        }))
    }

    pub fn copy_model_invite(&self, sys: System, uri: String) -> Result<Later<()>, JsError> {
        if !sys.access.allows_clipboard() {
            return Err(JsError::access_denied(
                "Clipboard access is not granted",
                "clipboard",
                "",
            ));
        }
        if !crate::bridge::model_ticket(&uri) {
            return Err(JsError::Type("Invalid model invitation".into()));
        }
        Ok(Later::new(attachment_platform().copy_model_invite(uri)))
    }

    pub fn copy_png(&self, sys: System, blob: PickedBlob) -> Result<Later<()>, JsError> {
        if !sys.access.allows_clipboard() {
            return Err(JsError::access_denied(
                "Clipboard access is not granted",
                "clipboard",
                "",
            ));
        }
        if sys.clipboard_images == Some(false) {
            return Err(JsError::Error("Clipboard images are unavailable".into())
                .with_code(nsh_core::element::codes::UNAVAILABLE));
        }
        if !blob.as_ref().starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(JsError::Type("Expected a PNG image".into()));
        }
        if !attachment_platform().copy_png_supported() {
            return Err(JsError::Error(
                "Copying a PNG is unavailable on this platform".into(),
            ));
        }
        Ok(Later::new(attachment_platform().copy_png(blob.0)))
    }

    pub fn workspace_export(&self, name: String) -> Later<Instance<media::WorkspaceExport>> {
        media::workspace_export(name)
    }

    pub fn share(&self, blob: PickedBlob, name: String) -> Later<()> {
        Later::new(media::share(blob.0, name))
    }

    pub fn scan_text_available(&self, sys: System) -> Later<bool> {
        if !sys.access.allows_picker() {
            return Later::new(ready(Ok::<_, JsError>(false)));
        }
        Later::new(attachment_platform().scan_text_available())
    }

    pub fn live_text(&self, image: nsh_core::element::NodeRef) {
        attachment_platform().live_text(image);
    }

    pub fn scan_available(&self, sys: System) -> Later<bool> {
        if !sys.access.allows_picker() {
            return Later::new(ready(Ok::<_, JsError>(false)));
        }
        Later::new(attachment_platform().scan_available())
    }

    pub fn scan_document(&mut self, sys: System) -> Result<Later<Scan>, JsError> {
        if !sys.access.allows_picker() {
            return Err(JsError::access_denied(
                "Picker is not granted",
                "picker",
                "",
            ));
        }
        if self.scan.as_ref().is_some_and(|scan| !scan.is_cancelled()) {
            return Err(JsError::Error("A document scan is already active".into()));
        }
        let cancel = CancellationToken::new();
        self.scan = Some(cancel.clone());
        let guard = cancel.clone().drop_guard();
        Ok(Later::new(async move {
            let _guard = guard;
            attachment_platform().scan_document(cancel).await.map(Scan)
        }))
    }

    pub fn cancel_scan(&mut self) {
        if let Some(cancel) = self.scan.take() {
            cancel.cancel();
        }
    }

    pub fn upload(
        &self,
        root_id: String,
        generation: u64,
        session_id: String,
        attempt_id: String,
        name: String,
        source: UploadSource,
    ) -> Later<Value> {
        let Some(host) = self.host.clone() else {
            return Later::new(ready(Err("attachment Host is unavailable")));
        };
        let Some(runtime) = host.runtime() else {
            return Later::new(ready(Err("attachment Host is unavailable")));
        };
        let cancel = CancellationToken::new();
        {
            let mut attempts = self.attempts.lock().expect("upload attempts");
            match attempts.entry(attempt_id.clone()) {
                Entry::Occupied(_) => {
                    return Later::new(ready(Err("duplicate attachment attempt")));
                }
                Entry::Vacant(entry) => entry.insert(UploadState {
                    cancel: cancel.clone(),
                    phase: UploadPhase::Preparing,
                }),
            };
        }
        let attempt = UploadAttempt {
            attempts: self.attempts.clone(),
            id: attempt_id,
            cancel,
        };
        let task = runtime.spawn(upload(
            host,
            self.slot.clone(),
            attempt,
            UploadRequest {
                root: root_id,
                generation,
                session: session_id,
                name,
                source,
            },
        ));
        Later::new(async move { task.await.map_err(|err| err.to_string())? })
    }

    pub fn cancel(&self, attempt_id: String) {
        if let Some(state) = self
            .attempts
            .lock()
            .expect("upload attempts")
            .get(&attempt_id)
        {
            state.cancel.cancel();
        }
    }

    pub fn cancel_before_confirm(&self, attempt_id: String) {
        if let Some(state) = self
            .attempts
            .lock()
            .expect("upload attempts")
            .get(&attempt_id)
            && state.phase == UploadPhase::Preparing
        {
            state.cancel.cancel();
        }
    }

    pub fn export_diagnostics(&self, sys: System) -> Result<Later<bool>, JsError> {
        if !sys.access.allows_share() {
            return Err(JsError::access_denied(
                "Sharing is not granted",
                "share",
                "",
            ));
        }
        self.share_diagnostics(None)
    }

    pub fn export_text(
        &self,
        sys: System,
        format: String,
        text: String,
    ) -> Result<Later<bool>, JsError> {
        if !sys.access.allows_share() {
            return Err(JsError::access_denied(
                "Sharing is not granted",
                "share",
                "",
            ));
        }
        if text.len() > share::MAX_TEXT_BYTES || text.trim().is_empty() {
            return Err(JsError::Range("Invalid export length".into()));
        }
        let name = match format.as_str() {
            "md" => "message.md",
            "txt" => "message.txt",
            "diagnostics" => return self.share_diagnostics(Some(text)),
            _ => return Err(JsError::Type("Expected md, txt or diagnostics".into())),
        };
        Ok(Later::new(
            attachment_platform().export_text_file(name, text),
        ))
    }
}

impl IosAttachments {
    fn share_diagnostics(&self, filtered: Option<String>) -> Result<Later<bool>, JsError> {
        let host = self
            .host
            .clone()
            .ok_or_else(|| JsError::Error("Host unavailable".into()))?;
        Ok(Later::new(async move {
            let dir = host
                .export_diagnostics(filtered)
                .await
                .map_err(JsError::Error)?;
            share_export(dir, DIAGNOSTICS_FILE).await
        }))
    }
}

pub(crate) const DIAGNOSTICS_FILE: &str = "Maka-Diagnostics.txt";

pub(crate) fn export_directory(
    parent: &std::path::Path,
    prefix: &str,
) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

pub(crate) async fn share_document_default(
    name: &'static str,
    text: String,
) -> Result<bool, JsError> {
    // Only this newly written file can reach the sheet. JS never supplies or receives a path.
    let dir = blocking(move || {
        let dir = export_directory(&std::env::temp_dir(), "maka-export-")?;
        let path = dir.path().join(name);
        std::fs::write(&path, text)?;
        Ok::<_, std::io::Error>(dir)
    })
    .await
    .map_err(|err| JsError::Error(err.to_string()))?
    .map_err(|err| JsError::Error(err.to_string()))?;
    share_export(dir, name).await
}

async fn share_export(dir: tempfile::TempDir, name: &str) -> Result<bool, JsError> {
    let result = share::show(ShareRequest::new().file(dir.path().join(name))).await;
    blocking(move || dir.close())
        .await
        .map_err(|err| JsError::Error(err.to_string()))?
        .map_err(|err| JsError::Error(err.to_string()))?;
    result
        .map(|outcome| outcome.action == share::ShareAction::Shared)
        .map_err(|err| JsError::Error(err.to_string()))
}

fn status(kind: &str) -> Value {
    json!({"kind": kind})
}

async fn upload(
    host: AttachmentHost,
    slot: Arc<Semaphore>,
    attempt: UploadAttempt,
    request: UploadRequest,
) -> Result<Value, String> {
    let UploadRequest {
        root,
        generation,
        session,
        name,
        source,
    } = request;
    let cancelled = || status("cancelled");
    let Some(connection) = host.connection(&root, generation).await else {
        return Ok(status("not_submitted"));
    };
    let cancel = &attempt.cancel;
    let retired = connection.retired();
    let slot = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(cancelled()),
        _ = retired.cancelled() => return Ok(status("not_submitted")),
        slot = slot.acquire() => slot.expect("upload semaphore is never closed"),
    };
    host.upload_started(&attempt.id);
    let hash_cancel = cancel.clone();
    let hash_retired = retired.clone();
    let hashed = tokio::task::spawn_blocking(move || {
        source.prepare(|| hash_cancel.is_cancelled() || hash_retired.is_cancelled())
    });
    let prepare = async {
        let (digest, size, resource) = match hashed.await.map_err(|err| err.to_string())? {
            Ok(hashed) => hashed,
            Err(outcome) => return Ok(Err(outcome)),
        };
        let input = json!({
            "sessionId": session, "name": name, "bytes": size, "digest": digest,
        });
        let resources = Attachments::from([("file".into(), resource)]);
        Ok(connection
            .calls()
            .prepare_mutation("agent", "uploadAttachment", input, resources)
            .await
            .map_err(|err| {
                log::warn!("prepare attachment upload: {err}");
                status("not_submitted")
            }))
    };
    let prepared = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(cancelled()),
        _ = retired.cancelled() => return Ok(status("not_submitted")),
        result = tokio::time::timeout(UPLOAD_TIMEOUT, prepare) => match result {
            Ok(Ok(Ok(prepared))) => prepared,
            Ok(Ok(Err(outcome))) => return Ok(outcome),
            Ok(Err(err)) => return Err(err),
            Err(_) => return Ok(status("not_submitted")),
        },
    };
    let reference =
        serde_json::from_str(prepared.reference().get()).map_err(|err| err.to_string())?;
    if retired.is_cancelled() {
        return Ok(status("not_submitted"));
    }
    if !attempt.begin_confirm() {
        return Ok(cancelled());
    }
    // Once confirm starts, abandoning the wait cannot prove the write was not executed.
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(status("unconfirmed")),
        result = tokio::time::timeout(UPLOAD_TIMEOUT, prepared.confirm(|_| ready(()))) => result,
    };
    drop(slot);
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(RemoteClientError::MutationNotExecuted)) => Ok(status("not_submitted")),
        Ok(Err(RemoteClientError::MutationCleanup {
            diagnostic, result, ..
        })) => {
            log::warn!("attachment upload cleanup failed: {diagnostic}");
            match *result {
                Ok(value) => Ok(value),
                Err(RemoteClientError::MutationNotExecuted) => Ok(status("not_submitted")),
                Err(err) => {
                    log::warn!("recorded attachment upload failure: {err}");
                    Ok(status("unconfirmed"))
                }
            }
        }
        other => {
            match other {
                Ok(Err(err)) => log::warn!("confirm attachment upload: {err}"),
                Err(err) => log::warn!("confirm attachment upload: {err}"),
                Ok(Ok(_)) => unreachable!(),
            }
            Ok(recover(host, connection, &attempt, reference).await)
        }
    }
}

async fn recover(
    host: AttachmentHost,
    connection: crate::bridge::AttachmentConnection,
    attempt: &UploadAttempt,
    reference: Value,
) -> Value {
    let Some(reply) = host
        .receipt(connection, &attempt.id, reference, &attempt.cancel)
        .await
    else {
        return status("unconfirmed");
    };
    let outcome = &reply["receipt"]["outcome"];
    match outcome["kind"].as_str() {
        Some("not_executed") => status("not_submitted"),
        Some("returned") if outcome["result"]["kind"] == "success" => {
            outcome["result"]["value"].clone()
        }
        _ => status("unconfirmed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::{
        access::{Access, Capabilities},
        element::{ErrorClass, codes},
    };

    const PNG_HEADER: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn gallery_pages() -> (
        GalleryPages,
        tokio::sync::mpsc::Receiver<media::DocumentPage>,
    ) {
        let (send, pages) = tokio::sync::mpsc::channel(1);
        (
            GalleryPages {
                send,
                closed: CancellationToken::new(),
            },
            pages,
        )
    }

    fn page(
        pages: &GalleryPages,
    ) -> Result<impl std::future::Future<Output = Result<(), JsError>> + 'static, JsError> {
        pages.supply(1, "page.pdf".into(), ImageData::new(b"pdf"))
    }

    #[test]
    fn document_gallery_dismissal_settles_queued_and_late_pages_without_crossing_presentations() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (pages, receiver) = gallery_pages();
            let pending = page(&pages).unwrap();
            pages.closed.cancel();
            // A late supply can race with both a full queue and receiver teardown.
            assert!(page(&pages).unwrap().await.is_ok());
            drop(receiver);
            assert!(pending.await.is_ok());
            assert!(page(&pages).unwrap().await.is_ok());

            let (other, receiver) = gallery_pages();
            drop(receiver);
            assert!(page(&other).is_err());
        });
    }

    #[test]
    fn document_gallery_retry_does_not_close_the_previous_presentation() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (first, receiver) = gallery_pages();
            let failed = page(&first).unwrap();
            drop(receiver);

            let (second, mut receiver) = gallery_pages();
            let retry = page(&second).unwrap();
            receiver.recv().await.unwrap().done.send(Ok(())).unwrap();
            second.closed.cancel();
            assert!(retry.await.is_ok());
            assert!(failed.await.is_err());
        });
    }

    #[test]
    fn document_gallery_preserves_page_errors_and_unexpected_channel_failures() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (pages, mut receiver) = gallery_pages();
            let pending = page(&pages).unwrap();
            assert!(page(&pages).is_err(), "a full queue is not a dismissal");
            let request = receiver.recv().await.unwrap();
            request
                .done
                .send(Err(media::error("stage failed")))
                .unwrap();
            pages.closed.cancel();
            assert!(format!("{:?}", pending.await.unwrap_err()).contains("stage failed"));

            let (pages, receiver) = gallery_pages();
            let pending = page(&pages).unwrap();
            drop(receiver);
            assert!(pending.await.is_err());
            assert!(page(&pages).is_err());
        });
    }

    fn test_attachments() -> IosAttachments {
        IosAttachments {
            host: None,
            scan: None,
            attempts: Default::default(),
            slot: Arc::new(Semaphore::new(1)),
        }
    }

    fn system_with_clipboard(allowed: bool, images: Option<bool>) -> System {
        let mut declared = Capabilities::all();
        declared.clipboard = allowed;
        let mut sys = System::default();
        sys.access = Arc::new(Access {
            declared,
            granted: None,
        });
        sys.clipboard_images = images;
        sys
    }

    #[test]
    fn copy_png_denies_when_clipboard_access_is_denied() {
        let attachments = test_attachments();
        let sys = system_with_clipboard(false, Some(true));
        let err = match attachments.copy_png(sys, PickedBlob(ImageData::new(PNG_HEADER))) {
            Ok(_) => panic!("expected access denied"),
            Err(err) => err,
        };
        match err {
            JsError::Fields(fields) => {
                assert_eq!(fields.class, ErrorClass::Error);
                assert_eq!(fields.field("code"), Some(&json!(codes::ACCESS_DENIED)));
                assert_eq!(fields.field("permission"), Some(&json!("clipboard")));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn copy_png_rejects_when_clipboard_images_unavailable() {
        let attachments = test_attachments();
        let sys = system_with_clipboard(true, Some(false));
        let err = match attachments.copy_png(sys, PickedBlob(ImageData::new(PNG_HEADER))) {
            Ok(_) => panic!("expected unavailable error"),
            Err(err) => err,
        };
        match err {
            JsError::Fields(fields) => {
                assert_eq!(fields.class, ErrorClass::Error);
                assert_eq!(fields.field("code"), Some(&json!(codes::UNAVAILABLE)));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn copy_png_rejects_non_png_magic_header() {
        let attachments = test_attachments();
        for invalid in [
            b"\xff\xd8\xff\xe0jpeg".as_slice(),
            b"\x89PNG\r\n".as_slice(),
        ] {
            let sys = system_with_clipboard(true, Some(true));
            let err = match attachments.copy_png(sys, PickedBlob(ImageData::new(invalid))) {
                Ok(_) => panic!("expected type error for non-PNG header"),
                Err(err) => err,
            };
            assert!(matches!(err, JsError::Type(_)), "unexpected error: {err:?}");
        }

        {
            let sys = system_with_clipboard(true, Some(true));
            let err = match attachments.copy_png(sys, PickedBlob(ImageData::new(PNG_HEADER))) {
                Ok(_) => panic!("expected non-iOS error"),
                Err(err) => err,
            };
            assert!(
                matches!(err, JsError::Error(_)),
                "unexpected error: {err:?}"
            );
        }
    }
}
