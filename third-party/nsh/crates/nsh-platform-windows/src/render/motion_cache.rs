//! Motion-scoped Direct2D subtree raster cache.
//!
//! While a qualifying view subtree undergoes pure 2D translation (via a style
//! `transform` transition, a same-size layout frame transition, a vertical-shift
//! keyframe, or an imperative `Animator` pure-2D translation), its interior is
//! rasterized once into a transient `ID2D1Bitmap1` and blitted with a single
//! pixel-snapped `DrawBitmap` call on subsequent frames of that motion.
//!
//! Invariants:
//! - **Zero stale frames:** validated in O(1) against `view.content_changes()`,
//!   `cx.whole_change`, scale, theme, device generation, and any Tier-3 ancestor
//!   ground color. Descendants that mutate or unparent mid-slide inherit the
//!   parent's `cached_painted` bounds for damage. A 2-miss thrash guard drops
//!   the bitmap and bypasses caching for subtrees with continuously animating
//!   children.
//! - **Exact ClearType & HiDPI parity:** uses `D2D1_ALPHA_MODE_IGNORE` whenever
//!   an opaque ground is resolved (Tier 1 self background, Tier 2 full-bleed
//!   opaque child, or Tier 3 uniform opaque ancestor/window background with no
//!   overlapping earlier siblings). Never degrades ClearType text to grayscale
//!   in a premultiplied bitmap. Phase-locks capture coordinates to the resting
//!   device-pixel grid and blits at whole device pixels via `DrawBitmap`
//!   (`NEAREST_NEIGHBOR`, never `DrawImage`).
//! - **Zero idle VRAM:** released immediately when motion settles, when a view
//!   detaches or goes out of sight, when any window hides or minimizes, on
//!   `gfx::trim()`, and on device loss, with a 64 MiB thread-local cap.

use std::{cell::RefCell, rc::Rc};

use nsh_core::{BlendMode, Color, NodeId, ViewKind};
use rustc_hash::FxHashMap;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::Direct2D::{
            Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE},
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, ID2D1Bitmap1, ID2D1Image,
        },
    },
    core::Interface,
};
use windows_numerics::Matrix3x2;

use crate::{
    geom::{Mat4, rect},
    gfx,
    render::{DrawCx, color_f, intersection, intersects, rect_f},
    surface::Surface,
    view::{Hosted, NshView, ViewState, WeakView},
};

/// Minimum visible descendants required for a subtree to enter the motion cache
/// (unless it contains a canvas with at least [`MIN_CANVAS_DESCENDANTS`]).
const MIN_DESCENDANTS: usize = 16;

/// Minimum visible descendants required when the subtree contains a `<Canvas>`.
const MIN_CANVAS_DESCENDANTS: usize = 4;

/// Minimum physical pixel extent along either axis.
const MIN_SIDE_PX: u32 = 64;

/// Maximum physical pixel extent along either axis.
const MAX_SIDE_PX: u32 = 8192;

/// Maximum VRAM for a single motion-cached layer (48 MiB).
const MAX_SINGLE_LAYER_BYTES: usize = 48 * 1024 * 1024;

/// Hard thread-local VRAM budget across all active motion-cached layers (64 MiB).
const MAX_MOTION_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Number of mid-motion content invalidations that trip the thrash guard.
const THRASH_LIMIT: u8 = 2;

/// Maximum ancestor-sibling subtree nodes inspected while checking Tier-3
/// overlap before bailing out conservatively.
const MAX_SIBLING_SCAN_NODES: usize = 64;

/// Where an opaque ground color behind a cached subtree came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroundSource {
    /// The translating view's own solid opaque `background_color`.
    SelfView,
    /// A full-bleed solid opaque direct child covering `(0, 0, w, h)`.
    Child(NodeId),
    /// A uniform solid opaque ancestor covering the swept motion bounds.
    Ancestor(NodeId),
    /// The opaque window clear color at the root.
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpaqueGround {
    source: GroundSource,
    color: Color,
}

struct MotionCacheEntry {
    view: WeakView,
    view_ptr: usize,
    bitmap: Option<ID2D1Bitmap1>,
    bytes: usize,
    size_px: (u32, u32),
    scale_bits: u32,
    gfx_gen: u64,
    content_stamp: u64,
    whole_stamp: u64,
    dark: bool,
    opaque: bool,
    external_frame: bool,
    ground: Option<OpaqueGround>,
    anchor_tx: f32,
    anchor_ty: f32,
    origin_win_px: (f32, f32),
    /// Cached `drawn_area(view)` in view-local DIPs while `content_stamp` holds.
    drawn_area: D2D_RECT_F,
    /// View-local interior bounds and overflow flag used to re-validate Tier-3
    /// and window ground on cache hits.
    interior: D2D_RECT_F,
    overflows_box: bool,
    /// Hosted items drawn during capture with their bitmap-local pixel rects.
    hosted: Vec<(Rc<dyn Hosted>, RECT)>,
    invalidations: u8,
    bypass: bool,
    last_used_tick: u64,
}

#[derive(Default)]
struct MotionCacheTable {
    entries: FxHashMap<(u64, NodeId), MotionCacheEntry>,
    total_bytes: usize,
    tick: u64,
}

impl MotionCacheTable {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn detach_entry(&mut self, entry: MotionCacheEntry) {
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        if let Some(view) = entry.view.upgrade() {
            view.set_has_motion_cache(false);
            view.set_cached_painted(None);
        }
    }

    fn remove_key(&mut self, key: &(u64, NodeId)) {
        if let Some(entry) = self.entries.remove(key) {
            self.detach_entry(entry);
        }
    }

    fn clear_all(&mut self) {
        let entries = std::mem::take(&mut self.entries);
        self.total_bytes = 0;
        for (_, entry) in entries {
            if let Some(view) = entry.view.upgrade() {
                view.set_has_motion_cache(false);
                view.set_cached_painted(None);
            }
        }
    }

    fn clear_surface(&mut self, surface_key: u64) {
        let keys: Vec<(u64, NodeId)> = self
            .entries
            .keys()
            .copied()
            .filter(|(sk, _)| *sk == surface_key)
            .collect();
        for key in keys {
            self.remove_key(&key);
        }
    }

    fn clear_subtree(&mut self, root: &NshView) {
        if self.entries.is_empty() {
            return;
        }
        let keys: Vec<(u64, NodeId)> = self
            .entries
            .iter()
            .filter_map(|(&key, entry)| match entry.view.upgrade() {
                Some(view) if crate::input::holds(root, &view) => Some(key),
                None => Some(key),
                Some(_) => None,
            })
            .collect();
        for key in keys {
            self.remove_key(&key);
        }
    }

    fn remove_view(&mut self, view: &NshView) {
        let ptr = view.ptr_id();
        let id = view.id();
        let keys: Vec<(u64, NodeId)> = self
            .entries
            .iter()
            .filter_map(|(&key, entry)| (key.1 == id && entry.view_ptr == ptr).then_some(key))
            .collect();
        for key in keys {
            self.remove_key(&key);
        }
        view.set_has_motion_cache(false);
        view.set_cached_painted(None);
    }

    fn remove_surface_view(&mut self, surface_key: u64, view: &NshView) {
        let key = (surface_key, view.id());
        if self
            .entries
            .get(&key)
            .is_some_and(|e| e.view_ptr == view.ptr_id())
        {
            self.remove_key(&key);
        } else {
            self.remove_view(view);
        }
    }

    fn drop_anim_caches(&mut self, surface_key: u64) {
        let keys: Vec<(u64, NodeId)> = self
            .entries
            .iter()
            .filter_map(|(&key, entry)| {
                if key.0 != surface_key {
                    return None;
                }
                let Some(view) = entry.view.upgrade() else {
                    return Some(key);
                };
                view.set_anim_translating(0);
                let live_pure = view
                    .try_state()
                    .and_then(|s| s.live.as_ref().and_then(|l| l.pure_translation(&s.style)))
                    .is_some();
                (!live_pure).then_some(key)
            })
            .collect();
        for key in keys {
            self.remove_key(&key);
        }
    }

    /// Evicts least-recently-used cached bitmaps (excluding `keep`) until
    /// `total_bytes - old_bytes + new_bytes <= MAX_MOTION_CACHE_BYTES`.
    fn make_room(&mut self, keep: (u64, NodeId), old_bytes: usize, new_bytes: usize) -> bool {
        if new_bytes > MAX_SINGLE_LAYER_BYTES || new_bytes > MAX_MOTION_CACHE_BYTES {
            return false;
        }
        while self
            .total_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes)
            > MAX_MOTION_CACHE_BYTES
        {
            let victim = self
                .entries
                .iter()
                .filter(|(k, e)| **k != keep && e.bitmap.is_some())
                .min_by_key(|(_, e)| e.last_used_tick)
                .map(|(k, _)| *k);
            let Some(victim) = victim else {
                return false;
            };
            self.remove_key(&victim);
        }
        true
    }
}

thread_local! {
    static MOTION_CACHES: RefCell<MotionCacheTable> = RefCell::new(MotionCacheTable::default());
}

/// Drops a specific view's motion cache on `surface_key`.
pub(crate) fn drop_motion_cache(surface_key: u64, view: &NshView) {
    let _ = MOTION_CACHES.try_with(|t| t.borrow_mut().remove_surface_view(surface_key, view));
}

/// Drops any motion cache owned by `view` (regardless of surface key).
pub(crate) fn drop_view_motion_cache(view: &NshView) {
    let _ = MOTION_CACHES.try_with(|t| t.borrow_mut().remove_view(view));
}

/// Drops all motion caches belonging to `surface_key`.
pub(crate) fn clear_surface_motion_caches(surface_key: u64) {
    let _ = MOTION_CACHES.try_with(|t| t.borrow_mut().clear_surface(surface_key));
}

/// Drops all motion caches for views inside `root`'s subtree (for app windows).
pub(crate) fn clear_subtree_motion_caches(root: &NshView) {
    let _ = MOTION_CACHES.try_with(|t| t.borrow_mut().clear_subtree(root));
}

/// Drops all motion caches on the current UI thread (`gfx::trim` / `gfx::lost`).
pub(crate) fn clear_motion_caches() {
    let _ = MOTION_CACHES.try_with(|t| t.borrow_mut().clear_all());
}

/// Clears `anim_translating` and drops animator-driven motion caches for
/// `surface_key` once its `Animator` finishes.
pub(crate) fn drop_anim_motion_caches(surface_key: u64) {
    let _ = MOTION_CACHES.try_with(|t| t.borrow_mut().drop_anim_caches(surface_key));
}

/// Returns `view`'s cached `drawn_area` in O(1) while its motion cache is live
/// and its `content_changes` stamp still matches.
pub(crate) fn cached_drawn_area(view: &NshView) -> Option<D2D_RECT_F> {
    if !view.has_motion_cache() {
        return None;
    }
    let ptr = view.ptr_id();
    let id = view.id();
    let stamp = view.content_changes();
    MOTION_CACHES
        .try_with(|t| {
            let t = t.borrow();
            t.entries
                .iter()
                .find(|(_, e)| {
                    e.view_ptr == ptr
                        && e.bitmap.is_some()
                        && !e.bypass
                        && e.content_stamp == stamp
                        && e.view.upgrade().is_some_and(|v| v.id() == id)
                })
                .map(|(_, e)| e.drawn_area)
        })
        .ok()
        .flatten()
}

/// Returns active pure-2D translation target delta `(dx, dy)` in view-local
/// DIPs if `view` is currently translating purely in 2D.
fn active_translation_delta(view: &NshView, state: &ViewState) -> Option<(f32, f32)> {
    if let Some(live) = state.live.as_deref() {
        let (dx, dy) = live.pure_translation(&state.style)?;
        let (mut dx, mut dy) = (dx.0, dy.0);
        if let Some(target_frame) = live.frame_target() {
            dx += target_frame.origin.x.0 - state.frame.origin.x.0;
            dy += target_frame.origin.y.0 - state.frame.origin.y.0;
        }
        return Some((dx, dy));
    }
    if view.anim_translating() > 0 && state.transform().is_none_or(|m| m.is_pure_translation()) {
        return Some((0.0, 0.0));
    }
    None
}

struct SubtreeScan {
    descendants: usize,
    has_canvas: bool,
    has_text_or_input: bool,
    uncacheable: bool,
}

/// Inspects `view`'s visible subtree for complexity, text/input presence, and
/// uncacheable features (child HWNDs, composed visuals, backdrop filters,
/// Windows backdrops, non-Normal blend modes, or backdrop-reading shaders).
fn scan_subtree(view: &NshView, backdrop_readers: &[WeakView]) -> SubtreeScan {
    let mut scan = SubtreeScan {
        descendants: 0,
        has_canvas: false,
        has_text_or_input: false,
        uncacheable: false,
    };
    scan_node(view, true, backdrop_readers, &mut scan);
    scan
}

fn has_backdrop_filter(state: &ViewState) -> bool {
    state
        .style
        .effects
        .as_deref()
        .is_some_and(|e| crate::decor::layer::filters_visible(&e.backdrop_filters))
}

fn scan_node(node: &NshView, is_root: bool, backdrop_readers: &[WeakView], out: &mut SubtreeScan) {
    if out.uncacheable {
        return;
    }
    let state = node.state();
    if !is_root
        && (state.style.hidden
            || state.concealed
            || state.opacity() <= 0.0
            || crate::render::draws_nothing(node, &state))
    {
        return;
    }
    if !is_root {
        out.descendants += 1;
    }
    if state.has_unclipped_natives()
        || state.natives.iter().any(|n| n.item.composed())
        || (state.input.is_some() && crate::text_input::is_composing(node))
        || state.style.windows_backdrop.is_some()
        || state.style.blend_mode != BlendMode::Normal
        || has_backdrop_filter(&state)
        || (!backdrop_readers.is_empty() && backdrop_readers.iter().any(|r| r.ptr_eq(node)))
    {
        out.uncacheable = true;
        return;
    }
    if matches!(state.kind, ViewKind::Canvas) || state.canvas.is_some() {
        out.has_canvas = true;
    }
    if matches!(state.kind, ViewKind::Text | ViewKind::Input)
        || state.text.is_some()
        || state.input.is_some()
    {
        out.has_text_or_input = true;
    }
    if !is_root && state.transform().is_some_and(|t| !t.is_affine()) {
        out.uncacheable = true;
        return;
    }
    drop(state);
    node.with_children(|children| {
        for child in children {
            scan_node(child, false, backdrop_readers, out);
            if out.uncacheable {
                return;
            }
        }
    });
}

/// Computes local DIP bounds of `view` and its visible descendants. When
/// `include_own_outset` is true, includes `view`'s own shadow/outline/shader
/// outset; when `budget` is `Some`, bounds total visited nodes for cheap
/// Tier-3 sibling overlap checks, otherwise delegates to [`crate::render::drawn_area`].
fn subtree_bounds(
    view: &NshView,
    state: &ViewState,
    include_own_outset: bool,
    mut budget: Option<&mut usize>,
) -> Option<D2D_RECT_F> {
    if let Some(ref mut rem) = budget {
        if **rem == 0 {
            return None;
        }
        **rem -= 1;
    }
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    let mut area = if include_own_outset {
        crate::render::own_box(state)
    } else {
        let text = if state.clips() || crate::decor::masked(state) {
            crate::text::TextOverflow::default()
        } else {
            crate::text::paint_overflow(state)
        };
        D2D_RECT_F {
            left: -text.left,
            top: -text.top,
            right: w + text.right,
            bottom: h + text.bottom,
        }
    };
    if state.clips() || crate::decor::masked(state) {
        return Some(area);
    }
    if state.has_unclipped_natives() {
        return None;
    }
    for native in &state.natives {
        let r = native.rect;
        area = crate::view::union(
            &area,
            &rect_f(r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
        );
    }
    view.with_children(|children| {
        for child in children {
            let local = {
                let s = child.state();
                if s.style.hidden
                    || s.concealed
                    || s.opacity() <= 0.0
                    || crate::render::draws_nothing(child, &s)
                {
                    continue;
                }
                state.child_matrix(&s)
            };
            if !local.is_affine() {
                return None;
            }
            let a = match budget.as_deref_mut() {
                Some(rem) => {
                    let cs = child.state();
                    subtree_bounds(child, &cs, true, Some(rem))?
                }
                None => crate::render::drawn_area(child)?,
            };
            let b = crate::compose::map_bounds(&local.to_3x2(), &a);
            area = crate::view::union(&area, &b);
        }
        Some(area)
    })
}

fn has_solid_opaque_bg(state: &ViewState) -> Option<Color> {
    let bg = state.background();
    // `backgroundClip: "text"` paints the background only in the glyphs.
    let has_gradients = state
        .style
        .effects
        .as_deref()
        .is_some_and(|e| !e.background_images.is_empty() || e.background_clip_text);
    ((bg.0 & 0xff) == 0xff && !has_gradients).then_some(bg)
}

/// Resolves a uniform opaque ground color behind `view` for ClearType-preserving
/// `D2D1_ALPHA_MODE_IGNORE` rasterization via three fast tiers:
/// - Tier 1: `view`'s own solid opaque `background_color`
/// - Tier 2: a visible full-bleed solid opaque direct child covering `(0, 0, w, h)`
/// - Tier 3: nearest solid opaque ancestor (or window root background) with no
///   overlapping earlier siblings along the swept motion bounds.
fn resolve_opaque_ground(
    cx: &DrawCx<'_>,
    view: &NshView,
    state: &ViewState,
    interior: D2D_RECT_F,
    overflows_box: bool,
    target_delta: (f32, f32),
) -> Option<OpaqueGround> {
    if !cx.opaque_target || cx.translucent_layers > 0 || cx.alpha < 1.0 {
        return None;
    }
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);

    // Tier 1: self opaque fill (valid whenever all captured interior stays inside 0..w x 0..h).
    if !overflows_box && let Some(bg) = has_solid_opaque_bg(state) {
        return Some(OpaqueGround {
            source: GroundSource::SelfView,
            color: bg,
        });
    }

    // Tier 2: single visible full-bleed solid opaque direct child.
    if !overflows_box {
        let mut child_ground = None;
        view.with_children(|children| {
            for child in children {
                let cs = child.state();
                if cs.style.hidden || cs.concealed || cs.opacity() < 1.0 {
                    continue;
                }
                if cs.transform().is_some()
                    || cs.shift != (0.0, 0.0)
                    || !cs.radii().is_zero()
                    || state.child_scale() != 1.0
                {
                    continue;
                }
                let (cx0, cy0) = state.child_origin(cs.frame, cs.shift);
                let cx1 = cx0 + cs.frame.size.width.0;
                let cy1 = cy0 + cs.frame.size.height.0;
                if cx0 <= 0.0
                    && cy0 <= 0.0
                    && cx1 >= w
                    && cy1 >= h
                    && let Some(bg) = has_solid_opaque_bg(&cs)
                {
                    child_ground = Some(OpaqueGround {
                        source: GroundSource::Child(cs.id),
                        color: bg,
                    });
                    break;
                }
            }
        });
        if child_ground.is_some() {
            return child_ground;
        }
    }

    // Tier 3: walk ancestors up to the window root, verifying no earlier
    // visible sibling overlaps `view`'s swept motion bounds.
    let swept = D2D_RECT_F {
        left: interior.left.min(interior.left + target_delta.0),
        top: interior.top.min(interior.top + target_delta.1),
        right: interior.right.max(interior.right + target_delta.0),
        bottom: interior.bottom.max(interior.bottom + target_delta.1),
    };
    let mut curr = view.clone();
    let mut bounds_in_curr = swept;
    let mut sibling_budget = MAX_SIBLING_SCAN_NODES;

    while let Some(parent) = curr.parent_view() {
        let p_state = parent.state();
        let curr_mat = {
            let c_state = curr.state();
            p_state.child_matrix(&c_state)
        };
        if !curr_mat.is_affine() {
            return None;
        }
        let bounds_in_parent = crate::compose::map_bounds(&curr_mat.to_3x2(), &bounds_in_curr);

        // Verify no earlier visible sibling of `curr` overlaps `bounds_in_parent`.
        let mut overlapped = false;
        parent.with_children(|children| {
            for sib in children {
                if sib == &curr {
                    break;
                }
                let sib_mat = {
                    let ss = sib.state();
                    if ss.style.hidden
                        || ss.concealed
                        || ss.opacity() <= 0.0
                        || crate::render::draws_nothing(sib, &ss)
                    {
                        continue;
                    }
                    p_state.child_matrix(&ss)
                };
                if !sib_mat.is_affine() {
                    overlapped = true;
                    return;
                }
                let sib_area = {
                    let ss = sib.state();
                    subtree_bounds(sib, &ss, true, Some(&mut sibling_budget))
                };
                let Some(sib_area) = sib_area else {
                    overlapped = true;
                    return;
                };
                let sib_bounds = crate::compose::map_bounds(&sib_mat.to_3x2(), &sib_area);
                if intersects(&sib_bounds, &bounds_in_parent) {
                    overlapped = true;
                    return;
                }
            }
        });
        if overlapped {
            return None;
        }

        // If `parent` draws its own non-background content or complex effects,
        // the ground behind `curr` is not a uniform solid color.
        let p_complex = p_state.text.is_some()
            || p_state.image.is_some()
            || p_state.canvas.is_some()
            || p_state.shader.is_some()
            || !p_state.natives.is_empty()
            || p_state.style.effects.as_deref().is_some_and(|e| {
                !e.background_images.is_empty()
                    || e.box_shadows.iter().any(|b| b.inset && b.is_visible())
                    || crate::decor::layer::filters_visible(&e.backdrop_filters)
            });
        if p_complex {
            return None;
        }

        let p_bg = p_state.background();
        let p_alpha = p_bg.0 & 0xff;
        if p_alpha == 0xff {
            let (pw, ph) = (p_state.frame.size.width.0, p_state.frame.size.height.0);
            let covers = bounds_in_parent.left >= 0.0
                && bounds_in_parent.top >= 0.0
                && bounds_in_parent.right <= pw
                && bounds_in_parent.bottom <= ph;
            if covers && p_state.radii().is_zero() {
                return Some(OpaqueGround {
                    source: GroundSource::Ancestor(p_state.id),
                    color: p_bg,
                });
            }
            return None;
        } else if p_alpha > 0 {
            // Semi-transparent ancestor background blends with whatever lies behind it.
            return None;
        }

        drop(p_state);
        bounds_in_curr = bounds_in_parent;
        curr = parent;
    }

    // Reached the window root with transparent ancestors and no overlapping siblings.
    cx.window_background.map(|color| OpaqueGround {
        source: GroundSource::Window,
        color,
    })
}

/// Computes the exact phase-locked physical bitmap geometry for `capture_rect`
/// anchored at `(anchor_tx, anchor_ty)` at `scale`.
fn phase_locked_geometry(
    capture_rect: D2D_RECT_F,
    anchor_tx: f32,
    anchor_ty: f32,
    scale: f32,
) -> (u32, u32, (f32, f32), (f32, f32)) {
    let origin_win_px_x = ((anchor_tx + capture_rect.left) * scale).floor();
    let origin_win_px_y = ((anchor_ty + capture_rect.top) * scale).floor();
    let end_win_px_x = ((anchor_tx + capture_rect.right) * scale).ceil();
    let end_win_px_y = ((anchor_ty + capture_rect.bottom) * scale).ceil();

    let width_px = (end_win_px_x - origin_win_px_x).max(1.0) as u32;
    let height_px = (end_win_px_y - origin_win_px_y).max(1.0) as u32;

    // Local DIP coordinate in `view` mapping to `(0, 0)` of the offscreen bitmap.
    let sub_origin_x = origin_win_px_x / scale - anchor_tx;
    let sub_origin_y = origin_win_px_y / scale - anchor_ty;

    (
        width_px,
        height_px,
        (origin_win_px_x, origin_win_px_y),
        (sub_origin_x, sub_origin_y),
    )
}

fn create_cache_bitmap(
    cx: &DrawCx<'_>,
    size_px: (u32, u32),
    scale: f32,
    opaque: bool,
) -> Option<ID2D1Bitmap1> {
    let props = gfx::target_properties(scale, !opaque);
    let props = D2D1_BITMAP_PROPERTIES1 {
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..props
    };
    // SAFETY: COM call on the live context with valid dimensions and properties.
    unsafe {
        cx.dc.CreateBitmap(
            D2D_SIZE_U {
                width: size_px.0,
                height: size_px.1,
            },
            None,
            0,
            &props,
        )
    }
    .ok()
}

/// Captures `view` into `bitmap` (already sized to `size_px` at `scale`),
/// returning the captured bitmap-local hosted-item rects on success.
#[allow(clippy::too_many_arguments)]
fn capture_into_bitmap(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    bitmap: &ID2D1Bitmap1,
    size_px: (u32, u32),
    sub_origin_dip: (f32, f32),
    clear_color: Color,
    opaque: bool,
    external_frame: bool,
) -> Option<Vec<(Rc<dyn Hosted>, RECT)>> {
    let target: ID2D1Image = bitmap.cast().ok()?;
    let scale = cx.scale;
    let gfx = cx.gfx;
    let mut hosted = Vec::new();
    let ok = crate::decor::layer::with_context(gfx, |dc| {
        // SAFETY: COM calls on a dedicated offscreen context; `EndDraw` always
        // follows `BeginDraw`.
        unsafe {
            dc.SetTarget(&target);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.SetTextAntialiasMode(cx.dc.GetTextAntialiasMode());
            dc.SetTextRenderingParams(cx.text_params.as_ref());
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2::identity());
            dc.Clear(Some(&color_f(clear_color)));
        }
        let started = match cx.nested(dc, scale) {
            Ok(mut inner) => {
                inner.opaque_target = opaque
                    && unsafe { bitmap.GetPixelFormat().alphaMode == D2D1_ALPHA_MODE_IGNORE };
                inner.translucent_layers = 0;
                inner.clip_base = None;
                inner.records = false;
                inner.damage = None;
                inner.capturing_motion_cache = true;
                inner.window = Some(rect_f(
                    0.0,
                    0.0,
                    size_px.0 as f32 / scale,
                    size_px.1 as f32 / scale,
                ));
                let base = Mat4::new().translate(-sub_origin_dip.0, -sub_origin_dip.1);
                inner.set_transform(base);
                crate::render::draw_content_inner(&mut inner, view, base, true, external_frame);
                hosted = std::mem::take(&mut inner.drawn);
                true
            }
            Err(err) => {
                log::debug!("motion_cache: offscreen pass not started: {err}");
                false
            }
        };
        // SAFETY: closes the `BeginDraw` above.
        match unsafe { dc.EndDraw(None, None) } {
            Ok(()) => started,
            Err(err) => {
                log::debug!("motion_cache: offscreen capture failed: {err}");
                false
            }
        }
    })
    .unwrap_or(false);
    ok.then_some(hosted)
}

/// Blits a cached bitmap onto `cx.dc` at the whole-pixel-snapped window offset,
/// preserving outer shadows/rounded clips/borders, replaying hosted rects,
/// tracking focused RichEdit IME coordinates, and updating `painted` records.
#[allow(clippy::too_many_arguments)]
fn blit_cached(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    bitmap: &ID2D1Bitmap1,
    size_px: (u32, u32),
    anchor_tx: f32,
    anchor_ty: f32,
    origin_win_px: (f32, f32),
    opaque: bool,
    external_frame: bool,
    ground: Option<OpaqueGround>,
    hosted: &[(Rc<dyn Hosted>, RECT)],
    world: Mat4,
    own: D2D_RECT_F,
) {
    let scale = cx.scale;
    let (world_tx, world_ty) = (world.m[3][0], world.m[3][1]);
    let dst_win_px_x = origin_win_px.0 + ((world_tx - anchor_tx) * scale).round();
    let dst_win_px_y = origin_win_px.1 + ((world_ty - anchor_ty) * scale).round();
    let dst_win_rect = rect_f(
        dst_win_px_x / scale,
        dst_win_px_y / scale,
        size_px.0 as f32 / scale,
        size_px.1 as f32 / scale,
    );
    let combined = crate::view::union(&own, &dst_win_rect);
    let needs_gpu_draw = cx
        .damage
        .as_ref()
        .is_none_or(|damage| damage.iter().any(|d| intersects(&combined, d)));

    if needs_gpu_draw {
        let (w, h, radii, clip_inset, draw_outer_shadows, draw_border) = {
            let state = view.state();
            let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
            let radii = state.radii();
            let clip_inset = if external_frame {
                crate::decor::under_border(&state, radii, scale)
            } else {
                0.0
            };
            let draw_outer_shadows = external_frame && crate::decor::has_outer_shadows(&state);
            let draw_border = external_frame
                && (state.borders().is_visible() || state.style.outline.is_visible());
            (w, h, radii, clip_inset, draw_outer_shadows, draw_border)
        };

        cx.set_transform(world);
        if draw_outer_shadows {
            let state = view.state();
            crate::decor::draw_outer_shadows(cx, &state);
        }

        let has_radii = !radii.is_zero();
        let needs_rounded_clip = opaque && has_radii;
        let is_self_or_child_ground = matches!(
            ground.map(|g| g.source),
            Some(GroundSource::SelfView | GroundSource::Child(_))
        );
        let exact_px = |v: f32| (v * scale - (v * scale).round()).abs() < 1e-4;
        let needs_edge_aa_clip = opaque
            && !needs_rounded_clip
            && is_self_or_child_ground
            && (!exact_px(world_tx)
                || !exact_px(world_ty)
                || !exact_px(world_tx + w)
                || !exact_px(world_ty + h));

        if needs_rounded_clip {
            let cw = (w - 2.0 * clip_inset).max(0.0);
            let ch = (h - 2.0 * clip_inset).max(0.0);
            let cr = radii.inset(nsh_core::Points(clip_inset));
            cx.push_clip_rounded(rect(clip_inset, clip_inset, cw, ch), cr);
        } else if needs_edge_aa_clip {
            let clip_rect = rect_f(0.0, 0.0, w, h);
            // SAFETY: matched by `PopAxisAlignedClip` below.
            unsafe {
                cx.dc
                    .PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        }

        // Blit in window DIPs with identity transform to avoid floating-point
        // cancellation error; always `DrawBitmap` (never `DrawImage`) to avoid
        // `CLSID_D2D1DpiCompensation` at fractional HiDPI scales.
        // SAFETY: COM calls on the live context and bitmap.
        unsafe {
            cx.dc.SetTransform(&Matrix3x2::identity());
            cx.dc.DrawBitmap(
                bitmap,
                Some(&dst_win_rect),
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
        }
        cx.set_transform(world);

        if needs_rounded_clip {
            cx.pop();
        } else if needs_edge_aa_clip {
            // SAFETY: matches `PushAxisAlignedClip` above.
            unsafe { cx.dc.PopAxisAlignedClip() };
        }

        if draw_border {
            let state = view.state();
            crate::decor::draw_border(cx, &state);
        }
    }

    // Replay hosted items with translated window pixel rects.
    let dx_px = dst_win_px_x as i32;
    let dy_px = dst_win_px_y as i32;
    for (item, r) in hosted {
        cx.drawn.push((
            item.clone(),
            RECT {
                left: r.left + dx_px,
                top: r.top + dy_px,
                right: r.right + dx_px,
                bottom: r.bottom + dy_px,
            },
        ));
    }

    // Keep focused windowless RichEdit client origin / IME candidate window in sync.
    if cx.surface_key != 0 {
        crate::text_input::follow_focused_in(cx.surface_key, view);
    }

    if cx.records {
        let full_painted = match cx.visible() {
            Some(visible) => intersection(&combined, &visible),
            None => cx.group_area,
        };
        view.set_painted(full_painted);
        view.set_cached_painted(full_painted);
    }
}

/// Attempts to draw `view` from (or capture into) the motion-scoped subtree
/// raster cache. Returns `true` if `view` was drawn (skipping `draw_content`),
/// or `false` to fall back to direct immediate-mode `draw_content`.
pub(crate) fn try_draw_cached(
    cx: &mut DrawCx<'_>,
    view: &NshView,
    world: Mat4,
    own: D2D_RECT_F,
    flatten_self: bool,
    layered: bool,
    has_clip_path: bool,
) -> bool {
    if cx.window.is_none() || cx.offscreen || cx.capturing_motion_cache {
        return false;
    }

    let state = view.state();
    let Some(target_delta) = active_translation_delta(view, &state) else {
        drop(state);
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    };

    if flatten_self || layered || has_clip_path || !world.is_pure_translation() {
        drop(state);
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    }

    let key = (cx.surface_key, state.id);
    let view_ptr = view.ptr_id();
    let scale = cx.scale;
    let scale_bits = scale.to_bits();
    let gfx_gen = gfx::generation();
    let content_stamp = view.content_changes();
    let whole_stamp = cx.whole_change;
    let dark = cx.dark;

    // Fast path: check existing entry for bypass or O(1) cache hit before
    // running any subtree scan.
    enum FastCheck {
        Bypass,
        Hit {
            bitmap: ID2D1Bitmap1,
            size_px: (u32, u32),
            anchor_tx: f32,
            anchor_ty: f32,
            origin_win_px: (f32, f32),
            opaque: bool,
            external_frame: bool,
            ground: Option<OpaqueGround>,
            interior: D2D_RECT_F,
            overflows_box: bool,
            hosted: Vec<(Rc<dyn Hosted>, RECT)>,
        },
        Miss,
    }

    let fast = if view.has_motion_cache() {
        MOTION_CACHES.with(|t| {
            let mut table = t.borrow_mut();
            let tick = table.next_tick();
            let Some(entry) = table.entries.get_mut(&key) else {
                return FastCheck::Miss;
            };
            if entry.view_ptr != view_ptr {
                return FastCheck::Miss;
            }
            if entry.bypass {
                return FastCheck::Bypass;
            }
            let same_env = entry.gfx_gen == gfx_gen
                && entry.content_stamp == content_stamp
                && entry.whole_stamp == whole_stamp
                && entry.scale_bits == scale_bits
                && entry.dark == dark;
            if !same_env {
                return FastCheck::Miss;
            }
            // Fast O(1) ground check; Tier-3 / Window ground is also re-checked
            // for earlier-sibling overlap outside the table borrow below.
            let ground_ok = match entry.ground {
                None => !cx.opaque_target || cx.translucent_layers > 0 || cx.alpha < 1.0,
                Some(OpaqueGround {
                    source: GroundSource::SelfView | GroundSource::Child(_),
                    ..
                }) => cx.opaque_target && cx.translucent_layers == 0 && cx.alpha >= 1.0,
                Some(OpaqueGround {
                    source: GroundSource::Window,
                    color,
                }) => {
                    cx.opaque_target
                        && cx.translucent_layers == 0
                        && cx.alpha >= 1.0
                        && cx.window_background == Some(color)
                }
                Some(OpaqueGround {
                    source: GroundSource::Ancestor(_),
                    ..
                }) => cx.opaque_target && cx.translucent_layers == 0 && cx.alpha >= 1.0,
            };
            if !ground_ok {
                return FastCheck::Miss;
            }
            if let Some(bitmap) = entry.bitmap.clone() {
                entry.last_used_tick = tick;
                FastCheck::Hit {
                    bitmap,
                    size_px: entry.size_px,
                    anchor_tx: entry.anchor_tx,
                    anchor_ty: entry.anchor_ty,
                    origin_win_px: entry.origin_win_px,
                    opaque: entry.opaque,
                    external_frame: entry.external_frame,
                    ground: entry.ground,
                    interior: entry.interior,
                    overflows_box: entry.overflows_box,
                    hosted: entry.hosted.clone(),
                }
            } else {
                FastCheck::Miss
            }
        })
    } else {
        FastCheck::Miss
    };

    match fast {
        FastCheck::Bypass => return false,
        FastCheck::Hit {
            bitmap,
            size_px,
            anchor_tx,
            anchor_ty,
            origin_win_px,
            opaque,
            external_frame,
            ground,
            interior,
            overflows_box,
            hosted,
        } => {
            // For Tier-3 ancestor or window ground, re-verify that no earlier
            // sibling became visible, moved, resized, or was inserted over the
            // swept motion bounds since capture (an earlier sibling mutates its
            // parent's `content_changes`, not `view.content_changes`).
            let backdrop_valid =
                !matches!(
                    ground.map(|g| g.source),
                    Some(GroundSource::Ancestor(_) | GroundSource::Window)
                ) || resolve_opaque_ground(cx, view, &state, interior, overflows_box, target_delta)
                    == ground;
            if backdrop_valid {
                drop(state);
                blit_cached(
                    cx,
                    view,
                    &bitmap,
                    size_px,
                    anchor_tx,
                    anchor_ty,
                    origin_win_px,
                    opaque,
                    external_frame,
                    ground,
                    &hosted,
                    world,
                    own,
                );
                return true;
            }
        }
        FastCheck::Miss => {}
    }

    // Check 2-miss thrash guard before doing capture work.
    if view.has_motion_cache() {
        let tripped = MOTION_CACHES.with(|t| {
            let mut table = t.borrow_mut();
            let Some(entry) = table.entries.get_mut(&key) else {
                return false;
            };
            if entry.view_ptr != view_ptr {
                return false;
            }
            if entry.content_stamp != content_stamp || entry.whole_stamp != whole_stamp {
                entry.invalidations = entry.invalidations.saturating_add(1);
                if entry.invalidations >= THRASH_LIMIT {
                    let old_bytes = entry.bytes;
                    entry.bitmap = None;
                    entry.bytes = 0;
                    entry.hosted.clear();
                    entry.bypass = true;
                    table.total_bytes = table.total_bytes.saturating_sub(old_bytes);
                    return true;
                }
            }
            false
        });
        if tripped {
            drop(state);
            view.set_cached_painted(None);
            return false;
        }
    }

    // Cache miss: verify geometry, complexity, safety, and opaque ground.
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        drop(state);
        return false;
    }
    let Some(interior) = subtree_bounds(view, &state, false, None) else {
        drop(state);
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    };
    let overflows_box =
        interior.left < 0.0 || interior.top < 0.0 || interior.right > w || interior.bottom > h;
    let radii = state.radii();
    let has_radii = !radii.is_zero();
    let has_outer_decor =
        crate::decor::has_outer_shadows(&state) || state.style.outline.is_visible();

    let ground = resolve_opaque_ground(cx, view, &state, interior, overflows_box, target_delta);
    // An unclipped view with rounded corners and overflowing children cannot
    // clip to rounded corners without clipping its overflowing children.
    let opaque = ground.is_some() && !(has_radii && overflows_box);
    let ground = opaque.then_some(ground).flatten();

    let drawn_local = match crate::render::drawn_area(view) {
        Some(a) => a,
        None => {
            drop(state);
            if view.has_motion_cache() {
                drop_motion_cache(cx.surface_key, view);
            }
            return false;
        }
    };

    let capture_rect = if opaque { interior } else { drawn_local };
    let external_frame = opaque && (has_radii || has_outer_decor);
    let (world_tx, world_ty) = (world.m[3][0], world.m[3][1]);
    let (anchor_tx, anchor_ty) = (world_tx + target_delta.0, world_ty + target_delta.1);
    let (width_px, height_px, origin_win_px, sub_origin_dip) =
        phase_locked_geometry(capture_rect, anchor_tx, anchor_ty, scale);

    if width_px < MIN_SIDE_PX
        || height_px < MIN_SIDE_PX
        || width_px > MAX_SIDE_PX
        || height_px > MAX_SIDE_PX
    {
        drop(state);
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    }
    let bytes = (width_px as usize)
        .saturating_mul(height_px as usize)
        .saturating_mul(4);
    if bytes > MAX_SINGLE_LAYER_BYTES {
        drop(state);
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    }

    drop(state);

    // Subtree complexity & safety scan (runs on capture miss only).
    let readers: Vec<WeakView> = Surface::by_key(cx.surface_key)
        .map(|s| s.backdrop_readers.borrow().clone())
        .unwrap_or_default();
    let scan = scan_subtree(view, &readers);
    let qualifies = scan.descendants >= MIN_DESCENDANTS
        || (scan.has_canvas && scan.descendants >= MIN_CANVAS_DESCENDANTS);
    if scan.uncacheable || !qualifies {
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    }

    // Never degrade ClearType to grayscale: if we are on an opaque target with
    // no translucent layer open and could not resolve a uniform opaque ground,
    // decline premultiplied caching whenever the subtree contains text/inputs.
    if !opaque
        && cx.opaque_target
        && cx.translucent_layers == 0
        && cx.alpha >= 1.0
        && scan.has_text_or_input
    {
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    }

    // Reuse existing ID2D1Bitmap1 if dimensions, scale, alpha mode, and device
    // generation match; otherwise reserve VRAM budget and allocate a new one.
    let reusable = MOTION_CACHES.with(|t| {
        let table = t.borrow();
        let entry = table.entries.get(&key)?;
        if entry.view_ptr == view_ptr
            && entry.size_px == (width_px, height_px)
            && entry.scale_bits == scale_bits
            && entry.opaque == opaque
            && entry.gfx_gen == gfx_gen
        {
            entry.bitmap.clone()
        } else {
            None
        }
    });

    let bitmap = match reusable {
        Some(b) => b,
        None => {
            let old_bytes = MOTION_CACHES.with(|t| {
                t.borrow()
                    .entries
                    .get(&key)
                    .filter(|e| e.view_ptr == view_ptr)
                    .map_or(0, |e| e.bytes)
            });
            let room = MOTION_CACHES.with(|t| t.borrow_mut().make_room(key, old_bytes, bytes));
            if !room {
                return false;
            }
            let Some(b) = create_cache_bitmap(cx, (width_px, height_px), scale, opaque) else {
                return false;
            };
            b
        }
    };

    let clear_color = ground.map_or(Color::TRANSPARENT, |g| g.color);
    let Some(hosted) = capture_into_bitmap(
        cx,
        view,
        &bitmap,
        (width_px, height_px),
        sub_origin_dip,
        clear_color,
        opaque,
        external_frame,
    ) else {
        if view.has_motion_cache() {
            drop_motion_cache(cx.surface_key, view);
        }
        return false;
    };

    // Store entry and clear descendant `painted` records once so subsequent
    // ticks do O(direct children) damage queries.
    MOTION_CACHES.with(|t| {
        let mut table = t.borrow_mut();
        let tick = table.next_tick();
        let prev_invalidations = if let Some(prev) = table.entries.remove(&key) {
            table.total_bytes = table.total_bytes.saturating_sub(prev.bytes);
            if prev.view_ptr == view_ptr {
                prev.invalidations
            } else {
                if let Some(old_v) = prev.view.upgrade() {
                    old_v.set_has_motion_cache(false);
                    old_v.set_cached_painted(None);
                }
                0
            }
        } else {
            0
        };
        table.total_bytes = table.total_bytes.saturating_add(bytes);
        table.entries.insert(
            key,
            MotionCacheEntry {
                view: view.downgrade(),
                view_ptr,
                bitmap: Some(bitmap.clone()),
                bytes,
                size_px: (width_px, height_px),
                scale_bits,
                gfx_gen,
                content_stamp,
                whole_stamp,
                dark,
                opaque,
                external_frame,
                ground,
                anchor_tx,
                anchor_ty,
                origin_win_px,
                drawn_area: drawn_local,
                interior,
                overflows_box,
                hosted: hosted.clone(),
                invalidations: prev_invalidations,
                bypass: false,
                last_used_tick: tick,
            },
        );
    });
    view.set_has_motion_cache(true);
    if cx.records {
        view.forget_children_painted();
    }

    blit_cached(
        cx,
        view,
        &bitmap,
        (width_px, height_px),
        anchor_tx,
        anchor_ty,
        origin_win_px,
        opaque,
        external_frame,
        ground,
        &hosted,
        world,
        own,
    );
    true
}

#[cfg(test)]
pub(crate) fn motion_cache_bytes_for_test() -> usize {
    MOTION_CACHES.with(|t| t.borrow().total_bytes)
}

#[cfg(test)]
pub(crate) fn motion_cache_bypassed_for_test(surface_key: u64, id: NodeId) -> bool {
    MOTION_CACHES.with(|t| {
        t.borrow()
            .entries
            .get(&(surface_key, id))
            .is_some_and(|e| e.bypass)
    })
}
