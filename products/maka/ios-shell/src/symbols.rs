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

use std::rc::Rc;

use nsh_platform_ios::{Components, NativeComponent};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_ui_kit::UIView;
use serde_json::Value;

unsafe extern "C" {
    fn maka_symbol_new() -> *mut UIView;
    fn maka_symbol_set(view: &UIView, disclosure: bool, active: bool);
    fn maka_symbol_tint(view: &UIView, rgba: u32);
}

struct Symbol(Retained<UIView>);

impl NativeComponent for Symbol {
    fn view(&self) -> &UIView {
        &self.0
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        let Some(Value::String(value)) = value else {
            return;
        };
        // SAFETY: NSH updates the retained MakaSymbol created below on main.
        match name {
            "symbol" => {
                let (disclosure, active) = match value.as_str() {
                    "copy" => (false, false),
                    "copied" => (false, true),
                    "collapsed" => (true, false),
                    "expanded" => (true, true),
                    _ => return,
                };
                unsafe { maka_symbol_set(&self.0, disclosure, active) };
            }
            "tint" => {
                if let Some(color) = nsh_core::Color::parse(value) {
                    unsafe { maka_symbol_tint(&self.0, color.0) };
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn register(components: &Components) {
    components.register(
        "MakaSymbol",
        Rc::new(|_| {
            MainThreadMarker::new().expect("NSH creates iOS components on main");
            // SAFETY: maka_symbol_new transfers a +1 UIView on the main thread.
            let view = unsafe { Retained::from_raw(maka_symbol_new()) }.expect("MakaSymbol");
            Box::new(Symbol(view))
        }),
    );
}
