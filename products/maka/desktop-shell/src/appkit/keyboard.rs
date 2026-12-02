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

use std::{ffi::c_void, rc::Rc};

use nsh_engine::JsonValue;
use nsh_platform_macos::{
    ComponentContext, Components, NativeComponent,
    objc2::{MainThreadMarker, rc::Retained},
    objc2_app_kit::NSView,
};
use serde::Deserialize;
use serde_json::json;

#[repr(C)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Rule {
    from_key: u16,
    to_key: u16,
    from_modifiers: u8,
    to_modifiers: u8,
}

unsafe extern "C" {
    fn mk_control_new(
        kind: u8,
        context: *const c_void,
        emit: extern "C" fn(*const c_void, u8, u16, u8, u8),
    ) -> *mut NSView;
    fn mk_control_rules(view: &NSView, rules: *const Rule, count: usize);
    fn mk_control_status(view: &NSView);
    fn mk_control_deactivate(view: &NSView);
    fn mk_control_unmount(view: &NSView);
}

extern "C" fn emit(context: *const c_void, event: u8, code: u16, modifiers: u8, repeat: u8) {
    // SAFETY: Control owns the stable box until unmount disables this callback.
    let ctx = unsafe { &*context.cast::<ComponentContext>() };
    match event {
        0..=2 => ctx.emit("key", json!({"phase": ["down","up","modifiers"][event as usize], "keyCode":code,"modifiers":modifiers,"repeat": repeat != 0})),
        3 => ctx.emit("focus",json!({})),
        4 => ctx.emit("blur",json!({})),
        _ => ctx.emit("status",json!({"status":["inactive","active","permissionRequired","secureInput","invalidRules","unavailable","busy","cancelled"][code as usize]})),
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Recorder,
    Events,
    Mapping,
}

struct Control {
    view: Retained<NSView>,
    _context: Box<ComponentContext>,
    kind: Kind,
}

pub(super) fn register(components: &Components, mtm: MainThreadMarker) {
    for (name, kind) in [
        ("maka.keyRecorder", Kind::Recorder),
        ("maka.keyEvents", Kind::Events),
        ("maka.keyMapping", Kind::Mapping),
    ] {
        components.register(
            name,
            Rc::new(move |ctx| {
                let _main_thread = mtm;
                ctx.set_size(200., 32.);
                let ctx = Box::new(ctx);
                // SAFETY: the main-thread factory returns a +1 NSView and borrows the boxed context until unmount.
                let view = unsafe {
                    Retained::from_raw(mk_control_new(
                        kind as u8,
                        (&*ctx as *const ComponentContext).cast(),
                        emit,
                    ))
                }
                .expect("allocate keyboard control");
                Box::new(Control {
                    view,
                    _context: ctx,
                    kind,
                })
            }),
        );
    }
}

impl NativeComponent for Control {
    fn view(&self) -> Retained<NSView> {
        self.view.clone()
    }
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if self.kind == Kind::Mapping && name == "rules" {
            let rules = value
                .and_then(JsonValue::as_array)
                .filter(|items| (1..=64).contains(&items.len()))
                .and_then(|items| {
                    items
                        .iter()
                        .map(Rule::deserialize)
                        .collect::<Result<Vec<_>, _>>()
                        .ok()
                })
                .unwrap_or_default();
            // SAFETY: the native control copies the initialized slice before returning.
            unsafe {
                mk_control_rules(&self.view, rules.as_ptr(), rules.len());
            }
        }
    }
    fn command(&mut self, name: &str, _args: &JsonValue) {
        if self.kind == Kind::Mapping {
            // SAFETY: all commands run on the mounted view's main thread.
            unsafe {
                match name {
                    "status" => mk_control_status(&self.view),
                    "deactivate" => mk_control_deactivate(&self.view),
                    _ => {}
                }
            }
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        // SAFETY: unregisters the callback and revokes ownership before the context is freed.
        unsafe {
            mk_control_unmount(&self.view);
        }
    }
}
