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

use std::ptr::NonNull;

use block2::RcBlock;
use nsh_engine::HostChannel;
use nsh_platform_ios::{ApplicationEvent, on_application_event};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
use objc2_ui_kit as ui;
use serde_json::{Value, json};

fn settings() -> Value {
    json!({
        "reduceTransparency": ui::UIAccessibilityIsReduceTransparencyEnabled(),
        "increaseContrast": ui::UIAccessibilityDarkerSystemColorsEnabled(),
        "differentiateWithoutColor": ui::UIAccessibilityShouldDifferentiateWithoutColor(),
    })
}

pub(crate) fn install(host: HostChannel) {
    on_application_event(move |event| {
        if !matches!(event, ApplicationEvent::Launched { .. }) {
            return;
        }
        let mut params = host.params();
        params.insert("iosAccessibility".into(), settings());
        host.set_params(params);

        let host = host.clone();
        let changed = RcBlock::new(move |_: NonNull<NSNotification>| {
            host.send("ios.accessibility", settings())
                .expect("valid accessibility event name");
        });
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: immutable UIKit names; the center retains the block for the
        // process lifetime. It owns its channel and runs only on the main queue.
        unsafe {
            for name in [
                ui::UIAccessibilityReduceTransparencyStatusDidChangeNotification,
                ui::UIAccessibilityDarkerSystemColorsStatusDidChangeNotification,
                ui::UIAccessibilityShouldDifferentiateWithoutColorDidChangeNotification,
            ] {
                let _observer = center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                    &changed,
                );
            }
        }
    });
}
