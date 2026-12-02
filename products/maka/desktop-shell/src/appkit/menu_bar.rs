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

use nsh_engine::{HostChannel, JsonValue};
use serde::Deserialize;
use std::ffi::{CString, c_char};

unsafe extern "C" {
    fn maka_menu_bar_configure(json: *const c_char) -> bool;
    fn maka_menu_bar_clear();
    fn maka_system_items(enabled: bool, open: bool, english: bool);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemItems {
    enabled: bool,
    #[serde(default)]
    open: bool,
    #[serde(default)]
    english: bool,
}

fn valid_tray_layout(data: &JsonValue) -> bool {
    if data.is_null() {
        return true;
    }
    let commands = |value: &JsonValue, min: usize| {
        value.as_array().is_some_and(|items| {
            (min..=3).contains(&items.len())
                && items.iter().enumerate().all(|(index, item)| {
                    matches!(item.as_str(), Some("open" | "hide" | "quit"))
                        && !items[..index].contains(item)
                })
        })
    };
    data.as_object().is_some_and(|layout| layout.len() == 3)
        && data["primary"].is_boolean()
        && commands(&data["shown"], 1)
        && commands(&data["order"], 3)
}

pub(crate) fn register(host: &HostChannel) {
    host.handle("menuBar.trayChanged", |call| {
        if !valid_tray_layout(call.data()) {
            return call.reject("Invalid menu bar tray layout");
        }
        match call
            .sender()
            .send("menuBar.trayChanged", call.data().clone())
        {
            Ok(_) => call.resolve(JsonValue::Null),
            Err(error) => call.reject(error),
        }
    });
    host.handle("menuBar.systemItems", |call| {
        if !call.data().is_object() {
            return call.reject("Expected system items options object");
        }
        let Ok(options) = serde_json::from_value::<SystemItems>(call.data().clone()) else {
            return call.reject("Invalid system items options");
        };
        if options.open && !options.enabled {
            return call.reject("Enable system items before opening the panel");
        }
        dispatch2::DispatchQueue::main().exec_async(move || {
            if call.sender().is_closed() {
                return call.reject("The workbench is closing");
            }
            // SAFETY: AppKit state is confined to its main queue.
            unsafe { maka_system_items(options.enabled, options.open, options.english) };
            call.resolve(JsonValue::Null);
        });
    });
    host.handle("menuBar.configure", |call| {
        let json = CString::new(call.data().to_string()).expect("JSON escapes NUL");
        dispatch2::DispatchQueue::main().exec_async(move || {
            if call.sender().is_closed() {
                return call.reject("The workbench is closing");
            }
            // SAFETY: json remains alive during this synchronous main-queue call.
            if unsafe { maka_menu_bar_configure(json.as_ptr()) } {
                call.resolve(JsonValue::Null);
            } else {
                call.reject("Invalid menu bar layout");
            }
        });
    });
}

pub(super) fn clear() {
    // SAFETY: AppKit invokes both connection teardown and app shutdown on main.
    unsafe {
        maka_system_items(false, false, false);
        maka_menu_bar_clear();
    }
}
