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

use block2::{DynBlock, RcBlock};
use nsh_core::{
    ImageData,
    element::{Callback, JsError, NodeRef, run_on_main_thread},
};
use objc2::MainThreadMarker;
use objc2_foundation::NSString;
use objc2_ui_kit::UIView;
use tokio::sync::mpsc;

unsafe extern "C" {
    fn maka_reference_drag(
        view: &UIView,
        scope: &NSString,
        key: &NSString,
        notify: Option<&DynBlock<dyn Fn(*const NSString)>>,
    );
    fn maka_image_drag(
        view: &UIView,
        bytes: *const u8,
        length: usize,
        keep_alive: &DynBlock<dyn Fn()>,
    );
}

pub(crate) async fn reference(
    node: NodeRef,
    scope: String,
    key: String,
    event: Option<Callback<String>>,
) -> Result<(), JsError> {
    let (send, mut receive) = mpsc::unbounded_channel();
    let listen = event.is_some();
    run_on_main_thread(move || {
        let Some(view) = nsh_platform_ios::native_view(MainThreadMarker::new().unwrap(), node.0)
        else {
            return;
        };
        let notify = listen.then(|| {
            RcBlock::new(move |key: *const NSString| {
                // SAFETY: UIKit passes a non-null NSString for the block call.
                let key = unsafe { &*key };
                // The surface can be gone by the time UIKit finishes a drag.
                let _ = send.send(key.to_string());
            })
        });
        // SAFETY: UIKit copies the block and strings; only owned keys cross threads.
        unsafe {
            maka_reference_drag(
                &view,
                &NSString::from_str(&scope),
                &NSString::from_str(&key),
                notify.as_deref(),
            )
        };
    })
    .await
    .map_err(|err| JsError::Error(err.to_string()))?;
    if let Some(event) = event {
        while let Some(key) = receive.recv().await {
            event.post(key);
        }
    }
    Ok(())
}

pub(crate) async fn image(node: NodeRef, image: ImageData) -> Result<(), JsError> {
    // Materialize any lazily encoded bytes before hopping to UIKit.
    let len = image.bytes().len();
    if len == 0 {
        return Ok(());
    }
    run_on_main_thread(move || {
        let Some(view) = nsh_platform_ios::native_view(MainThreadMarker::new().unwrap(), node.0)
        else {
            return;
        };
        let ptr = image.bytes().as_ptr();
        let keep_alive = RcBlock::new(move || {
            let _ = &image;
        });
        // SAFETY: NSData retains this block and its immutable backing storage until deallocation.
        unsafe { maka_image_drag(&view, ptr, len, &keep_alive) };
    })
    .await
    .map_err(|err| JsError::Error(err.to_string()))
}
