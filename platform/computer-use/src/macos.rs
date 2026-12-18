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

pub(crate) mod tcc;
#[repr(C)]
struct ProcessSerialNumber {
    high_long_of_psn: u32,
    low_long_of_psn: u32,
}

const CURRENT_PROCESS: ProcessSerialNumber = ProcessSerialNumber {
    high_long_of_psn: 0,
    low_long_of_psn: 2, // kCurrentProcess
};
const PROCESS_TRANSFORM_TO_BACKGROUND_APPLICATION: u32 = 2;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn TransformProcessType(psn: *const ProcessSerialNumber, transform_state: u32) -> i32;
}

static BACKGROUND_PROCESS_READY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Keep bundled non-GUI processes (`Maka.app/Contents/MacOS/maka`) out of the
/// macOS Dock before AppKit implicitly checks into LaunchServices.
///
/// Inside a packaged `Maka.app`, `maka` resolves its bundle to the foreground
/// `Maka.app` (`Info.plist` has no `LSUIElement`). Without transforming first,
/// AppKit calls such as `-[NSEvent CGEvent]` or `NSScreen::screens` promote
/// the headless Host to `Foreground`, showing a duplicate unclickable Dock icon.
pub(crate) fn ensure_background_process() {
    use std::sync::{Mutex, atomic::Ordering};

    static GUARD: Mutex<()> = Mutex::new(());
    if BACKGROUND_PROCESS_READY.load(Ordering::Acquire) {
        return;
    }
    let _guard = GUARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if BACKGROUND_PROCESS_READY.load(Ordering::Acquire) {
        return;
    }
    if !platform_macos::session::has_graphic_access() {
        return;
    }
    // SAFETY: `CURRENT_PROCESS` is a static `ProcessSerialNumber` constant
    // valid for the duration of the synchronous `TransformProcessType` call.
    let status = unsafe {
        TransformProcessType(
            &CURRENT_PROCESS,
            PROCESS_TRANSFORM_TO_BACKGROUND_APPLICATION,
        )
    };
    if status == 0 {
        BACKGROUND_PROCESS_READY.store(true, Ordering::Release);
    }
}
