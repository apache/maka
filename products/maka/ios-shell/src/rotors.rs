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

use block2::{DynBlock, RcBlock};
use nsh_platform_ios::{Components, NativeComponent};
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::UIView;
use serde_json::{Value, json};

unsafe extern "C" {
    fn maka_rotors_create(jump: &DynBlock<dyn Fn(*const NSString, f64)>) -> *mut UIView;
    fn maka_rotors_labels(view: &UIView, labels: &NSArray<NSString>);
}

struct Rotors(Retained<UIView>);

impl NativeComponent for Rotors {
    fn view(&self) -> &UIView {
        &self.0
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name != "labels" {
            return;
        }
        let labels = value
            .and_then(Value::as_array)
            .and_then(|labels| {
                labels
                    .iter()
                    .map(|label| {
                        label
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(NSString::from_str)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or_default();
        // SAFETY: Only the component factory constructs this view, on main.
        unsafe { maka_rotors_labels(&self.0, &NSArray::from_retained_slice(&labels)) };
    }
}

pub(crate) fn register(components: &Components) {
    components.register(
        "MakaChatRotors",
        Rc::new(|context| {
            let jump = RcBlock::new(move |row: *const NSString, depth: f64| {
                // SAFETY: UIKit keeps the row identifier alive for the synchronous callback.
                let row = unsafe { &*row };
                context.emit("jump", json!({"row": row.to_string(), "depth": depth}));
            });
            // SAFETY: NSH creates views on main. UIKit copies the block and returns a +1 view.
            let view =
                unsafe { Retained::from_raw(maka_rotors_create(&jump)) }.expect("rotor view");
            Box::new(Rotors(view))
        }),
    );
}
