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

mod document_scan;
#[cfg(target_os = "ios")]
mod drag;

use crate::{
    bridge::AttachmentHost,
    media::{self, MediaPick, StagedFile, UploadFile},
};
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

pub(crate) const MAX_SIZE: nsh_core::ByteSize = nsh_core::ByteSize::mib(16);
pub(crate) const MAX_BYTES: usize = MAX_SIZE.bytes() as usize;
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

#[nsh_core::element::class]
struct DocumentPreview {
    pages: Option<tokio::sync::mpsc::Sender<media::DocumentPage>>,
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
    ) -> Result<Later<()>, JsError> {
        if index >= count {
            return Err(JsError::Error("Invalid document index".into()));
        }
        let (send, pages) = tokio::sync::mpsc::channel(1);
        self.pages = Some(send);
        let preview = media::preview_document(
            blob.0,
            self.item.clone(),
            self.cancel.clone(),
            Some(media::DocumentGallery {
                index,
                count,
                request,
                pages,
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
        let (done, result) = tokio::sync::oneshot::channel();
        self.pages
            .as_ref()
            .ok_or_else(|| JsError::Error("Missing gallery".into()))?
            .try_send(media::DocumentPage {
                index,
                name,
                blob: blob.0,
                done,
            })
            .map_err(|err| JsError::Error(err.to_string()))?;
        Ok(Later::new(async move {
            result
                .await
                .map_err(|err| JsError::Error(err.to_string()))?
        }))
    }
}

#[nsh_core::element::class]
struct IosAttachments {
    host: Option<AttachmentHost>,
    scan: Option<CancellationToken>,
    attempts: Attempts,
    slot: Arc<Semaphore>,
}

pub(crate) fn registry(host: Option<AttachmentHost>) -> Registry {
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
        #[cfg(target_os = "ios")]
        {
            Later::new(drag::reference(node, scope, key, event))
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (node, scope, key, event);
            Later::new(ready(Ok::<_, JsError>(())))
        }
    }

    pub fn image_drag(&self, node: NodeRef, blob: PickedBlob) -> Later<()> {
        #[cfg(target_os = "ios")]
        {
            Later::new(drag::image(node, blob.0))
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (node, blob);
            Later::new(ready(Ok::<_, JsError>(())))
        }
    }

    pub fn pick_media(&self, camera: bool, limit: u32) -> Later<Vec<Instance<MediaPick>>> {
        Later::new(media::pick(camera, limit))
    }

    pub fn supports_document(&self, mime_type: String) -> bool {
        media::document_suffix(&mime_type).is_some()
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
        #[cfg(not(target_os = "ios"))]
        {
            Later::new(ready(Ok::<_, JsError>(false)))
        }

        #[cfg(target_os = "ios")]
        Later::new(async {
            nsh_core::element::run_on_main_thread(|| {
                let view = objc2_ui_kit::UITextView::new(objc2::MainThreadMarker::new().unwrap());
                // SAFETY: iOS 15 standard edit action, with no sender.
                unsafe {
                    view.canPerformAction_withSender(objc2::sel!(captureTextFromCamera:), None)
                }
            })
            .await
            .map_err(|err| JsError::Error(err.to_string()))
        })
    }

    pub fn live_text(&self, image: nsh_core::element::NodeRef) {
        #[cfg(target_os = "ios")]
        drop(nsh_core::element::run_on_main_thread(move || {
            use objc2::MainThreadMarker;
            use objc2_ui_kit::UIView;

            unsafe extern "C" {
                fn maka_live_text(view: &UIView);
            }

            let mtm = MainThreadMarker::new().expect("NSH iOS main thread");
            if let Some(view) = nsh_platform_ios::native_view(mtm, image.0) {
                // SAFETY: Swift borrows this retained view on the main thread.
                unsafe { maka_live_text(&view) };
            }
        }));
        #[cfg(not(target_os = "ios"))]
        let _ = image;
    }

    pub fn scan_available(&self, sys: System) -> Later<bool> {
        if !sys.access.allows_picker() {
            return Later::new(ready(Ok::<_, JsError>(false)));
        }
        Later::new(document_scan::available())
    }

    pub fn scan_document(&mut self, sys: System) -> Result<Later<document_scan::Scan>, JsError> {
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
            document_scan::scan(cancel).await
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
        let runtime = host.runtime().clone();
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
        let name = match format.as_str() {
            "md" => "message.md",
            "txt" => "message.txt",
            _ => return Err(JsError::Type("Expected md or txt".into())),
        };
        if text.len() > share::MAX_TEXT_BYTES || text.trim().is_empty() {
            return Err(JsError::Range("Invalid export length".into()));
        }
        Ok(Later::new(share_document(name, text)))
    }
}

async fn share_document(name: &'static str, text: String) -> std::io::Result<bool> {
    // Only this newly written file can reach the sheet. JS never supplies or receives a path.
    let (dir, path) = blocking(move || {
        let mut builder = tempfile::Builder::new();
        builder.prefix("maka-export-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir()?;
        let path = dir.path().join(name);
        std::fs::write(&path, text)?;
        Ok::<_, std::io::Error>((dir, path))
    })
    .await??;
    let result = share::show(ShareRequest::new().file(path)).await;
    blocking(move || dir.close()).await??;
    result
        .map(|outcome| outcome.action == share::ShareAction::Shared)
        .map_err(std::io::Error::other)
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
