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

//! Shared admission for actual GPU pixels and fallible image encoders.

use std::io::{self, Write};

use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};

use crate::{CandidateFrame, FrameDamage, PixelRect};

pub(crate) const MAX_FIXED_TILES: u32 = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CellTile {
    pub index: u16,
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub rows: u16,
    pub rect: PixelRect,
}

pub(crate) fn dimensions(frame: &CandidateFrame) -> Result<(u32, u32)> {
    let bytes = crate::rgba_len(frame.size)?;
    ensure!(
        frame.token.sequence != 0 && frame.pixels.len() == bytes,
        "inert or malformed terminal RGBA frame"
    );
    Ok((
        u32::try_from(frame.size.width.0)?,
        u32::try_from(frame.size.height.0)?,
    ))
}

pub(crate) fn png_region(rgba: &[u8], width: u32, height: u32, opaque: bool) -> Result<Vec<u8>> {
    let mut output = FrameBytes::new();
    if opaque {
        let mut rgb = Vec::new();
        let rgb_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| anyhow::anyhow!("terminal RGB size overflow"))?;
        rgb.try_reserve_exact(rgb_len)?;
        for px in rgba.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        PngEncoder::new_with_quality(&mut output, CompressionType::Fast, FilterType::Sub)
            .write_image(&rgb, width, height, ExtendedColorType::Rgb8)?;
    } else {
        PngEncoder::new_with_quality(&mut output, CompressionType::Fast, FilterType::Sub)
            .write_image(rgba, width, height, ExtendedColorType::Rgba8)?;
    }
    Ok(output.into_vec())
}

pub(crate) fn crop_rgba(src: &[u8], src_width: u32, rect: PixelRect) -> Result<Vec<u8>> {
    let dst_row_bytes = rect.width as usize * 4;
    let total = dst_row_bytes
        .checked_mul(rect.height as usize)
        .ok_or_else(|| anyhow::anyhow!("crop buffer overflow"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(total)?;
    let src_stride = src_width as usize * 4;
    let x_off = rect.x as usize * 4;
    for ry in 0..rect.height as usize {
        let start = (rect.y as usize + ry) * src_stride + x_off;
        out.extend_from_slice(&src[start..start + dst_row_bytes]);
    }
    Ok(out)
}

/// Maps pixel damage onto a deterministic <= 64-tile cell-aligned grid.
/// Returns None when full-frame replacement is required or cheaper.
pub(crate) fn dirty_fixed_tiles(
    width: u32,
    height: u32,
    columns: u16,
    rows: u16,
    damage: &FrameDamage,
) -> Option<Vec<CellTile>> {
    let FrameDamage::Rects(rects) = damage else {
        return None;
    };
    if rects.is_empty() {
        return None;
    }
    let cols_u32 = u32::from(columns);
    let rows_u32 = u32::from(rows);
    if !width.is_multiple_of(cols_u32) || !height.is_multiple_of(rows_u32) {
        return None;
    }
    let cell_w = width / cols_u32;
    let cell_h = height / rows_u32;
    // Wider horizontal bands match text-line edits while keeping vertical
    // granularity tight, minimizing per-file temp I/O and total pixel area.
    let tile_cols = columns.div_ceil(8).max(1);
    let tile_rows = rows.div_ceil(16).max(1);
    let gx = columns.div_ceil(tile_cols);
    let gy = rows.div_ceil(tile_rows);
    let total_tiles = usize::from(gx) * usize::from(gy);
    debug_assert!(total_tiles <= MAX_FIXED_TILES as usize);

    let mut dirty = Vec::new();
    for ty in 0..gy {
        let r0 = ty * tile_rows;
        let r1 = (r0 + tile_rows).min(rows);
        let y0 = u32::from(r0) * cell_h;
        let y1 = u32::from(r1) * cell_h;
        for tx in 0..gx {
            let c0 = tx * tile_cols;
            let c1 = (c0 + tile_cols).min(columns);
            let x0 = u32::from(c0) * cell_w;
            let x1 = u32::from(c1) * cell_w;
            let tile_rect = PixelRect::new(x0, y0, x1 - x0, y1 - y0);
            if rects.iter().any(|r| r.intersects(&tile_rect)) {
                dirty.push(CellTile {
                    index: ty * gx + tx,
                    col: c0,
                    row: r0,
                    cols: c1 - c0,
                    rows: r1 - r0,
                    rect: tile_rect,
                });
            }
        }
    }
    if dirty.is_empty() || dirty.len() * 2 > total_tiles {
        return None;
    }
    Some(dirty)
}

/// Snaps pixel damage to tight cell-aligned rectangles for inline protocols
/// (Sixel and iTerm2) that overwrite cells in-place without fixed image IDs.
pub(crate) fn dirty_cell_rects(
    width: u32,
    height: u32,
    columns: u16,
    rows: u16,
    damage: &FrameDamage,
    sixel_align: bool,
) -> Option<Vec<CellTile>> {
    let FrameDamage::Rects(rects) = damage else {
        return None;
    };
    if rects.is_empty() {
        return None;
    }
    let cols_u32 = u32::from(columns);
    let rows_u32 = u32::from(rows);
    if !width.is_multiple_of(cols_u32) || !height.is_multiple_of(rows_u32) {
        return None;
    }
    let cell_w = width / cols_u32;
    let cell_h = height / rows_u32;

    let align_sixel_end = |r0: u16, mut r1: u16| -> Option<u16> {
        if !sixel_align {
            return Some(r1);
        }
        while !((u32::from(r1 - r0) * cell_h).is_multiple_of(6)) {
            r1 += 1;
            if r1 >= rows {
                return None;
            }
        }
        // Under DECSDM reset (?80l), a Sixel patch reaching the bottom row can
        // trigger terminal scrolling; fall back to a full DECSDM (?80h) frame.
        (r1 < rows).then_some(r1)
    };

    let mut merged: Vec<(u16, u16, u16, u16)> = Vec::with_capacity(rects.len());
    for rect in rects {
        let Some(r) = rect.clamped(width, height) else {
            continue;
        };
        let c0 = (r.x / cell_w) as u16;
        let c1 = r.right().div_ceil(cell_w).min(cols_u32) as u16;
        let r0 = (r.y / cell_h) as u16;
        let r1 = align_sixel_end(r0, r.bottom().div_ceil(cell_h).min(rows_u32) as u16)?;
        let mut cur = (c0, r0, c1, r1);
        let mut i = 0;
        while i < merged.len() {
            let m = merged[i];
            if cur.0 <= m.2 && m.0 <= cur.2 && cur.1 <= m.3 && m.1 <= cur.3 {
                let nr0 = cur.1.min(m.1);
                let nr1 = align_sixel_end(nr0, cur.3.max(m.3))?;
                cur = (cur.0.min(m.0), nr0, cur.2.max(m.2), nr1);
                merged.swap_remove(i);
                i = 0;
            } else {
                i += 1;
            }
        }
        merged.push(cur);
    }

    let mut covered_cells = 0u64;
    let mut tiles = Vec::with_capacity(merged.len());
    for (idx, (c0, r0, c1, r1)) in merged.into_iter().enumerate() {
        let cols = c1 - c0;
        let rows = r1 - r0;
        covered_cells += u64::from(cols) * u64::from(rows);
        tiles.push(CellTile {
            index: idx as u16,
            col: c0,
            row: r0,
            cols,
            rows,
            rect: PixelRect::new(
                u32::from(c0) * cell_w,
                u32::from(r0) * cell_h,
                u32::from(cols) * cell_w,
                u32::from(rows) * cell_h,
            ),
        });
    }
    let total_cells = u64::from(columns) * u64::from(rows);
    if tiles.is_empty() || covered_cells * 100 >= total_cells * 55 {
        return None;
    }
    Some(tiles)
}

pub(crate) fn append_base64(output: &mut FrameBytes, raw: &[u8]) -> Result<()> {
    let encoded_len = base64::encoded_len(raw.len(), true)
        .ok_or_else(|| anyhow::anyhow!("base64 wire size overflow"))?;
    output.try_reserve(encoded_len)?;
    let start = output.bytes.len();
    output.bytes.resize(start + encoded_len, 0);
    let written = STANDARD
        .encode_slice(raw, &mut output.bytes[start..])
        .map_err(|e| anyhow::anyhow!("base64 encode failed: {e}"))?;
    output.bytes.truncate(start + written);
    Ok(())
}

/// Propagates actual allocation failures through each encoder's writer.
pub(crate) struct FrameBytes {
    bytes: Vec<u8>,
}

impl FrameBytes {
    pub(crate) fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    pub(crate) fn into_vec(self) -> Vec<u8> {
        self.bytes
    }

    pub(crate) fn try_reserve(&mut self, additional: usize) -> io::Result<()> {
        self.bytes.try_reserve(additional).map_err(io::Error::other)
    }
}

impl Write for FrameBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.try_reserve(bytes.len())?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
