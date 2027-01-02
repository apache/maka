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

use crate::media::{
    DocumentGallery, MediaSelection, PreviewItem, PreviewResult, StagedFile, UploadFile,
};
use maka_remote_client::DeviceIdentity;
use nsh_core::{
    ImageData,
    element::{Callback, JsError, NodeRef},
};
use std::{
    future::Future,
    path::Path,
    pin::Pin,
    sync::{Arc, OnceLock},
};
use tokio_util::sync::CancellationToken;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

pub enum ActivityControl {
    Reconcile,
    HidePortrait,
    AllowDetails,
    HideDetails,
    Clear,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActivityPortraitSource {
    Automatic,
    Device,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityHostGroup {
    pub count: i32,
    pub waiting: u8,
    pub presets: Vec<u8>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct IslandTask {
    pub title: String,
    pub computer: String,
    pub waiting: bool,
}

impl IslandTask {
    pub(crate) fn valid(&self, running: i32, waiting: i32) -> bool {
        (running > 0 || self.waiting && waiting > 0)
            && (1..=48).contains(&self.title.len())
            && (1..=28).contains(&self.computer.len())
            && !self
                .title
                .chars()
                .chain(self.computer.chars())
                .any(|c| c.is_control() || r#"/\"`|$;<>"#.contains(c))
    }
}

pub struct ActivityPresentation<'a> {
    pub portrait: Option<ActivityPortrait<'a>>,
    pub tasks: Option<Vec<IslandTask>>,
}

pub enum ActivityPortrait<'a> {
    Hosts(ActivityHostGroup),
    Preset(u8, ActivityPortraitSource),
    Photo(&'a [u8], ActivityPortraitSource),
}

pub trait MobilePlatform: Send + Sync + 'static {
    fn diagnostic_environment(&self) -> serde_json::Value {
        serde_json::Value::Null
    }

    fn monitor_network(
        &self,
        _report: Box<dyn Fn(serde_json::Value) + Send + Sync>,
    ) -> Box<dyn std::any::Any> {
        Box::new(())
    }

    fn protect_diagnostics(&self, _directory: &Path) -> Result<(), String> {
        Err("Private diagnostics storage is unavailable".into())
    }

    fn load_identity(&self, support_dir: &Path) -> Result<DeviceIdentity, String> {
        load_file_identity(support_dir)
    }

    fn live_activity_available(&self) -> bool {
        false
    }

    fn live_activity_update(
        &self,
        _running: i32,
        _waiting: i32,
        _observed_at: f64,
        _partial: bool,
        _offline_waiting: bool,
        _presentation: ActivityPresentation<'_>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn live_activity_control(&self, _control: ActivityControl) -> Result<(), String> {
        Ok(())
    }

    fn register_notification_actions(&self, _view: &str, _remind: &str) {}
}

pub fn load_file_identity(support_dir: &Path) -> Result<DeviceIdentity, String> {
    DeviceIdentity::load_or_create(&support_dir.join("device.ed25519"))
        .map_err(|err| err.to_string())
}

struct DefaultMobilePlatform;

impl MobilePlatform for DefaultMobilePlatform {}

static PLATFORM: OnceLock<Arc<dyn MobilePlatform>> = OnceLock::new();

pub fn install_platform(platform: Arc<dyn MobilePlatform>) {
    let _ = PLATFORM.set(platform);
}

pub(crate) fn platform() -> &'static dyn MobilePlatform {
    static DEFAULT: DefaultMobilePlatform = DefaultMobilePlatform;
    PLATFORM.get().map(|p| p.as_ref()).unwrap_or(&DEFAULT)
}

pub trait AttachmentPlatform: Send + Sync + 'static {
    fn reference_drag(
        &self,
        _node: NodeRef,
        _scope: String,
        _key: String,
        _event: Option<Callback<String>>,
    ) -> BoxFuture<Result<(), JsError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn image_drag(&self, _node: NodeRef, _blob: ImageData) -> BoxFuture<Result<(), JsError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn pick_media(
        &self,
        _camera: bool,
        _limit: u32,
    ) -> BoxFuture<Result<Vec<MediaSelection>, JsError>> {
        Box::pin(std::future::ready(Err(JsError::Error(
            "Media picker is unavailable on this platform".into(),
        ))))
    }

    fn pick_files(
        &self,
        limit: u32,
        inline_bytes: usize,
    ) -> BoxFuture<Result<crate::media::PickedFiles, JsError>> {
        Box::pin(crate::media::pick_files_default(limit, inline_bytes))
    }

    fn present_staged(
        &self,
        file: Arc<StagedFile>,
        _mime: &'static str,
        _name: String,
        _cancel: CancellationToken,
    ) -> BoxFuture<Result<(), JsError>> {
        Box::pin(share_staged_via_nsh_extra(file))
    }

    fn supports_document_preview(&self) -> bool {
        true
    }

    fn preview_document(
        &self,
        _blob: ImageData,
        _item: PreviewItem,
        _gallery: Option<DocumentGallery>,
        _cancel: CancellationToken,
    ) -> BoxFuture<Result<PreviewResult, JsError>> {
        Box::pin(std::future::ready(Err(JsError::Error(
            "Document preview is unavailable on this platform".into(),
        ))))
    }

    fn export_text_file(
        &self,
        name: &'static str,
        text: String,
    ) -> BoxFuture<Result<bool, JsError>> {
        Box::pin(crate::attachments::share_document_default(name, text))
    }

    fn copy_png_supported(&self) -> bool {
        false
    }

    fn copy_png(&self, _blob: ImageData) -> BoxFuture<Result<(), JsError>> {
        Box::pin(std::future::ready(Err(JsError::Error(
            "Copying a PNG is unavailable on this platform".into(),
        ))))
    }

    fn share_blob(&self, blob: ImageData, name: String) -> BoxFuture<Result<(), JsError>> {
        Box::pin(async move {
            let staged = Arc::new(StagedFile::write(name, blob).await?);
            share_staged_via_nsh_extra(staged).await
        })
    }

    fn share_staged(&self, file: Arc<StagedFile>) -> BoxFuture<Result<(), JsError>> {
        Box::pin(share_staged_via_nsh_extra(file))
    }

    /// The export is complete; the platform can move it into its share cache.
    fn share_workspace_export(&self, file: Arc<StagedFile>) -> BoxFuture<Result<(), JsError>> {
        self.share_staged(file)
    }

    fn encode_video(
        &self,
        _file: Arc<StagedFile>,
        _cancel: CancellationToken,
    ) -> BoxFuture<Result<UploadFile, JsError>> {
        Box::pin(std::future::ready(Err(JsError::Error(
            "Video encoding is unavailable on this platform".into(),
        ))))
    }

    fn scan_text_available(&self) -> BoxFuture<Result<bool, JsError>> {
        Box::pin(std::future::ready(Ok(false)))
    }

    fn live_text(&self, _image: NodeRef) {}

    fn scan_available(&self) -> BoxFuture<Result<bool, JsError>> {
        Box::pin(std::future::ready(Ok(false)))
    }

    fn scan_document(
        &self,
        _cancel: CancellationToken,
    ) -> BoxFuture<Result<Option<ImageData>, JsError>> {
        Box::pin(std::future::ready(Err(JsError::Error(
            "Document scanning is unavailable on this platform".into(),
        ))))
    }

    fn reserve_inline_bytes(&self, bytes: Vec<u8>) -> Option<ImageData> {
        Some(ImageData::new(bytes))
    }
}

pub async fn share_staged_via_nsh_extra(file: Arc<StagedFile>) -> Result<(), JsError> {
    use nsh_extra::share::{self, ShareRequest};
    share::show(ShareRequest::new().file(file.path().to_path_buf()))
        .await
        .map(drop)
        .map_err(|err| JsError::Error(err.to_string()))
}

struct DefaultAttachmentPlatform;

impl AttachmentPlatform for DefaultAttachmentPlatform {}

static ATTACHMENTS: OnceLock<Arc<dyn AttachmentPlatform>> = OnceLock::new();

pub fn install_attachment_platform(platform: Arc<dyn AttachmentPlatform>) {
    let _ = ATTACHMENTS.set(platform);
}

pub(crate) fn attachment_platform() -> &'static dyn AttachmentPlatform {
    static DEFAULT: DefaultAttachmentPlatform = DefaultAttachmentPlatform;
    ATTACHMENTS.get().map(|p| p.as_ref()).unwrap_or(&DEFAULT)
}
