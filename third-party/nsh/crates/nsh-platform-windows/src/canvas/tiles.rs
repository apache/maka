//! A long drawing panned as a whole (and maybe zoomed,
//! [`nsh_core::canvas::tiles`]) shown as tiles: each rasterized once into a
//! [`TILE_PX`]-pixel Direct2D bitmap at a zoom level, and a pan or zoom only
//! draws those bitmaps moved and scaled, without recording or replaying the
//! drawing again.
//!
//! Direct2D's factory is single-threaded here, so tiles are rasterized on
//! the window's thread, within [`FRAME_BUDGET`] a frame (all of them when
//! nothing can stand in yet); [`TileCache::plan`] stands in for the ones not
//! ready (another level's, the previous drawing's), nearest the view's
//! center first, and the next frame is asked for until they are all there.
//! The level follows the zoom once it has rested [`SETTLE_MS`].
//!
//! A tile replays every operation that sets the state, but only the paints
//! that reach it ([`PaintIndex`], built once per drawing and slot values),
//! recorded into a command list with the tile's transform in place of the
//! pan and the zoom, then drawn into its bitmap.
//!
//! Other slots (a line width following the zoom) are shown once they rest
//! [`SETTLE_MS`]: then, as for a new drawing or an image that loaded, the
//! tiles are rasterized again while the old ones stand in.
//!
//! Under the tiles lies an overview ([`Overview`]): the whole content at a
//! coarse level, at most [`OVERVIEW_PX`] a side, made in the frames after
//! the visible tiles and kept apart from the cache's budget, so a tile not
//! ready (an area a zoom out or a quick pan brings in) shows the content
//! blurred rather than nothing. While the zoom moves no tile is rasterized
//! at the level it leaves: the tiles so far scale over the overview.

use std::{
    rc::Weak,
    time::{Duration, Instant},
};

use nsh_core::{
    NodeId,
    animation::AnimationValue,
    canvas::{
        CanvasOp, Damage, DamageScan, Drawing, Num,
        tiles::{
            MIN_TILED_OPS, PaintIndex, PanZoom, SETTLE_MS, TILE_BUDGET_BYTES, TILE_PX, TileCache,
            TileKey, budget_for, content_bounds, fitting_level, level_for, pan_zoom,
            tile_cull_rect, tile_rect, tile_transform, tiles_enabled, visible_tiles,
        },
    },
    geometry::{Bounds, Point, Points, Size, size},
};
use windows::Win32::Graphics::Direct2D::{
    Common::{D2D_RECT_F, D2D1_COMPOSITE_MODE_SOURCE_OVER},
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_INTERPOLATION_MODE_LINEAR, ID2D1Bitmap1,
};
use windows_numerics::Matrix3x2;

use super::{CanvasState, TextCache, blocks, record_tile, slot_number};
use crate::{gfx, render::DrawCx, surface::Surface};

/// The bytes of a tile's pixels.
const TILE_BYTES: usize = (TILE_PX * TILE_PX * 4) as usize;

/// How long a frame rasterizes missing tiles once some stand in: the rest
/// are rasterized in the frames after.
const FRAME_BUDGET: Duration = Duration::from_millis(4);

/// A tile's bitmap: given back to this thread's spares when the tile goes
/// (evicted, stale, a new overview), for the next tile to draw into rather
/// than making a texture each time.
pub(super) struct TileBitmap {
    bitmap: Option<ID2D1Bitmap1>,
    /// The device it belongs to ([`gfx::generation`]).
    device: u64,
}

/// The most spare tile bitmaps kept.
const MAX_SPARES: usize = 64;

thread_local! {
    /// Spare tile bitmaps, and the device they belong to.
    static SPARES: std::cell::RefCell<(u64, Vec<ID2D1Bitmap1>)> =
        const { std::cell::RefCell::new((0, Vec::new())) };
}

/// Drops this thread's spare tile bitmaps.
pub(super) fn clear_spares() {
    let _ = SPARES.try_with(|s| s.take());
}

impl TileBitmap {
    fn get(&self) -> &ID2D1Bitmap1 {
        self.bitmap.as_ref().expect("taken only on drop")
    }

    /// A bitmap of [`TILE_PX`] pixels square to draw a tile into: a spare
    /// one of the device, or a new one.
    fn take(gfx: &gfx::Gfx) -> Option<TileBitmap> {
        let device = gfx::generation();
        let spare = SPARES.with(|s| {
            let mut s = s.borrow_mut();
            if s.0 != device {
                *s = (device, Vec::new());
            }
            s.1.pop()
        });
        let bitmap = match spare {
            Some(b) => b,
            None => crate::render::target_bitmap(&gfx.dc, (TILE_PX, TILE_PX), 1.0).ok()?,
        };
        Some(TileBitmap {
            bitmap: Some(bitmap),
            device,
        })
    }
}

impl Drop for TileBitmap {
    fn drop(&mut self) {
        let Some(bitmap) = self.bitmap.take() else {
            return;
        };
        let _ = SPARES.try_with(|s| {
            let mut s = s.borrow_mut();
            // Another canvas may have spares of a newer device already.
            if s.0 == self.device && s.1.len() < MAX_SPARES {
                s.1.push(bitmap);
            }
        });
    }
}

/// The most device pixels a side of the overview takes ([`Overview`]).
const OVERVIEW_PX: f32 = 2048.0;

/// The content of a drawing whose bounds are unknown: tiles are then
/// limited by the view only.
const EVERYWHERE: f32 = 1e7;

fn everywhere() -> Bounds<Points> {
    Bounds {
        origin: Point::new(Points(-EVERYWHERE), Points(-EVERYWHERE)),
        size: Size::new(Points(2.0 * EVERYWHERE), Points(2.0 * EVERYWHERE)),
    }
}

/// The whole content rasterized at one coarse level, drawn under the tiles.
#[derive(Default)]
struct Overview {
    /// The drawing generation, pixel ratio and device it shows.
    generation: u64,
    pixel_ratio: f32,
    device: u64,
    /// Its tiles, and those still to rasterize.
    tiles: Vec<(TileKey, TileBitmap)>,
    todo: Vec<TileKey>,
}

impl Overview {
    /// An overview to make of `content` (in content points) at `pixel_ratio`:
    /// the finest level whose tiles of it take at most [`OVERVIEW_PX`] a side;
    /// `None` for content without bounds.
    fn start(
        content: Bounds<Points>,
        pixel_ratio: f32,
        generation: u64,
        device: u64,
    ) -> Option<Overview> {
        let side = content.size.width.0.max(content.size.height.0);
        if !(side.is_finite() && side > 0.0 && side < EVERYWHERE && pixel_ratio > 0.0) {
            return None;
        }
        let level = (2.0 * (OVERVIEW_PX / (side * pixel_ratio)).log2()).floor();
        if !level.is_finite() {
            return None;
        }
        let level = level.clamp(-40.0, 40.0) as i32;
        let tile = tile_rect(
            TileKey {
                level,
                col: 0,
                row: 0,
            },
            pixel_ratio,
        )
        .size
        .width
        .0;
        let span =
            |lo: f32, len: f32| (lo / tile).floor() as i32..=((lo + len) / tile).ceil() as i32 - 1;
        let cols = span(content.origin.x.0, content.size.width.0);
        let todo = span(content.origin.y.0, content.size.height.0)
            .flat_map(|row| cols.clone().map(move |col| TileKey { level, col, row }))
            .collect();
        Some(Overview {
            generation,
            pixel_ratio,
            device,
            tiles: Vec::new(),
            todo,
        })
    }
}

/// A canvas drawn as tiles ([`CanvasState::tiled`]).
pub(super) struct Tiled {
    pz: PanZoom,
    generation: u64,
    cache: TileCache<TileBitmap>,
    /// The cache's budget: it follows the view's size and pixel ratio.
    budget: usize,
    /// What the content paints, in content points.
    content: Bounds<Points>,
    /// The slot values the tiles show: those other than the pan's and the
    /// zoom's change the tiles only once they rest ([`SETTLE_MS`]).
    shown_args: Vec<Option<AnimationValue>>,
    /// Another slot changed since the last frame.
    args_changed: bool,
    /// Whether a slot other than the pan's and the zoom's changes what the
    /// drawing paints (a line width read by no stroke does not), by slot.
    paints: rustc_hash::FxHashMap<u16, bool>,
    /// When other slots last changed, while the tiles do not show them.
    quiet_since: Option<Instant>,
    /// Where the paints are, for the shown values: made by the first tile.
    index: Option<PaintIndex>,
    /// The drawing's `save … restore` blocks a tile may pass over
    /// ([`blocks`]), made with the index.
    blocks: Vec<u32>,
    /// The tiles' text layouts.
    text: TextCache,
    /// The level tiles are rasterized at: `None` before the first frame.
    level: Option<i32>,
    /// The zoom of the last frame, and when it last changed.
    zoom: f32,
    zoomed_at: Option<Instant>,
    /// Device pixels per content point at zoom 1, 0 until drawn.
    pixel_ratio: f32,
    /// The device the tiles were made on.
    device: u64,
    /// A frame (`again`) or a timer (`settling`) is asked for.
    again: bool,
    settling: bool,
    /// The overview shown, and the one being made for the current drawing.
    overview: Overview,
    building: Option<Overview>,
    /// The view, to ask for frames.
    surface: Weak<Surface>,
    id: NodeId,
}

impl Tiled {
    fn new(pz: PanZoom, surface: Weak<Surface>, id: NodeId) -> Self {
        Tiled {
            pz,
            generation: 0,
            cache: TileCache::new(TILE_BUDGET_BYTES),
            budget: TILE_BUDGET_BYTES,
            content: everywhere(),
            shown_args: Vec::new(),
            args_changed: false,
            paints: rustc_hash::FxHashMap::default(),
            quiet_since: None,
            index: None,
            blocks: Vec::new(),
            text: TextCache::default(),
            level: None,
            zoom: f32::NAN,
            zoomed_at: None,
            pixel_ratio: 0.0,
            device: 0,
            again: false,
            settling: false,
            overview: Overview::default(),
            building: None,
            surface,
            id,
        }
    }

    /// Whether slot `k` changes what `ops` paint after the pan.
    fn paints(&mut self, ops: &[CanvasOp], args: &[Option<AnimationValue>], k: u16) -> bool {
        let start = (self.pz.index + 1 + usize::from(self.pz.zoom.is_some())).min(ops.len());
        *self.paints.entry(k).or_insert_with(|| {
            DamageScan::default().damage(&ops[start..], |s| slot_number(args, s), |s| s == k)
                != Damage::None
        })
    }

    /// Whether slot `k` is the pan's or the zoom's.
    fn owns(&self, k: u16) -> bool {
        [Some(self.pz.x), Some(self.pz.y), self.pz.zoom].contains(&Some(Num::Slot(k)))
    }

    /// What the tiles show changed (a new drawing, other slots at `args`):
    /// the tiles so far stand in until the new ones are ready.
    fn invalidate(&mut self, ops: &[CanvasOp], args: &[Option<AnimationValue>]) {
        self.generation += 1;
        self.cache.set_drawing(self.generation);
        self.shown_args.clear();
        self.shown_args.extend_from_slice(args);
        self.args_changed = false;
        self.quiet_since = None;
        self.index = None;
        self.text.trim();
        self.content = content_bounds(ops, &self.pz, |s| slot_number(&self.shown_args, s))
            .unwrap_or_else(everywhere);
    }

    /// The next frame draws at `pixel_ratio` on `device`: tiles and overviews
    /// made for another one go, an overview still being made with them (its
    /// tiles so far cannot be drawn with the rest).
    fn show_on(&mut self, pixel_ratio: f32, device: u64) {
        if pixel_ratio != self.pixel_ratio {
            self.pixel_ratio = pixel_ratio;
            self.cache.set_pixel_ratio(pixel_ratio);
        }
        if device != self.device {
            self.device = device;
            self.cache.clear();
        }
        let stale = |o: &Overview| o.pixel_ratio != pixel_ratio || o.device != device;
        if stale(&self.overview) {
            self.overview = Overview::default();
        }
        if self.building.as_ref().is_some_and(stale) {
            self.building = None;
        }
    }

    /// The pan, in the view's points, and the zoom now.
    fn pan_zoom_now(&self, args: &[Option<AnimationValue>]) -> ((f32, f32), f32) {
        let n = |v: Num| v.get(|s| slot_number(args, s));
        ((n(self.pz.x), n(self.pz.y)), self.pz.zoom.map_or(1.0, n))
    }

    /// Asks for the next frame, once.
    fn again(&mut self) {
        if self.again {
            return;
        }
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        self.again = true;
        let id = self.id;
        surface.on_draw_frame(move |surface, _| {
            if let Some(view) = surface.view(id) {
                if let Some(c) = view.state_mut().canvas.as_mut()
                    && let Some(t) = c.tiled.get_mut()
                {
                    t.again = false;
                }
                view.changed();
            }
            false
        });
    }

    /// Asks for a frame in `rest`, once.
    fn settle(&mut self, rest: Duration) {
        if self.settling {
            return;
        }
        self.settling = true;
        let (surface, id) = (self.surface.clone(), self.id);
        let ms = rest.as_millis().min(u128::from(u32::MAX)) as u64 + 1;
        crate::input::after_ms(ms, move || {
            let Some(view) = surface.upgrade().and_then(|s| s.view(id)) else {
                return;
            };
            if let Some(c) = view.state_mut().canvas.as_mut()
                && let Some(t) = c.tiled.get_mut()
            {
                t.settling = false;
            }
            view.changed();
        });
    }
}

/// A new drawing of `canvas` (in view `id` of `surface`): drawn as tiles
/// when it is panned as a whole with at least [`MIN_TILED_OPS`] operations
/// after the pan, unless `NSH_CANVAS_TILES=0`.
pub(super) fn set(canvas: &mut CanvasState, drawing: &Drawing, surface: Weak<Surface>, id: NodeId) {
    let ops = &drawing.ops;
    let first = nsh_core::canvas::first_animated(ops);
    let pz = (tiles_enabled() && first < ops.len())
        .then(|| pan_zoom(ops, first))
        .flatten()
        .filter(|pz| ops.len() - (pz.index + 1) >= MIN_TILED_OPS);
    let tiled = canvas.tiled.get_mut();
    let Some(pz) = pz else {
        *tiled = None;
        return;
    };
    let t = match tiled {
        // The tiles so far stand in for the new drawing's: both are in the
        // space after the pan and the zoom.
        Some(t) => {
            t.pz = pz;
            t.paints.clear();
            t
        }
        tiled => tiled.insert(Box::new(Tiled::new(pz, surface, id))),
    };
    t.invalidate(ops, &canvas.args);
}

/// An image the drawing names loaded: tiles are rasterized again.
pub(super) fn images_changed(canvas: &mut CanvasState) {
    if let Some(t) = canvas.tiled.get_mut() {
        t.cache.mark_stale();
        t.index = None;
    }
}

/// Stores animated `values` for a tiled canvas; `None` when it is not
/// tiled, else whether its frame changes. A pan or zoom only moves the
/// tiles; other slots are shown once they rest. Only a slot's first value
/// shows at once.
pub(super) fn set_args(canvas: &mut CanvasState, values: &[(u16, AnimationValue)]) -> Option<bool> {
    let CanvasState {
        tiled,
        args,
        drawing,
        ..
    } = canvas;
    let t = tiled.get_mut().as_deref_mut()?;
    let (mut changed, mut first) = (false, false);
    for &(k, value) in values {
        if args.get(k as usize).copied().flatten() != Some(value) {
            changed = true;
            let unset = t.shown_args.get(k as usize).copied().flatten().is_none();
            // A slot that paints nothing (the zoom's line widths, with no
            // stroke reading them) leaves the tiles as they are.
            if !t.owns(k) && (unset || drawing.as_ref().is_some_and(|d| t.paints(&d.ops, args, k)))
            {
                t.args_changed = true;
                first |= unset;
            }
        }
    }
    for &(k, value) in values {
        let i = k as usize;
        if args.len() <= i {
            args.resize(i + 1, None);
        }
        args[i] = Some(value);
    }
    if first && let Some(drawing) = drawing {
        t.invalidate(&drawing.ops, args);
    }
    Some(changed)
}

/// Draws a tiled canvas of `(w, h)` points; false when it is not tiled.
pub(super) fn draw(
    cx: &mut DrawCx<'_>,
    canvas: &CanvasState,
    drawing: &Drawing,
    (w, h): (f32, f32),
) -> bool {
    let mut tiled = canvas.tiled.borrow_mut();
    let Some(t) = tiled.as_deref_mut() else {
        return false;
    };
    let now = Instant::now();
    let args = &canvas.args;
    let (pan, zoom) = t.pan_zoom_now(args);
    if !(zoom.is_finite() && zoom > 0.0 && pan.0.is_finite() && pan.1.is_finite()) {
        return true;
    }
    // SAFETY: a COM call between BeginDraw and EndDraw.
    let world = unsafe {
        let mut m = Matrix3x2::default();
        cx.dc.GetTransform(&mut m);
        m
    };
    // Device pixels per view point: the display's, and the views' scale.
    let world_scale = (world.M11 * world.M22 - world.M12 * world.M21).abs().sqrt();
    let pixel_ratio = cx.scale * if world_scale > 0.0 { world_scale } else { 1.0 };
    let device = gfx::generation();
    t.show_on(pixel_ratio, device);
    if zoom != t.zoom {
        if t.level.is_some() {
            t.zoomed_at = Some(now);
        }
        t.zoom = zoom;
    }
    // Rasterized at the zoom's level once it rests; until then the tiles of
    // the level so far scale.
    let wanted = level_for(zoom);
    let mut settle_in: Option<Duration> = None;
    // The zoom moved to another level and has not rested.
    let mut zooming = false;
    let level = match t.level {
        Some(level) if level != wanted => {
            let rest = t.zoomed_at.map_or(Duration::ZERO, |at| {
                (at + Duration::from_millis(SETTLE_MS)).saturating_duration_since(now)
            });
            if rest.is_zero() {
                wanted
            } else {
                settle_in = Some(rest);
                zooming = true;
                level
            }
        }
        _ => wanted,
    };
    t.level = Some(level);
    // Other slots, once they rest.
    if t.args_changed {
        t.args_changed = false;
        t.quiet_since = Some(now);
    }
    if let Some(at) = t.quiet_since {
        let rest = (at + Duration::from_millis(SETTLE_MS)).saturating_duration_since(now);
        if rest.is_zero() {
            t.invalidate(&drawing.ops, args);
        } else {
            settle_in = Some(settle_in.map_or(rest, |s| s.min(rest)));
        }
    }
    let points = size(Points(w), Points(h));
    let budget = budget_for(points, pixel_ratio);
    if budget != t.budget {
        t.budget = budget;
        t.cache.set_budget(budget);
    }
    let level = fitting_level(points, zoom, level, pixel_ratio, t.content, t.budget);
    // Whole device pixels: a tile rasterized at the zoom shows sharp.
    let snap = |v: f32| (v * pixel_ratio).round() / pixel_ratio;
    let pan = (snap(pan.0), snap(pan.1));
    let visible = visible_tiles(points, pan, zoom, level, pixel_ratio, t.content);

    // The overview of the drawing shown, made in the frames after the
    // visible tiles.
    let generation = t.generation;
    if t.overview.generation != generation
        && t.building
            .as_ref()
            .is_none_or(|b| b.generation != generation)
    {
        t.building = Overview::start(t.content, pixel_ratio, generation, device);
    }

    // The missing tiles, the nearest to the view's center first: while
    // nothing stands in, all of those the view shows (the margin's in the
    // frames after); else as many as the frame's budget allows, none while
    // the zoom moves (they would be of the level it leaves). Then the
    // overview's.
    let (missing, standing) = {
        let plan = t.cache.plan(&visible);
        (
            plan.missing,
            !plan.draw.is_empty() || !t.overview.tiles.is_empty(),
        )
    };
    let started = Instant::now();
    let mut made = 0;
    let mut left = false;
    let over = |made: usize| made > 0 && started.elapsed() >= FRAME_BUDGET;
    if !missing.is_empty() && !(zooming && standing) {
        let epoch = t.cache.epoch();
        // The view, in content points.
        let shown = (
            -pan.0 / zoom,
            -pan.1 / zoom,
            (w - pan.0) / zoom,
            (h - pan.1) / zoom,
        );
        let in_view = |key: TileKey| {
            let r = tile_rect(key, pixel_ratio);
            r.origin.x.0 < shown.2
                && r.origin.y.0 < shown.3
                && r.right().0 > shown.0
                && r.bottom().0 > shown.1
        };
        for &key in &missing {
            let wait = if standing { over(made) } else { !in_view(key) };
            if wait {
                left = true;
                continue;
            }
            match rasterize(cx, t, drawing, canvas, key) {
                Some(bitmap) => t.cache.insert(epoch, key, bitmap, TILE_BYTES),
                None => log::warn!("canvas: a tile could not be rasterized"),
            }
            made += 1;
        }
    }
    let visible_made = made;
    if !left && let Some(mut b) = t.building.take() {
        while !b.todo.is_empty() && !over(made) {
            let key = b.todo.remove(0);
            if let Some(bitmap) = rasterize(cx, t, drawing, canvas, key) {
                b.tiles.push((key, bitmap));
            }
            made += 1;
        }
        if b.todo.is_empty() {
            t.overview = b;
        } else {
            left = true;
            t.building = Some(b);
        }
    }
    if made > 0 {
        let [record, make, draw] = take_profile();
        log::debug!(
            "canvas: rasterized {visible_made} tiles and {} of the overview in {:.2} ms (recorded {record:.2}, bitmaps {make:.2}, drawn {draw:.2}); {}",
            made - visible_made,
            started.elapsed().as_secs_f64() * 1e3,
            if left { "more next frame" } else { "done" },
        );
    }
    if left {
        t.again();
    }

    let plan = t.cache.plan(&visible);
    // Content points to the target: the pan and the zoom, then the view's.
    let m = Matrix3x2 {
        M11: zoom,
        M12: 0.0,
        M21: 0.0,
        M22: zoom,
        M31: pan.0,
        M32: pan.1,
    } * world;
    // SAFETY: COM calls between BeginDraw and EndDraw; the bitmaps were made
    // on this device. Aliased: tiles meet edge to edge without seams.
    unsafe {
        let aa = cx.dc.GetAntialiasMode();
        cx.dc.SetTransform(&m);
        cx.dc.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        let overview = t
            .overview
            .tiles
            .iter()
            .map(|(key, bitmap)| (bitmap.get(), tile_rect(*key, pixel_ratio)));
        let tiles = plan
            .draw
            .iter()
            .map(|(_, bitmap, area)| (bitmap.get(), *area));
        for (bitmap, area) in overview.chain(tiles) {
            let dest = D2D_RECT_F {
                left: area.origin.x.0,
                top: area.origin.y.0,
                right: area.origin.x.0 + area.size.width.0,
                bottom: area.origin.y.0 + area.size.height.0,
            };
            cx.dc.DrawBitmap(
                bitmap,
                Some(&dest),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        cx.dc.SetAntialiasMode(aa);
        cx.dc.SetTransform(&world);
    }
    drop(plan);
    if let Some(rest) = settle_in {
        t.settle(rest);
    }
    true
}

/// Rasterizes tile `key` of `drawing` into a new bitmap of [`TILE_PX`]
/// pixels square.
fn rasterize(
    cx: &DrawCx<'_>,
    t: &mut Tiled,
    drawing: &Drawing,
    canvas: &CanvasState,
    key: TileKey,
) -> Option<TileBitmap> {
    rasterize_with(
        cx.gfx,
        t,
        drawing,
        &canvas.images,
        key,
        cx.text_params.as_ref(),
    )
}

thread_local! {
    /// Milliseconds spent recording tiles, making their bitmaps and drawing
    /// into them, since the last [`take_profile`].
    static PROFILE: std::cell::Cell<[f64; 3]> = const { std::cell::Cell::new([0.0; 3]) };
}

fn profile(i: usize, since: Instant) -> Instant {
    let now = Instant::now();
    PROFILE.with(|p| {
        let mut v = p.get();
        v[i] += (now - since).as_secs_f64() * 1e3;
        p.set(v);
    });
    now
}

fn take_profile() -> [f64; 3] {
    PROFILE.with(|p| p.replace([0.0; 3]))
}

fn rasterize_with(
    gfx: &gfx::Gfx,
    t: &mut Tiled,
    drawing: &Drawing,
    images: &rustc_hash::FxHashMap<std::sync::Arc<str>, Option<crate::image::CanvasBitmap>>,
    key: TileKey,
    text_params: Option<&windows::Win32::Graphics::DirectWrite::IDWriteRenderingParams>,
) -> Option<TileBitmap> {
    let ops = &drawing.ops;
    if t.index.is_none() {
        t.blocks = blocks(ops);
    }
    let index = t
        .index
        .get_or_insert_with(|| PaintIndex::build(ops, &t.pz, |k| slot_number(&t.shown_args, k)));
    let wanted: Vec<usize> = index
        .paints_in(tile_cull_rect(key, t.pixel_ratio))
        .collect();
    let at = Instant::now();
    let list = record_tile(
        gfx,
        ops,
        &t.pz,
        tile_transform(key, t.pixel_ratio),
        &wanted,
        &t.blocks,
        &t.shown_args,
        images,
        &mut t.text,
        text_params,
    )
    .map_err(|e| log::warn!("canvas: a tile not recorded: {e}"))
    .ok()?;
    let at = profile(0, at);
    let bitmap = TileBitmap::take(gfx)?;
    let at = profile(1, at);
    crate::decor::layer::with_context(gfx, |dc| {
        // SAFETY: a bitmap and closed command list on this device; EndDraw
        // pairs BeginDraw and with_context detaches the target.
        unsafe {
            dc.SetTarget(bitmap.get());
            dc.SetDpi(96.0, 96.0);
            dc.SetTransform(&Matrix3x2::identity());
            dc.BeginDraw();
            dc.Clear(None);
            dc.DrawImage(
                &list,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            dc.EndDraw(None, None)
        }
    })?
    .ok()?;
    profile(2, at);
    Some(bitmap)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nsh_core::{
        Color,
        canvas::{FillRule, Paint, PathOp},
    };
    use rustc_hash::FxHashMap;

    use super::{
        super::{TextCache, record, record_tile, tests::pixels},
        *,
    };

    /// A tree-like drawing: panned and zoomed, then `n` dots, lines and
    /// squares (each in a `save … restore`) scattered over 0 ..= 1000 content
    /// points, with a line width read from slot 3.
    fn dots(n: usize) -> Vec<CanvasOp> {
        let c = Num::Const;
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
            CanvasOp::LineWidth(Num::Slot(3)),
            CanvasOp::StrokeStyle(Paint::Color(Color(0x2060c0ff))),
        ];
        for i in 0..n {
            let x = (i * 37 % 1000) as f32;
            let y = (i * 91 % 1000) as f32;
            ops.push(CanvasOp::FillStyle(Paint::Color(Color(
                0xff000080 | ((i as u32 * 40) % 255) << 16,
            ))));
            ops.push(CanvasOp::BeginPath);
            ops.push(CanvasOp::Path(PathOp::Arc {
                x: c(x),
                y: c(y),
                radius: c(6.0),
                start: c(0.0),
                end: c(std::f32::consts::TAU),
                ccw: false,
            }));
            ops.push(CanvasOp::Fill(None, FillRule::NonZero));
            ops.push(CanvasOp::BeginPath);
            ops.push(CanvasOp::Path(PathOp::MoveTo(c(x), c(y))));
            ops.push(CanvasOp::Path(PathOp::LineTo(c(x + 20.0), c(y + 9.0))));
            ops.push(CanvasOp::Stroke(None));
            // A block of its own, passed over by the tiles it is not in.
            ops.push(CanvasOp::Save);
            ops.push(CanvasOp::Translate(c(x), c(y + 12.0)));
            ops.push(CanvasOp::GlobalAlpha(c(0.6)));
            ops.push(CanvasOp::FillStyle(Paint::Color(Color(0x30a040ff))));
            ops.push(CanvasOp::FillRect([c(-4.0), c(-4.0), c(8.0), c(8.0)]));
            ops.push(CanvasOp::Restore);
        }
        ops.push(CanvasOp::Restore);
        ops
    }

    fn args(values: &[f32]) -> Vec<Option<AnimationValue>> {
        values
            .iter()
            .map(|&v| Some(AnimationValue::Number(v)))
            .collect()
    }

    /// A tile, its paints culled, shows what the whole drawing replayed
    /// with the tile's transform as its pan and zoom shows, pixel for
    /// pixel (the 100 × 60 pixels at the tile's corner).
    #[test]
    fn a_tile_draws_what_the_whole_drawing_does() {
        let Ok(gfx) = gfx::get() else {
            // No Direct3D device, not even WARP.
            return;
        };
        let ops = dots(600);
        let pz = pan_zoom(&ops, 1).expect("panned and zoomed");
        assert!(pz.zoom.is_some());
        let images = FxHashMap::default();
        for (key, ratio) in [
            (
                TileKey {
                    level: 0,
                    col: 0,
                    row: 0,
                },
                1.0,
            ),
            (
                TileKey {
                    level: 0,
                    col: 2,
                    row: 1,
                },
                1.0,
            ),
            (
                TileKey {
                    level: 1,
                    col: 3,
                    row: 2,
                },
                1.0,
            ),
            (
                TileKey {
                    level: -1,
                    col: 1,
                    row: 1,
                },
                2.0,
            ),
        ] {
            let shown = args(&[0.0, 0.0, 1.0, 2.0]);
            let index = PaintIndex::build(&ops, &pz, |k| slot_number(&shown, k));
            let wanted: Vec<usize> = index.paints_in(tile_cull_rect(key, ratio)).collect();
            let mut text = TextCache::default();
            let t = tile_transform(key, ratio);
            let tile = record_tile(
                &gfx,
                &ops,
                &pz,
                t,
                &wanted,
                &blocks(&ops),
                &shown,
                &images,
                &mut text,
                None,
            )
            .unwrap();
            // The whole drawing, its pan and zoom the tile's transform.
            let whole_args = args(&[t[4] as f32, t[5] as f32, t[0] as f32, 2.0]);
            let whole = record(&gfx, &ops, 0, &whole_args, &images, &mut text).unwrap();
            let (a, b) = (pixels(&gfx, &[&tile]), pixels(&gfx, &[&whole]));
            assert!(a.iter().any(|&p| p != 0), "{key:?}: the tile shows nothing");
            let worst = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
            assert!(worst <= 1, "{key:?} at {ratio}: differs by {worst}");
            assert!(
                wanted.len() < 600 * 3,
                "{key:?}: the tile replays only the paints near it ({})",
                wanted.len()
            );
        }
    }

    /// A long panned drawing is tiled; a pan or zoom only moves the tiles,
    /// another slot waits to be shown until it rests.
    #[test]
    fn a_pan_moves_the_tiles() {
        let ops = dots(600);
        let drawing = Arc::new(Drawing {
            ops,
            ..Drawing::default()
        });
        let mut canvas = CanvasState {
            args: args(&[0.0, 0.0, 1.0, 2.0]),
            ..CanvasState::default()
        };
        set(&mut canvas, &drawing, Weak::new(), 2);
        canvas.drawing = Some(drawing.clone());
        assert!(canvas.tiled.get_mut().is_some());
        let n = |v: f32| AnimationValue::Number(v);
        assert_eq!(
            set_args(&mut canvas, &[(0, n(10.0)), (1, n(-4.0))]),
            Some(true)
        );
        assert_eq!(
            set_args(&mut canvas, &[(0, n(10.0)), (1, n(-4.0))]),
            Some(false)
        );
        let t = canvas.tiled.get_mut().as_deref_mut().unwrap();
        assert!(!t.args_changed);
        assert_eq!(
            set_args(&mut canvas, &[(2, n(1.5)), (3, n(3.0))]),
            Some(true)
        );
        let t = canvas.tiled.get_mut().as_deref_mut().unwrap();
        assert!(t.args_changed, "the line width is shown once it rests");
        assert_eq!(t.shown_args[3], Some(n(2.0)));

        // A short drawing is replayed as before.
        let short = Drawing {
            ops: dots(20),
            ..Drawing::default()
        };
        set(&mut canvas, &short, Weak::new(), 2);
        assert!(canvas.tiled.get_mut().is_none());
    }

    /// An overview still being made when the device is lost, or the pixel
    /// ratio changes, is started over: its tiles so far are of the old one.
    #[test]
    fn an_unfinished_overview_does_not_outlive_its_device() {
        let ops = dots(600);
        let pz = pan_zoom(&ops, 1).expect("panned and zoomed");
        let mut t = Tiled::new(pz, Weak::new(), 2);
        t.invalidate(&ops, &args(&[0.0, 0.0, 1.0, 2.0]));
        let unfinished = |t: &mut Tiled, pixel_ratio: f32, device: u64| {
            t.show_on(pixel_ratio, device);
            let mut o = Overview::start(t.content, pixel_ratio, t.generation, device)
                .expect("a content with bounds");
            let key = o.todo.remove(0);
            let bitmap = TileBitmap {
                bitmap: None,
                device,
            };
            o.tiles.push((key, bitmap));
            t.building = Some(o);
        };
        unfinished(&mut t, 1.0, 1);
        t.show_on(1.0, 1);
        assert!(t.building.is_some(), "nothing changed: it goes on");
        t.show_on(1.0, 2);
        assert!(t.building.is_none(), "another device");
        unfinished(&mut t, 1.0, 2);
        t.show_on(2.0, 2);
        assert!(t.building.is_none(), "another pixel ratio");
    }

    /// The spare tile bitmaps go with the device, and when the windows are
    /// hidden: they are textures of it.
    #[test]
    fn spare_tiles_go_with_the_device() {
        if gfx::get().is_err() {
            // No Direct3D device, not even WARP.
            return;
        }
        let spares = || SPARES.with(|s| s.borrow().1.len());
        for (what, release) in [
            ("a trim", gfx::trim as fn()),
            ("a lost device", gfx::lost),
            ("the last surface", gfx::release_thread_resources),
        ] {
            let gfx = gfx::get().expect("the devices, made again");
            drop(TileBitmap::take(&gfx).expect("a tile's bitmap"));
            assert_eq!(spares(), 1, "a dropped tile is kept ({what})");
            release();
            assert_eq!(spares(), 0, "{what} keeps no tile");
        }
        // Two canvases: one draws on the new device before the other lets
        // its tiles of the lost one go.
        let gfx = gfx::get().expect("the devices, made again");
        let old = TileBitmap::take(&gfx).expect("a tile's bitmap");
        gfx::lost();
        let gfx = gfx::get().expect("the devices, made again");
        let new = TileBitmap::take(&gfx).expect("a tile's bitmap");
        drop(old);
        assert_eq!(spares(), 0, "a lost device's tile is no spare of the next");
        drop(new);
        assert_eq!(spares(), 1);
    }
}

#[cfg(test)]
mod bench {
    use std::sync::Arc;

    use nsh_core::{
        Color,
        canvas::{FillRule, Paint, PathOp},
    };

    use super::*;

    /// A drawing shaped as the passive tree's: groups of state changes
    /// (alpha, saves, small translates) around a paint each, 20k operations,
    /// spread over a large content.
    fn tree_like() -> Vec<CanvasOp> {
        let c = Num::Const;
        let mut ops = vec![
            CanvasOp::Save,
            CanvasOp::Translate(Num::Slot(0), Num::Slot(1)),
            CanvasOp::Scale(Num::Slot(2), Num::Slot(2)),
        ];
        for i in 0..2500 {
            let x = (i * 397 % 20000) as f32;
            let y = (i * 911 % 20000) as f32;
            ops.push(CanvasOp::GlobalAlpha(c(if i % 3 == 0 { 0.5 } else { 1.0 })));
            ops.push(CanvasOp::Save);
            ops.push(CanvasOp::Translate(c(x), c(y)));
            ops.push(CanvasOp::FillStyle(Paint::Color(Color(0x80c0ffff))));
            ops.push(CanvasOp::FillRect([c(-20.0), c(-20.0), c(40.0), c(40.0)]));
            ops.push(CanvasOp::Restore);
            ops.push(CanvasOp::BeginPath);
            ops.push(CanvasOp::Path(PathOp::Arc {
                x: c(x),
                y: c(y),
                radius: c(30.0),
                start: c(0.0),
                end: c(std::f32::consts::TAU),
                ccw: false,
            }));
            ops.push(CanvasOp::Fill(None, FillRule::NonZero));
        }
        ops.push(CanvasOp::Restore);
        ops
    }

    /// Times tiles of a tree-like drawing: `cargo test -p nsh-platform-windows
    /// --release --lib canvas::tiles::bench -- --ignored --nocapture`.
    #[test]
    #[ignore = "a benchmark"]
    fn tile_costs() {
        let Ok(gfx) = gfx::get() else {
            return;
        };
        let ops = tree_like();
        let drawing = Arc::new(Drawing {
            ops,
            ..Drawing::default()
        });
        let mut canvas = CanvasState {
            args: [0.0, 0.0, 0.05]
                .iter()
                .map(|&v| Some(AnimationValue::Number(v)))
                .collect(),
            ..CanvasState::default()
        };
        set(&mut canvas, &drawing, Weak::new(), 2);
        canvas.drawing = Some(drawing.clone());
        let mut tiled = canvas.tiled.borrow_mut();
        let t = tiled.as_deref_mut().unwrap();
        t.pixel_ratio = 1.0;
        let level = level_for(0.05);
        for round in 0..3 {
            let started = Instant::now();
            let mut n = 0;
            for row in 0..4 {
                for col in 0..4 {
                    let key = TileKey { level, col, row };
                    let bitmap = rasterize_with(&gfx, t, &drawing, &canvas.images, key, None);
                    assert!(bitmap.is_some());
                    n += 1;
                }
            }
            let [record, make, draw] = take_profile();
            eprintln!(
                "round {round}: {n} tiles in {:.2} ms ({:.2} ms a tile): recorded {record:.2}, bitmaps {make:.2}, drawn {draw:.2}",
                started.elapsed().as_secs_f64() * 1e3,
                started.elapsed().as_secs_f64() * 1e3 / n as f64
            );
        }
    }
}
