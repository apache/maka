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

#[cfg(target_os = "ios")]
mod accessibility;
mod attachments;
mod bridge;
#[cfg(target_os = "ios")]
mod catalog_search;
mod identity;
pub mod intents;
#[cfg(target_os = "ios")]
mod launch;
mod media;
#[cfg(target_os = "ios")]
mod notification_actions;
#[cfg(target_os = "ios")]
mod paste;
#[cfg(target_os = "ios")]
mod rotors;
#[cfg(any(target_os = "ios", test))]
mod scanner;
#[cfg(target_os = "ios")]
mod symbols;

pub use maka_mobile_core::{
    MOBILE_SHELL_JS as IOS_SHELL_JS, engine_config, engine_config_with_bridge,
    mobile_bundle as ios_bundle, register_space_web_scheme,
};

#[cfg(target_os = "ios")]
pub(crate) use ios_platform::merge_deferred_live_activity;

#[cfg(target_os = "ios")]
pub(crate) fn ui_sets(
    bridge: Option<&maka_mobile_core::bridge::HostBridge>,
) -> Vec<nsh_core::element::Registry> {
    maka_mobile_core::ui_sets(bridge, Some(bridge::dictation::registry(bridge)))
}

#[cfg(target_os = "ios")]
mod ios_platform {
    use crate::intents::LiveActivitySnapshot;
    use crate::{attachments, identity, media, notification_actions};
    use maka_mobile_core::{
        attachments::MAX_BYTES,
        media::{
            MediaSelection, PreviewItem, PreviewResult, StagedFile, UploadFile, check_size, error,
        },
        platform::{AttachmentPlatform, BoxFuture, MobilePlatform},
    };
    use maka_remote_client::DeviceIdentity;
    use nsh_core::{
        ImageData,
        element::{Callback, JsError, NodeRef, blocking},
    };
    use std::{
        path::Path,
        sync::{Arc, Mutex},
        time::{SystemTime, UNIX_EPOCH},
    };
    use tokio_util::sync::CancellationToken;

    static LAST_LIVE_ACTIVITY: Mutex<Option<LiveActivitySnapshot>> = Mutex::new(None);

    unsafe extern "C" {
        fn maka_activity_update(
            running: i32,
            waiting: i32,
            observed_at: f64,
            partial: bool,
            offline_waiting: bool,
        );
        fn maka_activity_available() -> bool;
        fn maka_activity_control(clear: bool);
    }

    pub(crate) fn merge_deferred_live_activity(waiting_for_user: bool) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let merged = {
            let mut guard = LAST_LIVE_ACTIVITY.lock().unwrap_or_else(|e| e.into_inner());
            let next = crate::intents::merge_deferred_live_activity(*guard, now, waiting_for_user);
            *guard = Some(next);
            next
        };
        // SAFETY: The native bridge copies these scalar values before dispatching to the main queue.
        unsafe {
            maka_activity_update(
                merged.running,
                merged.waiting,
                merged.observed_at,
                true,
                merged.offline_waiting,
            );
        }
    }

    pub(crate) struct IosPlatform;

    impl MobilePlatform for IosPlatform {
        fn load_identity(&self, support_dir: &Path) -> Result<DeviceIdentity, String> {
            identity::load(support_dir)
        }

        fn live_activity_available(&self) -> bool {
            // SAFETY: The native helper reads the app bundle without retaining Rust pointers.
            unsafe { maka_activity_available() }
        }

        fn live_activity_update(
            &self,
            running: i32,
            waiting: i32,
            observed_at: f64,
            partial: bool,
            offline_waiting: bool,
        ) -> Result<(), String> {
            {
                let mut guard = LAST_LIVE_ACTIVITY.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(LiveActivitySnapshot {
                    running,
                    waiting,
                    observed_at,
                    offline_waiting,
                });
            }
            // SAFETY: The native bridge copies these scalar values before dispatching to the main queue.
            unsafe {
                maka_activity_update(running, waiting, observed_at, partial, offline_waiting);
            }
            Ok(())
        }

        fn live_activity_control(&self, clear: bool) -> Result<(), String> {
            if clear {
                *LAST_LIVE_ACTIVITY.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            // SAFETY: The native bridge dispatches control updates safely on the main queue.
            unsafe { maka_activity_control(clear) };
            Ok(())
        }

        fn register_notification_actions(&self, view: &str, remind: &str) {
            notification_actions::register(view, remind);
        }
    }

    pub(crate) struct IosAttachmentPlatform;

    impl AttachmentPlatform for IosAttachmentPlatform {
        fn reference_drag(
            &self,
            node: NodeRef,
            scope: String,
            key: String,
            event: Option<Callback<String>>,
        ) -> BoxFuture<Result<(), JsError>> {
            Box::pin(attachments::drag::reference(node, scope, key, event))
        }

        fn image_drag(&self, node: NodeRef, blob: ImageData) -> BoxFuture<Result<(), JsError>> {
            Box::pin(attachments::drag::image(node, blob))
        }

        fn pick_media(
            &self,
            camera: bool,
            limit: u32,
        ) -> BoxFuture<Result<Vec<MediaSelection>, JsError>> {
            Box::pin(media::ios::pick(camera, limit))
        }

        fn present_staged(
            &self,
            file: Arc<StagedFile>,
            mime: &'static str,
            name: String,
            cancel: CancellationToken,
        ) -> BoxFuture<Result<(), JsError>> {
            let preview = mime.starts_with("video/")
                || matches!(
                    mime,
                    "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/avif"
                )
                || maka_mobile_core::media::document_name(mime, &name).is_some();
            Box::pin(async move {
                if preview {
                    media::ios::quick_look::show(file.path(), false, cancel)
                        .await
                        .map(drop)
                } else {
                    media::ios::share(file).await
                }
            })
        }

        fn supports_document_preview(&self) -> bool {
            true
        }

        fn preview_document(
            &self,
            blob: ImageData,
            item: PreviewItem,
            cancel: CancellationToken,
        ) -> BoxFuture<Result<PreviewResult, JsError>> {
            Box::pin(async move {
                if !(1..=32 * 1024 * 1024).contains(&blob.bytes().len()) {
                    return Err(error("Invalid document size"));
                }
                if cancel.is_cancelled() {
                    return Ok(PreviewResult(None));
                }
                let (name, editable) = match item {
                    PreviewItem::Document(name) => (name, false),
                    PreviewItem::Markup(name) => (name.into(), true),
                };
                let file = StagedFile::write(name, blob).await?;
                let result =
                    media::ios::quick_look::show(file.path(), editable, cancel.clone()).await;
                blocking(move || {
                    use std::io::Read;

                    drop(file);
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
                    let mut image =
                        nsh_platform_ios::prepare_image(bytes, "Markup", &Default::default())
                            .filter(|image| image.size.width.0 > 0 && image.size.height.0 > 0)
                            .ok_or_else(|| error("Invalid Markup image"))?;
                    check_size(image.data.bytes().len() as u64)?;
                    image.data = media::retain_media(image.data)?;
                    Ok(PreviewResult(Some(image)))
                })
                .await
                .map_err(error)?
            })
        }

        fn copy_png_supported(&self) -> bool {
            true
        }

        fn copy_png(&self, blob: ImageData) -> BoxFuture<Result<(), JsError>> {
            Box::pin(async move {
                use objc2_foundation::{NSData, NSString};
                use objc2_ui_kit::UIPasteboard;

                nsh_core::element::run_on_main_thread(move || {
                    UIPasteboard::generalPasteboard().setData_forPasteboardType(
                        &NSData::with_bytes(blob.bytes()),
                        &NSString::from_str("public.png"),
                    );
                })
                .await
                .map_err(|err| JsError::Error(err.to_string()))
            })
        }

        fn share_blob(&self, blob: ImageData, name: String) -> BoxFuture<Result<(), JsError>> {
            Box::pin(async move {
                media::ios::share(Arc::new(StagedFile::write(name, blob).await?)).await
            })
        }

        fn share_staged(&self, file: Arc<StagedFile>) -> BoxFuture<Result<(), JsError>> {
            Box::pin(media::ios::share(file))
        }

        fn encode_video(
            &self,
            file: Arc<StagedFile>,
            cancel: CancellationToken,
        ) -> BoxFuture<Result<UploadFile, JsError>> {
            Box::pin(async move {
                static EXPORT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
                let permit = cancel
                    .run_until_cancelled(EXPORT.acquire())
                    .await
                    .ok_or_else(|| error("Cancelled"))?
                    .map_err(error)?;
                blocking(move || {
                    let _permit = permit;
                    media::ios::export(file.path(), cancel)
                })
                .await
                .map_err(error)?
            })
        }

        fn scan_text_available(&self) -> BoxFuture<Result<bool, JsError>> {
            Box::pin(async {
                nsh_core::element::run_on_main_thread(|| {
                    let view =
                        objc2_ui_kit::UITextView::new(objc2::MainThreadMarker::new().unwrap());
                    // SAFETY: iOS 15 standard edit action, with no sender.
                    unsafe {
                        view.canPerformAction_withSender(objc2::sel!(captureTextFromCamera:), None)
                    }
                })
                .await
                .map_err(|err| JsError::Error(err.to_string()))
            })
        }

        fn live_text(&self, image: NodeRef) {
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
        }

        fn scan_available(&self) -> BoxFuture<Result<bool, JsError>> {
            Box::pin(attachments::document_scan::available())
        }

        fn scan_document(
            &self,
            cancel: CancellationToken,
        ) -> BoxFuture<Result<Option<ImageData>, JsError>> {
            Box::pin(async move { Ok(attachments::document_scan::scan(cancel).await?.0) })
        }

        fn reserve_inline_bytes(&self, bytes: Vec<u8>) -> Option<ImageData> {
            let charge = nsh_platform_ios::file_budget::reserve(bytes.len())?;
            Some(ImageData::new(charge.hold(bytes)))
        }
    }
}

#[cfg(target_os = "ios")]
pub fn run() {
    use nsh_engine::HostChannel;
    use nsh_platform_ios::{AppOptions, AppSource, run_app};
    use std::sync::Arc;

    nsh_platform_apple::unified_log::install(Default::default());
    maka_mobile_core::platform::install_platform(Arc::new(ios_platform::IosPlatform));
    maka_mobile_core::platform::install_attachment_platform(Arc::new(
        ios_platform::IosAttachmentPlatform,
    ));
    register_space_web_scheme();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("start iOS shell runtime");
    let support_dir = std::env::var_os("MAKA_IOS_SUPPORT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            nsh_engine::support_dir()
                .expect("iOS Application Support")
                .join("Maka")
        });
    notification_actions::install();
    let host = HostChannel::new();
    accessibility::install(host.clone());
    bridge::refresh::install(host.clone(), support_dir.clone(), runtime.handle().clone());
    nsh_platform_ios::set_components(|components| {
        launch::register(components);
        bridge::preview::register(components);
        paste::register(components);
        symbols::register(components);
        scanner::register(components);
        rotors::register(components);
        catalog_search::register(components);
        components.register_file_drop_contents(
            "maka-chat-drop",
            nsh_core::picker::MAX_PICKED,
            maka_mobile_core::attachments::MAX_SIZE,
        );
        nsh_system_controls::__nsh_native_components_ios(components);
    });
    run_app(
        AppSource::Bundle(ios_bundle()),
        AppOptions {
            shortcut_urls: &["maka://new-chat", "maka://scan", "maka://pending"],
            host,
            runtime: Some(runtime.handle().clone()),
            support_dir: Some(support_dir),
            ..AppOptions::default()
        },
    );
}
