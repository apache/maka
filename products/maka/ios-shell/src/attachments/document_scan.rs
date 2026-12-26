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

use nsh_core::{
    ImageData,
    element::{JsError, JsHost, JsOwned, PropError, Ret, TsTypes},
};
use tokio_util::sync::CancellationToken;

pub(super) struct Scan(Option<ImageData>);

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

#[cfg(not(target_os = "ios"))]
pub(super) async fn available() -> Result<bool, JsError> {
    Ok(false)
}

#[cfg(not(target_os = "ios"))]
pub(super) async fn scan(_: CancellationToken) -> Result<Scan, JsError> {
    Err(JsError::Error("Document scanning requires iOS".into()))
}

#[cfg(target_os = "ios")]
pub(super) use ios::{available, scan};

#[cfg(target_os = "ios")]
mod ios {
    use super::{CancellationToken, ImageData, JsError, Scan};
    use crate::attachments::MAX_BYTES;
    use block2::{DynBlock, RcBlock};
    use dispatch2::{DispatchQueue, MainThreadBound};
    use nsh_core::element::run_on_main_thread;
    use objc2::MainThreadMarker;
    use objc2_ui_kit::UIViewController;
    use std::{ffi::c_void, ptr::NonNull};
    use tokio::sync::mpsc;

    unsafe extern "C" {
        fn maka_scan_available() -> bool;
        fn maka_scan_start(
            presenter: &UIViewController,
            limit: usize,
            reply: &DynBlock<dyn Fn(i32, *const u8, usize)>,
        ) -> *mut c_void;
        fn maka_scan_release(handle: *mut c_void);
    }

    struct Session(Option<MainThreadBound<NonNull<c_void>>>);

    impl Drop for Session {
        fn drop(&mut self) {
            let handle = self.0.take().unwrap();
            DispatchQueue::main().exec_async(move || {
                let mtm = MainThreadMarker::new().unwrap();
                // SAFETY: Balance the retained session returned by maka_scan_start once, on main.
                unsafe { maka_scan_release(handle.into_inner(mtm).as_ptr()) }
            });
        }
    }

    pub(crate) async fn available() -> Result<bool, JsError> {
        // SAFETY: VisionKit availability is queried on the main thread.
        run_on_main_thread(|| unsafe { maka_scan_available() })
            .await
            .map_err(|err| JsError::Error(err.to_string()))
    }

    pub(crate) async fn scan(cancel: CancellationToken) -> Result<Scan, JsError> {
        let (send, mut receive) = mpsc::channel(1);
        let failed = || JsError::Error("Could not scan document".into());
        let pending = cancel.clone();
        let start = run_on_main_thread(move || {
            if pending.is_cancelled() || send.is_closed() {
                return None;
            }
            let mtm = MainThreadMarker::new().unwrap();
            let presenter = nsh_platform_ios::presenting_controller(mtm)?;
            let reply = RcBlock::new(move |status: i32, bytes: *const u8, len: usize| {
                let result = match status {
                    0 if !bytes.is_null() && (1..=MAX_BYTES).contains(&len) => {
                        // SAFETY: The reply borrows the finished PDF for this background call only;
                        // copy into an owned Vec after budget reservation so ImageData does not outlive NSData.
                        let bytes = unsafe { std::slice::from_raw_parts(bytes, len) };
                        nsh_platform_ios::file_budget::reserve(len)
                            .map(|charge| Scan(Some(ImageData::new(charge.hold(Vec::from(bytes))))))
                            .ok_or_else(|| {
                                JsError::Error("Not enough attachment memory".into())
                                    .with_code("memory")
                            })
                    }
                    1 => Ok(Scan(None)),
                    3 => Err(failed().with_code("SCAN_TOO_LARGE")),
                    4 => Err(failed().with_code("camera_denied")),
                    _ => Err(failed()),
                };
                // The only receiver may have left the conversation.
                let _ = send.try_send(result);
            });
            // SAFETY: The presenter belongs to this main-thread turn; the session copies the block.
            let handle = unsafe { maka_scan_start(&presenter, MAX_BYTES, &reply) };
            Some(Session(Some(MainThreadBound::new(
                NonNull::new(handle)?,
                mtm,
            ))))
        });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(Scan(None)),
            result = async {
                let _session = start.await.map_err(|err| JsError::Error(err.to_string()))?.ok_or_else(failed)?;
                receive.recv().await.ok_or_else(failed)?
            } => result,
        }
    }
}

#[cfg(all(test, not(target_os = "ios")))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bundle_without_picker_access_cannot_launch_the_document_camera() {
    use nsh_engine::{Bundle, HostChannel};
    use serde_json::json;
    use std::time::Duration;

    let channel = HostChannel::new();
    let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.scan", move |mut call| {
        send.send(call.take_data()).unwrap();
    });
    let mut config = crate::engine_config(channel, tokio::runtime::Handle::current());
    config.app = Bundle::source(
        r#"
        import { host } from 'nsh';
        import { iosAttachments } from 'maka/host';
        (async () => {
            const available = await iosAttachments.scanAvailable();
            try {
                await iosAttachments.scanDocument();
                host.post('test.scan', {available});
            } catch ({code, permission}) {
                host.post('test.scan', {available, code, permission});
            }
        })();
        "#
        .into(),
    )
    .with_capabilities_json(Some(r#"{"host":["test.scan"]}"#))
    .unwrap()
    .into();
    let _app = nsh_testing::Headless::start(config).unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), receive.recv())
        .await
        .unwrap();
    assert_eq!(
        reply,
        Some(json!({"available":false,"code":"ERR_ACCESS_DENIED","permission":"picker"}))
    );
}
