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

//! Backend-independent native pixel frames and terminal graphics protocols.
//!
//! Native surfaces own UI state. The terminal output owner alone acknowledges
//! presentation; rendering and encoding never confer presentation authority.

pub mod inline;
mod input;
pub mod kitty;
mod wire;
pub use input::*;
pub use nsh_core::geometry::{Bounds, DevicePixels, Point, Points, Size, point, px, size};
/// Logical points, retained for terminal input geometry.
pub type Pixels = Points;

use std::{
    hash::{Hash, Hasher},
    ops::Deref,
    sync::{Arc, Mutex},
};

/// Axis-aligned rectangle in top-down physical device pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PixelRect {
    /// Left pixel coordinate.
    pub x: u32,
    /// Top pixel coordinate.
    pub y: u32,
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

impl PixelRect {
    /// Constructs a pixel rectangle.
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the rectangle covers zero pixels.
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Exclusive right edge in pixels.
    pub const fn right(&self) -> u32 {
        self.x.saturating_add(self.width)
    }

    /// Exclusive bottom edge in pixels.
    pub const fn bottom(&self) -> u32 {
        self.y.saturating_add(self.height)
    }

    /// Area in pixels.
    pub const fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    /// Clamps the rectangle to viewport bounds, returning None if empty.
    pub fn clamped(self, max_width: u32, max_height: u32) -> Option<Self> {
        let x0 = self.x.min(max_width);
        let y0 = self.y.min(max_height);
        let x1 = self.right().min(max_width);
        let y1 = self.bottom().min(max_height);
        (x1 > x0 && y1 > y0).then_some(Self::new(x0, y0, x1 - x0, y1 - y0))
    }

    /// Bounding union of two rectangles.
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// Whether two rectangles overlap by at least one pixel.
    pub const fn intersects(&self, other: &Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Changed regions of a capture relative to the immediately preceding frame.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum FrameDamage {
    /// Complete viewport must be drawn.
    #[default]
    Full,
    /// Disjoint changed pixel rectangles.
    Rects(Vec<PixelRect>),
}

impl FrameDamage {
    const MAX_RECTS: usize = 16;

    /// Unions additional damage into self while bounding rectangle count.
    pub fn merge(&mut self, other: &Self) {
        match (self, other) {
            (Self::Full, _) => {}
            (slot, Self::Full) => *slot = Self::Full,
            (Self::Rects(dst), Self::Rects(src)) => {
                for &rect in src {
                    if rect.is_empty() {
                        continue;
                    }
                    if let Some(existing) = dst.iter_mut().find(|r| r.intersects(&rect)) {
                        *existing = existing.union(rect);
                    } else if dst.len() < Self::MAX_RECTS {
                        dst.push(rect);
                    } else {
                        let merged = dst.iter().copied().fold(rect, PixelRect::union);
                        dst.clear();
                        dst.push(merged);
                    }
                }
            }
        }
    }
}

type FramePoolBuffers = Arc<Mutex<Vec<(u64, Vec<u8>)>>>;

/// Bounded pool of pre-faulted RGBA buffers tagged with their last synced version.
#[derive(Clone, Debug, Default)]
pub struct FramePool {
    buffers: FramePoolBuffers,
}

impl FramePool {
    const MAX_CACHED: usize = 3;

    /// Creates an empty pool.
    pub fn new() -> Self {
        Self::default()
    }

    fn take_synced(
        &self,
        src: &[u8],
        width: u32,
        target_version: u64,
        history: Option<&std::collections::VecDeque<(u64, FrameDamage)>>,
    ) -> PixelBuffer {
        let popped = {
            let mut guard = self.buffers.lock().unwrap();
            // Pick the freshest matching buffer to minimize dirty-rect sync work.
            let best = guard
                .iter()
                .enumerate()
                .filter(|(_, (_, b))| b.len() == src.len())
                .max_by_key(|(_, (v, _))| *v)
                .map(|(idx, _)| idx);
            best.map(|idx| guard.swap_remove(idx))
        };
        let mut buf = match popped {
            Some((buf_ver, mut buf)) => {
                let mut incremental = false;
                if target_version > 0
                    && buf_ver > 0
                    && buf_ver < target_version
                    && width > 0
                    && let Some(hist) = history
                {
                    let mut expected = buf_ver + 1;
                    let mut sync_dmg = FrameDamage::Rects(Vec::new());
                    let mut ok = true;
                    for (seq, dmg) in hist {
                        if *seq <= buf_ver {
                            continue;
                        }
                        if *seq > target_version {
                            break;
                        }
                        if *seq != expected {
                            ok = false;
                            break;
                        }
                        sync_dmg.merge(dmg);
                        expected += 1;
                    }
                    if ok
                        && expected == target_version + 1
                        && let FrameDamage::Rects(rects) = sync_dmg
                    {
                        let stride = width as usize * 4;
                        for r in rects {
                            let row_bytes = r.width as usize * 4;
                            let x_off = r.x as usize * 4;
                            for ry in 0..r.height as usize {
                                let off = (r.y as usize + ry) * stride + x_off;
                                buf[off..off + row_bytes]
                                    .copy_from_slice(&src[off..off + row_bytes]);
                            }
                        }
                        incremental = true;
                    }
                }
                if !incremental {
                    buf.copy_from_slice(src);
                }
                buf
            }
            None => {
                let mut buf = vec![0u8; src.len()];
                buf.copy_from_slice(src);
                buf
            }
        };
        if buf.len() != src.len() {
            buf.resize(src.len(), 0);
            buf.copy_from_slice(src);
        }
        PixelBuffer {
            bytes: buf,
            version: target_version,
            pool: Some(self.buffers.clone()),
        }
    }

    /// Drops all cached buffers, e.g. after viewport resize.
    pub fn clear(&self) {
        self.buffers.lock().unwrap().clear();
    }
}

/// Owned RGBA pixel storage that returns to its FramePool on drop.
#[derive(Default)]
pub struct PixelBuffer {
    bytes: Vec<u8>,
    version: u64,
    pool: Option<FramePoolBuffers>,
}

impl PixelBuffer {
    /// Wraps an unpooled owned RGBA buffer.
    pub fn owned(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            version: 0,
            pool: None,
        }
    }
}

impl std::fmt::Debug for PixelBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PixelBuffer")
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl Deref for PixelBuffer {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
impl std::ops::DerefMut for PixelBuffer {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl AsRef<[u8]> for PixelBuffer {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for PixelBuffer {
    fn drop(&mut self) {
        let Some(pool) = self.pool.take() else {
            return;
        };
        if self.bytes.is_empty() {
            return;
        }
        let Ok(mut guard) = pool.lock() else {
            return;
        };
        if guard.len() < FramePool::MAX_CACHED {
            guard.push((self.version, std::mem::take(&mut self.bytes)));
        }
    }
}

/// Identity of one draw from one surface and viewport generation.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FrameToken {
    pub(crate) issuer: Option<Arc<()>>,
    pub(crate) sequence: u64,
    pub(crate) viewport_generation: u64,
}
impl FrameToken {
    /// Creates an inert diagnostic token, never accepted as a presentation.
    pub fn inert(sequence: u64) -> Self {
        Self {
            sequence,
            ..Self::default()
        }
    }
    /// Monotonic draw sequence.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    /// Viewport generation at capture.
    pub fn viewport_generation(&self) -> u64 {
        self.viewport_generation
    }
}
impl PartialEq for FrameToken {
    fn eq(&self, other: &Self) -> bool {
        self.sequence == other.sequence
            && self.viewport_generation == other.viewport_generation
            && match (&self.issuer, &other.issuer) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}
impl Eq for FrameToken {}
impl Hash for FrameToken {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.issuer.as_ref().map(Arc::as_ptr).hash(state);
        self.sequence.hash(state);
        self.viewport_generation.hash(state);
    }
}

/// Native RGBA capture, owned independently of the mutable UI surface.
#[derive(Default)]
#[non_exhaustive]
pub struct PreparedFrame {
    frame: CandidateFrame,
}
impl PreparedFrame {
    /// Capture identity.
    pub fn token(&self) -> FrameToken {
        self.frame.token()
    }
    /// Physical pixel dimensions.
    pub fn size(&self) -> Size<DevicePixels> {
        self.frame.size
    }
    /// Tightly packed RGBA byte count.
    pub fn pixel_len(&self) -> usize {
        self.frame.pixels.len()
    }
    /// Changed pixel regions relative to the immediately preceding frame.
    pub fn damage(&self) -> &FrameDamage {
        &self.frame.damage
    }
    /// Transfers a native capture to the background encoder. No GPU work is implied.
    pub fn submit(self) -> anyhow::Result<SubmittedFrame> {
        Ok(SubmittedFrame { frame: self.frame })
    }
    /// Unwraps the capture directly without an intermediate submission wrapper.
    pub fn into_candidate(self) -> CandidateFrame {
        self.frame
    }
}
/// Owned native capture transferred to the background encoder.
#[derive(Default)]
#[non_exhaustive]
pub struct SubmittedFrame {
    frame: CandidateFrame,
}
impl SubmittedFrame {
    /// Capture identity.
    pub fn token(&self) -> FrameToken {
        self.frame.token()
    }
    /// Physical pixel dimensions.
    pub fn size(&self) -> Size<DevicePixels> {
        self.frame.size
    }
    /// Tightly packed RGBA byte count.
    pub fn pixel_len(&self) -> usize {
        self.frame.pixels.len()
    }
    /// Returns the completed capture without sampling mutable application state.
    pub fn complete(self) -> anyhow::Result<CandidateFrame> {
        Ok(self.frame)
    }
}
/// Straight RGBA8, top-down, awaiting the output owner's admission.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct CandidateFrame {
    pub(crate) token: FrameToken,
    pub(crate) size: Size<DevicePixels>,
    pub(crate) pixels: PixelBuffer,
    pub(crate) damage: FrameDamage,
    pub(crate) opaque: Option<bool>,
}
impl CandidateFrame {
    /// Capture identity.
    pub fn token(&self) -> FrameToken {
        self.token.clone()
    }
    /// Physical pixel dimensions.
    pub fn size(&self) -> Size<DevicePixels> {
        self.size
    }
    /// Tightly packed straight RGBA8 bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
    /// Changed pixel regions relative to the immediately preceding frame.
    pub fn damage(&self) -> &FrameDamage {
        &self.damage
    }
    /// Whether every pixel in this frame has alpha == 255.
    pub fn is_opaque(&self) -> bool {
        self.opaque.unwrap_or_else(|| {
            self.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        })
    }
}

/// Per-surface issuance and presentation ledger. Resize revokes old captures.
#[derive(Default)]
#[non_exhaustive]
pub struct FrameClock {
    issuer: Arc<()>,
    sequence: u64,
    generation: u64,
    size: Size<DevicePixels>,
    scale: f32,
    presented: Option<FrameToken>,
}
impl FrameClock {
    /// Validates geometry and revokes captures when physical size or density changes.
    pub fn set_viewport(&mut self, size: Size<DevicePixels>, scale: f32) -> Result<(), String> {
        rgba_len(size).map_err(|e| e.to_string())?;
        if !scale.is_finite() || scale <= 0.0 {
            return Err("invalid terminal pixel scale".into());
        }
        if size != self.size || scale != self.scale {
            self.generation = self
                .generation
                .checked_add(1)
                .ok_or("viewport generation exhausted")?;
            self.size = size;
            self.scale = scale;
            self.presented = None;
        }
        Ok(())
    }
    /// Revokes all outstanding captures when an app reloads or shuts down.
    pub fn revoke(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("viewport generation exhausted");
        self.presented = None;
    }
    /// Current device-pixel dimensions.
    pub fn size(&self) -> Size<DevicePixels> {
        self.size
    }
    /// Current logical-to-device scale.
    pub fn scale(&self) -> f32 {
        self.scale
    }
    /// Issues only a validated complete capture of the current viewport.
    pub fn prepare(&mut self, pixels: Vec<u8>) -> Result<PreparedFrame, String> {
        self.prepare_with(PixelBuffer::owned(pixels), FrameDamage::Full, None)
    }
    /// Issues a validated capture carrying explicit dirty regions and opacity.
    pub fn prepare_damaged(
        &mut self,
        pixels: PixelBuffer,
        damage: FrameDamage,
        opaque: bool,
    ) -> Result<PreparedFrame, String> {
        self.prepare_with(pixels, damage, Some(opaque))
    }
    fn prepare_with(
        &mut self,
        pixels: PixelBuffer,
        damage: FrameDamage,
        opaque: Option<bool>,
    ) -> Result<PreparedFrame, String> {
        if pixels.len() != rgba_len(self.size).map_err(|e| e.to_string())? {
            return Err("native capture size mismatch".into());
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("frame sequence exhausted")?;
        Ok(PreparedFrame {
            frame: CandidateFrame {
                token: FrameToken {
                    issuer: Some(self.issuer.clone()),
                    sequence: self.sequence,
                    viewport_generation: self.generation,
                },
                size: self.size,
                pixels,
                damage,
                opaque,
            },
        })
    }
    /// Whether the capture still belongs to this loaded surface and viewport.
    pub fn is_current(&self, token: &FrameToken) -> bool {
        token
            .issuer
            .as_ref()
            .is_some_and(|i| Arc::ptr_eq(i, &self.issuer))
            && token.sequence != 0
            && token.sequence <= self.sequence
            && token.viewport_generation == self.generation
    }
    /// Records an output-owner receipt, refusing foreign, stale and regressing tokens.
    pub fn mark_presented(&mut self, token: FrameToken) -> Result<(), String> {
        if !token
            .issuer
            .as_ref()
            .is_some_and(|i| Arc::ptr_eq(i, &self.issuer))
            || token.sequence == 0
            || token.sequence > self.sequence
            || token.viewport_generation != self.generation
            || self
                .presented
                .as_ref()
                .is_some_and(|p| token.sequence < p.sequence)
        {
            return Err("stale or foreign native frame receipt".into());
        }
        self.presented = Some(token);
        Ok(())
    }
    /// Last admitted output receipt, not input authority.
    pub fn presented(&self) -> Option<FrameToken> {
        self.presented.clone()
    }
}

/// Persistent straight-RGBA8 framebuffer with incremental tile-grid diffing
/// and pooled output copies, shared by macOS and Windows terminal captures.
pub struct FrameAccumulator {
    width: u32,
    height: u32,
    prev: Vec<u8>,
    non_opaque_count: usize,
    pool: FramePool,
    has_frame: bool,
    version: u64,
    history: std::collections::VecDeque<(u64, FrameDamage)>,
    tile_flags: Vec<u8>,
}

impl Default for FrameAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameAccumulator {
    const TILE_SIZE: u32 = 64;

    /// Creates an empty accumulator.
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            prev: Vec::new(),
            non_opaque_count: 0,
            pool: FramePool::new(),
            has_frame: false,
            version: 0,
            history: std::collections::VecDeque::new(),
            tile_flags: Vec::new(),
        }
    }

    /// Resizes the persistent RGBA backing store and resets full-frame state.
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.width == width && self.height == height && self.has_frame {
            return;
        }
        self.width = width;
        self.height = height;
        let pixels = width as usize * height as usize;
        self.prev.clear();
        self.prev.resize(pixels * 4, 0);
        self.non_opaque_count = pixels;
        // Replace the pool so in-flight PixelBuffers from the prior viewport
        // drop into the orphaned pool instead of colliding across resizes.
        self.pool = FramePool::new();
        self.has_frame = false;
        self.history.clear();
        let tx = width.div_ceil(Self::TILE_SIZE) as usize;
        let ty = height.div_ceil(Self::TILE_SIZE) as usize;
        self.tile_flags.clear();
        self.tile_flags.resize(tx * ty, 0);
    }

    /// Forces the next commit to report full-viewport damage.
    pub fn invalidate(&mut self) {
        self.has_frame = false;
        self.history.clear();
        self.pool = FramePool::new();
    }

    /// Whether a complete initial frame has been committed for this viewport.
    pub fn has_frame(&self) -> bool {
        self.has_frame
    }

    /// Commits a premultiplied BGRA8 region into the persistent straight RGBA8 buffer.
    pub fn commit_bgra_premul(
        &mut self,
        region: PixelRect,
        src: &[u8],
        src_stride: usize,
    ) -> Option<(PixelBuffer, FrameDamage, bool)> {
        self.commit_premul::<true, false>(region, src, src_stride)
    }

    /// Commits a bottom-up premultiplied BGRA8 region (e.g. CARenderer Metal texture)
    /// into the top-down straight RGBA8 buffer at top-down `region`.
    pub fn commit_bgra_premul_flipped(
        &mut self,
        region: PixelRect,
        src: &[u8],
        src_stride: usize,
    ) -> Option<(PixelBuffer, FrameDamage, bool)> {
        self.commit_premul::<true, true>(region, src, src_stride)
    }

    /// Commits a premultiplied RGBA8 region into the persistent straight RGBA8 buffer.
    pub fn commit_rgba_premul(
        &mut self,
        region: PixelRect,
        src: &[u8],
        src_stride: usize,
    ) -> Option<(PixelBuffer, FrameDamage, bool)> {
        self.commit_premul::<false, false>(region, src, src_stride)
    }

    fn commit_premul<const BGRA: bool, const FLIP_Y: bool>(
        &mut self,
        region: PixelRect,
        src: &[u8],
        src_stride: usize,
    ) -> Option<(PixelBuffer, FrameDamage, bool)> {
        let region = region.clamped(self.width, self.height)?;
        let tx_count = self.width.div_ceil(Self::TILE_SIZE) as usize;
        let dst_stride = self.width as usize * 4;
        let region_row_bytes = region.width as usize * 4;
        if src_stride < region_row_bytes
            || src.len() < (region.height as usize - 1) * src_stride + region_row_bytes
        {
            return None;
        }

        let tx0 = (region.x / Self::TILE_SIZE) as usize;
        let ty0 = (region.y / Self::TILE_SIZE) as usize;
        let tx1 = ((region.right() - 1) / Self::TILE_SIZE) as usize;
        let ty1 = ((region.bottom() - 1) / Self::TILE_SIZE) as usize;
        for ty in ty0..=ty1 {
            let base = ty * tx_count;
            self.tile_flags[base + tx0..=base + tx1].fill(0);
        }

        let mut any_changed = false;
        let mut non_opaque = self.non_opaque_count;
        let x0 = region.x as usize;

        for ry in 0..region.height as usize {
            let y = region.y as usize + ry;
            let ty_row = (y / Self::TILE_SIZE as usize) * tx_count;
            let src_ry = if FLIP_Y {
                region.height as usize - 1 - ry
            } else {
                ry
            };
            let src_row = &src[src_ry * src_stride..src_ry * src_stride + region_row_bytes];
            let dst_row = &mut self.prev
                [y * dst_stride + x0 * 4..y * dst_stride + (x0 + region.width as usize) * 4];

            let mut rx = 0usize;
            while rx < region.width as usize {
                let abs_x = x0 + rx;
                let tile_end_x =
                    ((abs_x / Self::TILE_SIZE as usize) + 1) * Self::TILE_SIZE as usize;
                let seg_end = (tile_end_x - x0).min(region.width as usize);
                let mut tile_changed = false;

                let s_slice = &src_row[rx * 4..seg_end * 4];
                let d_slice = &mut dst_row[rx * 4..seg_end * 4];
                for (s, d) in s_slice
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(d_slice.as_chunks_mut::<4>().0.iter_mut())
                {
                    let a = s[3];
                    let rgba = match a {
                        255 => {
                            if BGRA {
                                [s[2], s[1], s[0], 255]
                            } else {
                                [s[0], s[1], s[2], 255]
                            }
                        }
                        0 => [0, 0, 0, 0],
                        a => {
                            let a16 = u16::from(a);
                            let half = a16 / 2;
                            let un = |c: u8| ((u16::from(c) * 255 + half) / a16).min(255) as u8;
                            if BGRA {
                                [un(s[2]), un(s[1]), un(s[0]), a]
                            } else {
                                [un(s[0]), un(s[1]), un(s[2]), a]
                            }
                        }
                    };
                    if *d != rgba {
                        let old_opaque = d[3] == 255;
                        let new_opaque = rgba[3] == 255;
                        if old_opaque && !new_opaque {
                            non_opaque += 1;
                        } else if !old_opaque && new_opaque {
                            non_opaque -= 1;
                        }
                        d.copy_from_slice(&rgba);
                        tile_changed = true;
                    }
                }
                if tile_changed {
                    self.tile_flags[ty_row + abs_x / Self::TILE_SIZE as usize] = 1;
                    any_changed = true;
                }
                rx = seg_end;
            }
        }
        self.non_opaque_count = non_opaque;

        if !self.has_frame {
            self.has_frame = true;
            self.version += 1;
            self.history.clear();
            return Some((
                self.pool
                    .take_synced(&self.prev, self.width, self.version, None),
                FrameDamage::Full,
                self.non_opaque_count == 0,
            ));
        }
        if !any_changed {
            return None;
        }

        // Coalesce dirty 64x64 tiles row-by-row into horizontal runs, then merge
        // vertically adjacent runs with identical x spans.
        let mut rects: Vec<PixelRect> = Vec::new();
        let mut dirty_area = 0u64;
        for ty in ty0..=ty1 {
            let row_base = ty * tx_count;
            let py = (ty as u32) * Self::TILE_SIZE;
            let ph = Self::TILE_SIZE.min(self.height - py);
            let mut tx = tx0;
            while tx <= tx1 {
                if self.tile_flags[row_base + tx] == 0 {
                    tx += 1;
                    continue;
                }
                let start = tx;
                while tx <= tx1 && self.tile_flags[row_base + tx] != 0 {
                    tx += 1;
                }
                let px = (start as u32) * Self::TILE_SIZE;
                let px_end = ((tx as u32) * Self::TILE_SIZE).min(self.width);
                let run = PixelRect::new(px, py, px_end - px, ph);
                dirty_area += run.area();
                if let Some(prev) = rects
                    .iter_mut()
                    .rev()
                    .find(|r| r.x == run.x && r.width == run.width && r.bottom() == run.y)
                {
                    prev.height += run.height;
                } else {
                    rects.push(run);
                }
            }
        }

        let total_area = self.width as u64 * self.height as u64;
        let damage = if dirty_area * 100 >= total_area * 65 {
            FrameDamage::Full
        } else {
            let mut dmg = FrameDamage::Rects(Vec::new());
            dmg.merge(&FrameDamage::Rects(rects));
            dmg
        };
        self.version += 1;
        if self.history.len() >= 8 {
            self.history.pop_front();
        }
        self.history.push_back((self.version, damage.clone()));
        let buf = self
            .pool
            .take_synced(&self.prev, self.width, self.version, Some(&self.history));
        Some((buf, damage, self.non_opaque_count == 0))
    }
}

pub(crate) fn rgba_len(size: Size<DevicePixels>) -> anyhow::Result<usize> {
    let width = usize::try_from(size.width.0)?;
    let height = usize::try_from(size.height.0)?;
    anyhow::ensure!(
        width > 0 && height > 0 && width <= 16384 && height <= 16384,
        "invalid terminal viewport dimensions"
    );
    let bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("terminal pixel dimensions overflow"))?;
    anyhow::ensure!(
        bytes <= 256 * 1024 * 1024,
        "terminal viewport exceeds capture memory budget"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn clock() -> FrameClock {
        let mut clock = FrameClock::default();
        clock
            .set_viewport(size(DevicePixels(2), DevicePixels(2)), 1.0)
            .unwrap();
        clock
    }
    #[test]
    fn receipts_require_current_surface_and_geometry() {
        let mut clock = clock();
        let mut other = self::clock();
        let first = clock.prepare(vec![0; 16]).unwrap().token();
        assert!(other.mark_presented(first.clone()).is_err());
        assert!(
            clock
                .mark_presented(FrameToken::inert(first.sequence()))
                .is_err()
        );
        clock.mark_presented(first.clone()).unwrap();
        clock
            .set_viewport(size(DevicePixels(2), DevicePixels(2)), 2.0)
            .unwrap();
        assert!(clock.presented().is_none());
        assert!(clock.mark_presented(first).is_err());
        let new = clock.prepare(vec![0; 16]).unwrap().token();
        clock.mark_presented(new.clone()).unwrap();
        assert_eq!(clock.presented(), Some(new));
    }
    #[test]
    fn captured_pixels_and_identity_survive_background_transfer() {
        let mut clock = clock();
        let pixels = (0..16).collect::<Vec<_>>();
        let prepared = clock.prepare(pixels.clone()).unwrap();
        let token = prepared.token();
        let candidate = std::thread::spawn(move || prepared.submit().unwrap().complete().unwrap())
            .join()
            .unwrap();
        assert_eq!(candidate.token(), token);
        assert_eq!(candidate.pixels(), pixels);
        assert!(clock.presented().is_none());
        clock.mark_presented(token).unwrap();
    }
    #[test]
    fn receipt_cannot_regress_and_bad_capture_does_not_issue_a_frame() {
        let mut clock = clock();
        assert!(clock.prepare(vec![0; 15]).is_err());
        let first = clock.prepare(vec![0; 16]).unwrap().token();
        let second = clock.prepare(vec![0; 16]).unwrap().token();
        assert_eq!(first.sequence(), 1);
        clock.mark_presented(second.clone()).unwrap();
        assert!(clock.mark_presented(first).is_err());
        assert_eq!(clock.presented(), Some(second));
    }
    #[test]
    fn bounds_and_focus_are_validated_before_admission() {
        let mut clock = clock();
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(
                clock
                    .set_viewport(size(DevicePixels(2), DevicePixels(2)), scale)
                    .is_err()
            );
        }
        assert!(
            clock
                .set_viewport(size(DevicePixels(i32::MAX), DevicePixels(2)), 1.0)
                .is_err()
        );
        let mut input = InputAdmissions::default();
        let first = input.focus(Some(2)).unwrap();
        assert!(input.accepts(&first));
        assert_eq!(input.focus(Some(2)), Some(first.clone()));
        input.focus(None);
        let second = input.focus(Some(2)).unwrap();
        assert_ne!(first, second);
        assert!(!input.accepts(&first));
        let mut other = InputAdmissions::default();
        other.focus(Some(2));
        assert!(!other.accepts(&second));
    }

    #[test]
    fn accumulator_tracks_damage_flip_opacity_and_recycled_pool_buffers() {
        let mut acc = FrameAccumulator::default();
        acc.resize(128, 64);

        // Full opaque BGRA frame with a top/bottom gradient to verify row flipping.
        let mut bgra = vec![0u8; 128 * 64 * 4];
        for y in 0..64usize {
            for x in 0..128usize {
                let off = (y * 128 + x) * 4;
                bgra[off] = 10; // B
                bgra[off + 1] = 20; // G
                bgra[off + 2] = y as u8; // R encodes row index
                bgra[off + 3] = 255; // A
            }
        }
        let (buf1, dmg1, opaque1) = acc
            .commit_bgra_premul_flipped(PixelRect::new(0, 0, 128, 64), &bgra, 128 * 4)
            .unwrap();
        assert_eq!(dmg1, FrameDamage::Full);
        assert!(opaque1);
        // Bottom row of flipped BGRA (y=63) maps to top row of top-down RGBA (y=0).
        assert_eq!(&buf1[0..4], &[63, 20, 10, 255]);
        assert_eq!(&buf1[(63 * 128) * 4..(63 * 128) * 4 + 4], &[0, 20, 10, 255]);

        // Identical frame is skipped as a no-op.
        assert!(
            acc.commit_bgra_premul_flipped(PixelRect::new(0, 0, 128, 64), &bgra, 128 * 4)
                .is_none()
        );
        // Recycle buf1 back into the pool before mutating one tile.
        drop(buf1);

        // Mutate a single pixel in the right 64x64 tile with premultiplied semi-transparency.
        // Top-down row 5 corresponds to bottom-up row 58 in bgra.
        let patch_bgra = [0u8, 64, 128, 128]; // premul B=0, G=64, R=128, A=128 -> RGBA ~ (255, 128, 0, 128)
        let (buf2, dmg2, opaque2) = acc
            .commit_bgra_premul_flipped(PixelRect::new(80, 5, 1, 1), &patch_bgra, 4)
            .unwrap();
        assert!(!opaque2);
        assert_eq!(
            dmg2,
            FrameDamage::Rects(vec![PixelRect::new(64, 0, 64, 64)])
        );
        let p_off = (5 * 128 + 80) * 4;
        assert_eq!(&buf2[p_off..p_off + 4], &[255, 128, 0, 128]);
        // Untouched pixel from recycled buffer stayed intact.
        assert_eq!(&buf2[0..4], &[63, 20, 10, 255]);
        drop(buf2);

        // Restore that pixel back to opaque; accumulator transitions back to opaque=true.
        let restore_bgra = [10u8, 20, 58, 255];
        let (buf3, dmg3, opaque3) = acc
            .commit_bgra_premul_flipped(PixelRect::new(80, 5, 1, 1), &restore_bgra, 4)
            .unwrap();
        assert!(opaque3);
        assert_eq!(
            dmg3,
            FrameDamage::Rects(vec![PixelRect::new(64, 0, 64, 64)])
        );
        assert_eq!(&buf3[p_off..p_off + 4], &[58, 20, 10, 255]);
        drop(buf3);

        // Fresh accumulator: same-byte-length resize (128x64 -> 64x128) while old
        // v1 is still in flight and new v1 is held must never reuse old v1's pixels
        // in untouched tiles (e.g. second 64x64 tile at y=64).
        let mut isolated = FrameAccumulator::default();
        isolated.resize(128, 64);
        let old_full = [11u8, 22, 33, 255].repeat(128 * 64);
        let (old_v1, _, _) = isolated
            .commit_bgra_premul(PixelRect::new(0, 0, 128, 64), &old_full, 128 * 4)
            .unwrap();
        isolated.resize(64, 128);
        let new_full = [99u8, 99, 99, 255].repeat(64 * 128);
        let (_new_v1_held, nd1, _) = isolated
            .commit_bgra_premul(PixelRect::new(0, 0, 64, 128), &new_full, 64 * 4)
            .unwrap();
        assert_eq!(nd1, FrameDamage::Full);
        // Drop pre-resize v1 while new v1 is still in flight; only old_v1 could be
        // popped if pools weren't isolated.
        drop(old_v1);
        let (nb2, nd2, _) = isolated
            .commit_bgra_premul(PixelRect::new(0, 0, 1, 1), &[200u8, 150, 100, 255], 4)
            .unwrap();
        assert_eq!(nd2, FrameDamage::Rects(vec![PixelRect::new(0, 0, 64, 64)]));
        assert_eq!(&nb2[0..4], &[100, 150, 200, 255]);
        let tile2_off = 64 * 64 * 4;
        assert_eq!(&nb2[tile2_off..tile2_off + 4], &[99, 99, 99, 255]);
    }
}
