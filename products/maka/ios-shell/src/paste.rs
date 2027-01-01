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
use nsh_platform_ios::{Components, NativeComponent};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_ui_kit::UIView;
use serde_json::{Value, json};
use std::rc::Rc;

unsafe extern "C" {
    fn maka_copy_model_invite(uri: &NSString);
    fn maka_pairing_paste(reply: &DynBlock<dyn Fn(*const NSString)>) -> *mut UIView;
    fn maka_pairing_paste_disabled(view: &UIView, disabled: bool);
}

pub(crate) fn copy_model_invite(uri: &str) {
    objc2::MainThreadMarker::new().unwrap();
    // SAFETY: UIKit runs on the main thread and borrows this string for the call.
    unsafe { maka_copy_model_invite(&NSString::from_str(uri)) }
}

struct PairingPaste(Retained<UIView>);

impl NativeComponent for PairingPaste {
    fn view(&self) -> &UIView {
        &self.0
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == "disabled" {
            let disabled = value == Some(&Value::Bool(true));
            // NSH updates the retained MakaPairingPasteView on the main thread.
            unsafe { maka_pairing_paste_disabled(&self.0, disabled) }
        }
    }
}

pub(crate) fn register(components: &Components) {
    components.register(
        "MakaPairingPaste",
        Rc::new(|context| {
            let reply = RcBlock::new(move |text: *const NSString| {
                // UIKit supplies nil at start or a string borrowed for the callback.
                if let Some(value) = unsafe { text.as_ref() } {
                    context.emit("link", json!({ "value": value.to_string() }));
                } else {
                    context.emit("start", json!({}));
                }
            });
            // NSH creates views on the main thread. The factory copies the block and returns +1.
            let view = unsafe { Retained::from_raw(maka_pairing_paste(&reply)) }.unwrap();
            Box::new(PairingPaste(view))
        }),
    );
}
