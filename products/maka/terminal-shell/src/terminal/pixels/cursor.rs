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

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
use super::probe::Capabilities;
use std::num::NonZeroU64;
use termina::escape::osc::{NshTextInput, NshTextInputCaretRect, Osc};

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(super) struct Cursor {
    column: u16,
    row: u16,
    candidate: Option<NshTextInputCaretRect>,
}

impl Cursor {
    #[cfg(any(test, target_os = "macos", target_os = "windows"))]
    pub fn from_native(
        caret: Option<nsh_terminal::Bounds<nsh_terminal::Pixels>>,
        candidate: Option<nsh_terminal::Bounds<nsh_terminal::Pixels>>,
        caps: Capabilities,
    ) -> Self {
        let Some(pixels) = caps.pixel_size() else {
            return Self::default();
        };
        let scale = f64::from(caps.scale_factor());
        let cell = |position: nsh_terminal::Pixels, extent: i32, count: u16| {
            f64::from(f32::from(position)) * scale * f64::from(count) / f64::from(extent)
        };
        let (column, row) =
            caret
                .filter(|bounds| caps.contains(bounds.origin))
                .map_or((0, 0), |bounds| {
                    (
                        (cell(bounds.origin.x, pixels.width.0, caps.size.cols).floor() as u16)
                            .min(caps.size.cols - 1),
                        (cell(bounds.origin.y, pixels.height.0, caps.size.rows).floor() as u16)
                            .min(caps.size.rows - 1),
                    )
                });
        let candidate = candidate
            .filter(|bounds| caps.contains(bounds.origin))
            .and_then(|bounds| {
                NshTextInputCaretRect::new(
                    cell(bounds.origin.x, pixels.width.0, caps.size.cols),
                    cell(bounds.origin.y, pixels.height.0, caps.size.rows),
                    cell(
                        bounds.origin.x + bounds.size.width,
                        pixels.width.0,
                        caps.size.cols,
                    ),
                    cell(
                        bounds.origin.y + bounds.size.height,
                        pixels.height.0,
                        caps.size.rows,
                    ),
                )
            });
        Self {
            column,
            row,
            candidate,
        }
    }

    pub fn bytes(self, nonce: Option<NonZeroU64>) -> Vec<u8> {
        let mut bytes = format!(
            "\x1b[{};{}H",
            u32::from(self.row) + 1,
            u32::from(self.column) + 1
        )
        .into_bytes();
        if let Some(nonce) = nonce {
            bytes.extend_from_slice(
                Osc::NshTextInput(NshTextInput::Caret {
                    nonce,
                    bounds: self.candidate,
                })
                .to_string()
                .as_bytes(),
            );
        }
        bytes
    }

    pub fn frame_parts(self, mut image: Vec<u8>, nonce: Option<NonZeroU64>) -> [Vec<u8>; 2] {
        const END_SYNC: &[u8] = b"\x1b[?2026l";
        let synchronized = image.ends_with(END_SYNC);
        if synchronized {
            image.truncate(image.len() - END_SYNC.len());
        }
        let mut tail = self.bytes(nonce);
        if synchronized {
            tail.extend_from_slice(END_SYNC);
        }
        [image, tail]
    }
}
