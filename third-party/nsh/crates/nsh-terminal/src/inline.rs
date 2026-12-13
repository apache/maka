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

//! Full-viewport Sixel and iTerm2 images for an already owned alternate screen.
//!
//! The embedding driver negotiates image support, real viewport geometry and
//! mouse units independently. Sixel additionally needs a verified static display
//! mode (DECSDM 80) that the driver saves and restores through its sole reader
//! and writer. These codecs neither query stdin nor change that session mode.
//!
//! Each transaction replaces the owned alternate viewport's full image and
//! restores the cursor to its top left. An opaque Sixel replacement can retain
//! the previous image until the new DCS is complete. Erase it before leaving
//! that alternate screen; never apply this full-viewport contract to the user's
//! main screen. Neither protocol supplies a per-image success acknowledgement.
//! The sole output owner's complete write and flush receipt is the available
//! publication fact; it does not authorize input or prove scanout.

use std::io::Write;

use anyhow::{Result, ensure};

use crate::{CandidateFrame, FrameDamage, FrameToken, wire};

/// A negotiated image transport for the same complete native scene.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InlineProtocol {
    /// Palette-based Sixel; the terminal must clip a final partial six-row band.
    Sixel,
    /// OSC 1337 File-streaming PNG, sized to the actual viewport's character cells.
    /// Its payload may exceed generic OSC limits; the embedder must establish
    /// this protocol's streaming support on its actual terminal transport.
    Iterm2,
}

/// A complete transaction awaiting the sole terminal writer's receipt.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct InlineFrame {
    token: FrameToken,
    bytes: Vec<u8>,
}

impl InlineFrame {
    /// An inert empty transaction carrying `token` for scheduler state-machine tests.
    pub fn inert(token: FrameToken) -> Self {
        Self {
            token,
            bytes: Vec::new(),
        }
    }

    /// Encodes the actual GPU readback without rescaling its pixels or reducing
    /// the selected codec's colour palette.
    ///
    /// Run on the existing graphics worker, outside the output owner's IO lock.
    /// `synchronized` is an independently negotiated synchronized-update
    /// capability. The transaction includes all of its matching controls.
    /// `same_viewport_flushed` is the sole writer's proof that a previous whole
    /// image transaction was written and flushed since the last viewport
    /// geometry change. Pass false without that receipt. Only fully opaque
    /// Sixel pixels can replace that image without first erasing the viewport.
    pub fn encode(
        frame: &CandidateFrame,
        protocol: InlineProtocol,
        columns: u16,
        rows: u16,
        synchronized: bool,
        same_viewport_flushed: bool,
    ) -> Result<Self> {
        Self::encode_with_damage(
            frame,
            protocol,
            columns,
            rows,
            synchronized,
            same_viewport_flushed,
            &FrameDamage::Full,
        )
    }

    /// Encodes incremental cell-aligned dirty rectangles when the viewport is
    /// already flushed and opaque, falling back to a full viewport update otherwise.
    pub fn encode_with_damage(
        frame: &CandidateFrame,
        protocol: InlineProtocol,
        columns: u16,
        rows: u16,
        synchronized: bool,
        same_viewport_flushed: bool,
        damage: &FrameDamage,
    ) -> Result<Self> {
        ensure!(
            columns > 0 && rows > 0,
            "terminal cell dimensions must be nonzero"
        );
        let (width, height) = wire::dimensions(frame)?;
        let opaque = frame.is_opaque();
        let mut output = wire::FrameBytes::new();
        if synchronized {
            output.write_all(b"\x1b[?2026h")?;
        }
        let suffix = if synchronized {
            b"\x1b[H\x1b[?2026l".as_slice()
        } else {
            b"\x1b[H".as_slice()
        };

        let sixel_align = protocol == InlineProtocol::Sixel;
        let dirty_tiles = if same_viewport_flushed && opaque {
            wire::dirty_fixed_tiles(width, height, columns, rows, damage, sixel_align)
        } else {
            None
        };

        let sixel_opts = icy_sixel::EncodeOptions {
            diffusion: 0.0,
            ..icy_sixel::EncodeOptions::default()
        };

        if let Some(tiles) = dirty_tiles {
            if protocol == InlineProtocol::Sixel {
                // DECSDM (?80h) pins Sixel origin to (1,1); reset it around
                // cursor-addressed patches and restore it before exiting.
                output.write_all(b"\x1b[?80l")?;
            }
            for tile in tiles {
                write!(
                    output,
                    "\x1b[{};{}H",
                    u32::from(tile.row) + 1,
                    u32::from(tile.col) + 1
                )?;
                let patch = wire::crop_rgba(frame.pixels(), width, tile.rect)?;
                match protocol {
                    InlineProtocol::Sixel => icy_sixel::sixel_encode_into(
                        &patch,
                        usize::try_from(tile.rect.width)?,
                        usize::try_from(tile.rect.height)?,
                        &sixel_opts,
                        &mut output,
                    )?,
                    InlineProtocol::Iterm2 => write_iterm2_image(
                        &mut output,
                        &patch,
                        tile.rect.width,
                        tile.rect.height,
                        tile.cols,
                        tile.rows,
                        true,
                    )?,
                }
            }
            if protocol == InlineProtocol::Sixel {
                output.write_all(b"\x1b[?80h")?;
            }
            output.write_all(suffix)?;
            return Ok(Self {
                token: frame.token(),
                bytes: output.into_vec(),
            });
        }

        output.write_all(b"\x1b[H")?;
        if protocol != InlineProtocol::Sixel || !same_viewport_flushed || !opaque {
            output.write_all(b"\x1b[2J")?;
        }
        match protocol {
            InlineProtocol::Sixel => icy_sixel::sixel_encode_into(
                frame.pixels(),
                usize::try_from(width)?,
                usize::try_from(height)?,
                &sixel_opts,
                &mut output,
            )?,
            InlineProtocol::Iterm2 => {
                write_iterm2_image(
                    &mut output,
                    frame.pixels(),
                    width,
                    height,
                    columns,
                    rows,
                    opaque,
                )?;
            }
        }
        output.write_all(suffix)?;
        Ok(Self {
            token: frame.token(),
            bytes: output.into_vec(),
        })
    }

    /// The original draw's identity, still awaiting its actual output receipt.
    pub fn token(&self) -> FrameToken {
        self.token.clone()
    }

    /// Complete indivisible bytes, including any synchronized-update controls.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Transfers the complete inline image transaction to its writer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Clears only the complete alternate viewport already owned by the embedder.
///
/// Flush before leaving the alternate screen, then restore the driver's saved
/// DECSDM and input modes. This neither erases scrollback nor deletes Kitty ids.
pub fn cleanup() -> &'static [u8] {
    b"\x1b[H\x1b[2J"
}

fn write_iterm2_image(
    output: &mut wire::FrameBytes,
    rgba: &[u8],
    width: u32,
    height: u32,
    columns: u16,
    rows: u16,
    opaque: bool,
) -> Result<()> {
    let png = wire::png_region(rgba, width, height, opaque)?;
    let header = format!(
        "\x1b]1337;File=inline=1;size={};width={columns};height={rows};preserveAspectRatio=0:",
        png.len()
    );
    output.write_all(header.as_bytes())?;
    wire::append_base64(output, &png)?;
    output.write_all(b"\x07")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    fn frame() -> CandidateFrame {
        CandidateFrame {
            token: FrameToken {
                issuer: Some(std::sync::Arc::new(())),
                sequence: 7,
                viewport_generation: 2,
            },
            size: crate::size(crate::DevicePixels(2), crate::DevicePixels(6)),
            pixels: crate::PixelBuffer::owned(
                [
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0,
                    255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 255, 0, 0, 255, 0,
                    255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
                ]
                .to_vec(),
            ),
            damage: crate::FrameDamage::Full,
            opaque: None,
        }
    }

    #[test]
    fn the_same_native_scene_survives_both_inline_transports() {
        let source = frame();
        for protocol in [InlineProtocol::Sixel, InlineProtocol::Iterm2] {
            let encoded = InlineFrame::encode(&source, protocol, 1, 1, false, false).unwrap();
            assert_eq!(encoded.token(), source.token());
            let bytes = encoded.into_bytes();
            let payload = bytes
                .strip_prefix(b"\x1b[H\x1b[2J")
                .unwrap()
                .strip_suffix(b"\x1b[H")
                .unwrap();
            let pixels = match protocol {
                InlineProtocol::Sixel => {
                    let decoded = icy_sixel::SixelImage::decode(payload).unwrap();
                    assert_eq!((decoded.width, decoded.height), (2, 6));
                    decoded.pixels
                }
                InlineProtocol::Iterm2 => {
                    let payload = std::str::from_utf8(payload).unwrap();
                    let (header, png) = payload
                        .strip_suffix('\x07')
                        .unwrap()
                        .split_once(':')
                        .unwrap();
                    let header = header
                        .strip_prefix("\x1b]1337;File=inline=1;size=")
                        .unwrap();
                    let (size, geometry) = header.split_once(';').unwrap();
                    assert_eq!(geometry, "width=1;height=1;preserveAspectRatio=0");
                    let png = STANDARD.decode(png).unwrap();
                    assert_eq!(size.parse::<usize>().unwrap(), png.len());
                    let decoded =
                        image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                            .unwrap()
                            .into_rgba8();
                    assert_eq!(decoded.dimensions(), (2, 6));
                    decoded.into_raw()
                }
            };
            assert_eq!(pixels, source.pixels());
        }
    }

    #[test]
    fn whole_transactions_include_controls_and_reject_inert_frames() {
        let source = frame();
        for protocol in [InlineProtocol::Sixel, InlineProtocol::Iterm2] {
            let encoded = InlineFrame::encode(&source, protocol, 1, 1, true, false).unwrap();
            assert!(encoded.bytes().starts_with(b"\x1b[?2026h\x1b[H\x1b[2J"));
            assert!(encoded.bytes().ends_with(b"\x1b[H\x1b[?2026l"));
            assert!(
                InlineFrame::encode(&CandidateFrame::default(), protocol, 1, 1, false, false)
                    .is_err()
            );
            assert!(InlineFrame::encode(&source, protocol, 0, 1, false, false).is_err());

            let without_sync = InlineFrame::encode(&source, protocol, 1, 1, false, false).unwrap();
            assert_eq!(encoded.bytes().len(), without_sync.bytes().len() + 16);
        }
    }

    #[test]
    fn opaque_sixel_replaces_every_pixel_without_erasing_a_flushed_viewport() {
        let mut source = frame();
        source.size.height = crate::DevicePixels(7);
        source.pixels = crate::PixelBuffer::owned([0, 0, 0, 255, 255, 255, 255, 255].repeat(7));
        let first =
            InlineFrame::encode(&source, InlineProtocol::Sixel, 1, 1, false, false).unwrap();
        assert!(first.bytes().starts_with(b"\x1b[H\x1b[2J\x1bP"));
        let replacement =
            InlineFrame::encode(&source, InlineProtocol::Sixel, 1, 1, false, true).unwrap();
        assert!(
            !replacement
                .bytes()
                .windows(4)
                .any(|bytes| bytes == b"\x1b[2J")
        );
        let payload = replacement
            .bytes()
            .strip_prefix(b"\x1b[H")
            .unwrap()
            .strip_suffix(b"\x1b[H")
            .unwrap();
        let decoded = icy_sixel::SixelImage::decode(payload).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 12));
        assert_eq!(
            &decoded.pixels[..56],
            [0, 0, 0, 255, 255, 255, 255, 255].repeat(7)
        );
        assert_eq!(&decoded.pixels[56..], [0; 40]);
    }

    #[test]
    fn transparent_sixel_and_iterm_still_erase_the_previous_image() {
        let mut source = frame();
        for alpha in [0, 127, 128, 254] {
            source.pixels[3] = alpha;
            let encoded =
                InlineFrame::encode(&source, InlineProtocol::Sixel, 1, 1, false, true).unwrap();
            assert!(encoded.bytes().starts_with(b"\x1b[H\x1b[2J\x1bP"));
        }
        source.pixels[3] = 255;
        let encoded =
            InlineFrame::encode(&source, InlineProtocol::Iterm2, 1, 1, false, true).unwrap();
        assert!(encoded.bytes().starts_with(b"\x1b[H\x1b[2J\x1b]1337;"));
    }

    #[test]
    fn iterm_file_streaming_roundtrips_a_scene_larger_than_generic_osc_limits() {
        let mut source = frame();
        source.size = crate::size(crate::DevicePixels(1920), crate::DevicePixels(1200));
        let mut seed = 177u32;
        source.pixels = crate::PixelBuffer::owned(
            (0..1920 * 1200 * 4)
                .map(|index| {
                    if index % 4 == 3 {
                        return 255;
                    }
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    seed as u8
                })
                .collect(),
        );
        // Keep explicit alpha coverage in an otherwise opaque desktop image.
        source.pixels[3] = 127;
        let last_alpha = source.pixels.len() - 1;
        source.pixels[last_alpha] = 0;
        let encoded =
            InlineFrame::encode(&source, InlineProtocol::Iterm2, 120, 40, true, false).unwrap();
        let payload = encoded
            .bytes()
            .strip_prefix(b"\x1b[?2026h\x1b[H\x1b[2J")
            .unwrap()
            .strip_suffix(b"\x1b[H\x1b[?2026l")
            .unwrap();
        assert!(payload.len() > 1_048_576);
        assert!(encoded.bytes().len() > 8 * 1024 * 1024);
        let payload = std::str::from_utf8(payload).unwrap();
        let (header, png) = payload
            .strip_suffix('\x07')
            .unwrap()
            .split_once(':')
            .unwrap();
        let header = header
            .strip_prefix("\x1b]1337;File=inline=1;size=")
            .unwrap();
        let (size, geometry) = header.split_once(';').unwrap();
        assert_eq!(geometry, "width=120;height=40;preserveAspectRatio=0");
        let png = STANDARD.decode(png).unwrap();
        assert_eq!(size.parse::<usize>().unwrap(), png.len());
        let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (1920, 1200));
        assert_eq!(decoded.as_raw(), source.pixels());
    }

    #[test]
    fn inline_damage_patches_use_cursor_addressing_and_respect_sixel_decsdm_and_bottom_row() {
        let mut source = frame();
        // 10 cols x 10 rows with cell_w=10, cell_h=12 -> 100x120 opaque frame.
        source.size = crate::size(crate::DevicePixels(100), crate::DevicePixels(120));
        source.pixels = crate::PixelBuffer::owned([30, 40, 50, 255].repeat(100 * 120));

        // Mid-screen dirty rect: Sixel toggles DECSDM (?80l ... ?80h), positions cursor, skips 2J.
        let mid_damage = FrameDamage::Rects(vec![crate::PixelRect::new(20, 24, 10, 12)]);
        let sixel = InlineFrame::encode_with_damage(
            &source,
            InlineProtocol::Sixel,
            10,
            10,
            true,
            true,
            &mid_damage,
        )
        .unwrap();
        let sb = std::str::from_utf8(sixel.bytes()).unwrap();
        assert!(sb.starts_with("\x1b[?2026h\x1b[?80l\x1b[3;3H\x1bP"));
        assert!(sb.ends_with("\x1b[?80h\x1b[H\x1b[?2026l"));
        assert!(!sb.contains("\x1b[2J"));

        // Bottom-row dirty rect: Sixel falls back to a full DECSDM (?80h) frame to avoid scrolling.
        let bottom_damage = FrameDamage::Rects(vec![crate::PixelRect::new(20, 108, 10, 12)]);
        let sixel_bottom = InlineFrame::encode_with_damage(
            &source,
            InlineProtocol::Sixel,
            10,
            10,
            false,
            true,
            &bottom_damage,
        )
        .unwrap();
        let sbb = std::str::from_utf8(sixel_bottom.bytes()).unwrap();
        assert!(sbb.starts_with("\x1b[H\x1bP"));
        assert!(!sbb.contains("\x1b[?80l"));

        // iTerm2 partial damage overwrites only the dirty cell rect without erasing the screen.
        let iterm = InlineFrame::encode_with_damage(
            &source,
            InlineProtocol::Iterm2,
            10,
            10,
            true,
            true,
            &mid_damage,
        )
        .unwrap();
        let ib = std::str::from_utf8(iterm.bytes()).unwrap();
        assert!(ib.starts_with("\x1b[?2026h\x1b[3;3H\x1b]1337;File=inline=1;"));
        assert!(ib.contains("width=2;height=1;preserveAspectRatio=0:"));
        assert!(!ib.contains("\x1b[2J"));
    }

    #[test]
    fn inline_fixed_grid_prevents_partially_occluded_image_accumulation_and_aligns_sixel() {
        // Model a cell-referenced inline terminal (WezTerm / iTerm2): each cell
        // stores an image handle and an image is only freed when every cell
        // referencing it has been overwritten.
        let cols: usize = 80;
        let rows: usize = 24;
        let cell_w: u32 = 14;
        let cell_h: u32 = 35;
        let mut source = frame();
        source.size = crate::size(
            crate::DevicePixels((cols as u32 * cell_w) as i32),
            crate::DevicePixels((rows as u32 * cell_h) as i32),
        );
        source.pixels = crate::PixelBuffer::owned(
            [40, 50, 60, 255].repeat(cols * cell_w as usize * rows * cell_h as usize),
        );

        let mut grid = vec![0usize; cols * rows];
        let mut next_id = 1usize;

        for step in 0..200u32 {
            let dirty_col = (step % 40) as usize;
            let dirty_row = ((step / 40) % 10) as usize;
            let damage = FrameDamage::Rects(vec![crate::PixelRect::new(
                dirty_col as u32 * cell_w,
                dirty_row as u32 * cell_h,
                cell_w * 3,
                cell_h * 2,
            )]);
            let iterm = InlineFrame::encode_with_damage(
                &source,
                InlineProtocol::Iterm2,
                cols as u16,
                rows as u16,
                true,
                true,
                &damage,
            )
            .unwrap();
            let text = std::str::from_utf8(iterm.bytes()).unwrap();
            assert!(!text.contains("\x1b[2J"));
            let step_start_id = next_id;
            for part in text.split("\x1b[").skip(2) {
                let Some((pos, rest)) = part.split_once('H') else {
                    continue;
                };
                let Some((r_str, c_str)) = pos.split_once(';') else {
                    continue;
                };
                if !rest.starts_with("\x1b]1337;File=inline=1;") {
                    continue;
                }
                let row0 = r_str.parse::<usize>().unwrap() - 1;
                let col0 = c_str.parse::<usize>().unwrap() - 1;
                let w = rest
                    .split_once("width=")
                    .unwrap()
                    .1
                    .split_once(';')
                    .unwrap()
                    .0
                    .parse::<usize>()
                    .unwrap();
                let h = rest
                    .split_once("height=")
                    .unwrap()
                    .1
                    .split_once(';')
                    .unwrap()
                    .0
                    .parse::<usize>()
                    .unwrap();
                let id = next_id;
                next_id += 1;
                for r in row0..row0 + h {
                    for c in col0..col0 + w {
                        grid[r * cols + c] = id;
                    }
                }
            }
            for r in dirty_row..dirty_row + 2 {
                for c in dirty_col..dirty_col + 3 {
                    assert!(
                        grid[r * cols + c] >= step_start_id,
                        "dirty cell ({c}, {r}) missed update at step {step}"
                    );
                }
            }
        }
        let mut live: Vec<usize> = grid.clone();
        live.sort_unstable();
        live.dedup();
        assert!(
            live.len() <= 31,
            "expected bounded live inline images across fixed grid, got {}",
            live.len()
        );

        let mid = FrameDamage::Rects(vec![crate::PixelRect::new(0, cell_h * 2, cell_w, cell_h)]);
        let sixel_mid = InlineFrame::encode_with_damage(
            &source,
            InlineProtocol::Sixel,
            cols as u16,
            rows as u16,
            true,
            true,
            &mid,
        )
        .unwrap();
        let sm = std::str::from_utf8(sixel_mid.bytes()).unwrap();
        assert!(sm.contains("\x1b[?80l\x1b[1;1H\x1bP"));
        let dcs = sm
            .split("\x1bP")
            .nth(1)
            .unwrap()
            .split("\x1b\\")
            .next()
            .unwrap();
        let decoded =
            icy_sixel::SixelImage::decode(format!("\x1bP{dcs}\x1b\\").as_bytes()).unwrap();
        assert_eq!(decoded.height, 6 * cell_h as usize);
        assert_eq!(decoded.height % 6, 0);

        let bottom =
            FrameDamage::Rects(vec![crate::PixelRect::new(0, cell_h * 19, cell_w, cell_h)]);
        let sixel_bottom = InlineFrame::encode_with_damage(
            &source,
            InlineProtocol::Sixel,
            cols as u16,
            rows as u16,
            true,
            true,
            &bottom,
        )
        .unwrap();
        let sb = std::str::from_utf8(sixel_bottom.bytes()).unwrap();
        assert!(
            !sb.contains("\x1b[?80l"),
            "bottom Sixel band must fall back to full DECSDM"
        );
    }
}
