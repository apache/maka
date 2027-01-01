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

use nsh_platform_ios::{ComponentContext, Components, NativeComponent};
use objc2::rc::Retained;
use objc2_foundation::NSString;
use objc2_ui_kit::UIView;
use serde_json::{Value, json};
use std::rc::Rc;

unsafe extern "C" {
    fn maka_login_qr() -> *mut UIView;
    fn maka_login_qr_set(view: &UIView, content: &NSString) -> bool;
}

struct LoginQr(Retained<UIView>, ComponentContext);

impl NativeComponent for LoginQr {
    fn view(&self) -> &UIView {
        &self.0
    }
    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name != "content" {
            return;
        }
        let content = NSString::from_str(value.and_then(Value::as_str).unwrap_or_default());
        // SAFETY: NSH updates this factory's retained UIImageView on the main thread.
        if !unsafe { maka_login_qr_set(&self.0, &content) } {
            self.1.emit("error", json!({}));
        }
    }
}

pub(crate) fn register(components: &Components) {
    components.register(
        "MakaLoginQr",
        Rc::new(|context| {
            // SAFETY: NSH constructs views on the main thread; the factory returns +1.
            let view = unsafe { Retained::from_raw(maka_login_qr()) }.unwrap();
            Box::new(LoginQr(view, context))
        }),
    );
}
