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

use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
use maka_desktop_shell::screen_capture::{ScreenCapture, ScreenConfig};
use maka_room_media::MediaFrame;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

pub(super) struct Screen {
    capture: ScreenCapture,
    encoding: JoinSet<Result<Vec<u8>, String>>,
    next: Instant,
    pub(super) jpeg: Option<Vec<u8>>,
}

impl Screen {
    pub(super) fn start() -> Result<Self, String> {
        // ScreenCaptureKit already excludes non-shareable panels and new windows of this app.
        #[cfg(target_os = "macos")]
        let config = ScreenConfig::default();
        #[cfg(windows)]
        let config = ScreenConfig {
            exclude_windows: panels()?,
            ..ScreenConfig::default()
        };
        Ok(Self {
            capture: ScreenCapture::start(config)?,
            encoding: JoinSet::new(),
            next: Instant::now(),
            jpeg: None,
        })
    }

    pub(super) fn update(&mut self) -> Result<(), String> {
        if let Some(done) = self.encoding.try_join_next() {
            self.jpeg = Some(done.map_err(|e| e.to_string())??);
        }
        let now = Instant::now();
        if now < self.next || !self.encoding.is_empty() {
            return Ok(());
        }
        if let Some(frame) = self.capture.take_latest()? {
            self.next = now + Duration::from_secs(1);
            self.encoding.spawn_blocking(move || {
                let MediaFrame::Rgba {
                    width,
                    height,
                    rgba,
                } = frame
                else {
                    return Err("Expected screen pixels".into());
                };
                let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
                for pixel in rgba.chunks_exact(4) {
                    rgb.extend_from_slice(&pixel[..3]);
                }
                let mut jpeg = Vec::new();
                JpegEncoder::new_with_quality(&mut jpeg, 75)
                    .encode(&rgb, width, height, ExtendedColorType::Rgb8)
                    .map_err(|e| e.to_string())?;
                Ok(jpeg)
            });
        }
        Ok(())
    }

    pub(super) async fn stop(mut self) -> Result<(), String> {
        let result = self.capture.stop();
        if let Some(done) = self.encoding.join_next().await {
            return super::cleanup(
                result,
                done.map_err(|e| e.to_string()).and_then(|v| v.map(drop)),
            );
        }
        result
    }
}

#[cfg(windows)]
fn panels() -> Result<Vec<usize>, String> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::*,
    };

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        let mut pid = 0;
        let mut class = [0; 32];
        // SAFETY: EnumWindows calls synchronously with the live Vec passed below.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == std::process::id() {
                let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                let mask = WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TOPMOST;
                if style & mask == mask {
                    let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
                    if class[..len as usize]
                        .iter()
                        .copied()
                        .eq("NshWindow".encode_utf16())
                    {
                        (*(data as *mut Vec<usize>)).push(hwnd as usize);
                    }
                }
            }
        }
        1
    }

    let mut windows = Vec::new();
    // SAFETY: the callback holds the only borrow of windows until enumeration returns.
    if unsafe { EnumWindows(Some(visit), (&raw mut windows) as LPARAM) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(windows)
}
