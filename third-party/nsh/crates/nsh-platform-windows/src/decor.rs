//! View decoration: shadows, backgrounds, gradients, borders, outlines,
//! filters, blend modes and backdrop filters, drawn with Direct2D.
//!
//! Order, bottom to top (CSS painting order): the backdrop filter, outer
//! shadows (`boxShadow` layers, last first), the background color, gradients (last first), inset shadows (inside the
//! padding box), the content and children ([`crate::render`]), the border
//! and the outline. The border is drawn over the children, as UIKit draws
//! layer borders: the core places content inside the border, so only
//! overflowing children reach under it.
//!
//! Blurred shadows are drawn once into bitmaps kept by what they look like
//! ([`cache`]): redrawing a view, or another view with the same shadow,
//! does not blur again. Filters and `mixBlendMode` draw the view's
//! subtree offscreen first and composite it through Direct2D effects
//! ([`layer`]). `mixBlendMode` and `backdropFilter` read
//! what the window drew behind the view ([`layer::backdrop`]); inside a view
//! drawn offscreen (filtered or 3D-transformed) the blend is normal and the
//! backdrop unfiltered.
//!
//! Continuous fills, clips, rings and shadow masks share the core's
//! outline. Circular corners keep Direct2D's native rectangles and arcs.

mod cache;
#[cfg(test)]
pub(crate) use cache::stats as cache_stats;
mod gradient;
pub(crate) mod layer;

/// Marks a drawing pass for the decoration cache: bitmaps it reads or
/// makes are not the first evicted when it overflows
/// ([`cache::FrameGuard`]).
pub(crate) fn begin_frame() -> cache::FrameGuard {
    cache::FrameGuard::begin()
}

/// Drops cached decoration bitmaps, gradient stops and pooled offscreen
/// device contexts.
pub(crate) fn clear_caches() {
    cache::clear();
    gradient::clear_thread_cache();
    layer::clear();
}

/// Drops every thread-local Direct2D resource cached by decoration drawing.
pub(crate) fn clear_thread_cache() {
    clear_caches();
    let _ = STROKES.try_with(|s| s.borrow_mut().take());
}

use std::{
    cell::{OnceCell, RefCell},
    hash::Hasher,
};

use nsh_core::{
    BorderStyle, Borders, Bounds, ClipPath, Color, CornerRadii, Outline, Point, Points, Size,
    canvas::FillRule,
    shape::{self, Segment},
};
use rustc_hash::FxHasher;
use windows::{
    Win32::Graphics::{
        Direct2D::{
            Common::{
                D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT,
                D2D1_COMPOSITE_MODE, D2D1_COMPOSITE_MODE_DESTINATION_IN,
                D2D1_COMPOSITE_MODE_DESTINATION_OUT, D2D1_COMPOSITE_MODE_SOURCE_OVER,
                D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FILL_MODE_ALTERNATE,
                D2D1_FILL_MODE_WINDING, D2D1_PIXEL_FORMAT,
            },
            D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_OPTIONS_TARGET,
            D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND,
            D2D1_DASH_STYLE_CUSTOM, D2D1_EXTEND_MODE_CLAMP, D2D1_IMAGE_BRUSH_PROPERTIES,
            D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINE_JOIN_MITER, D2D1_LINE_JOIN_ROUND,
            D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
            ID2D1Brush, ID2D1CommandList, ID2D1DeviceContext, ID2D1Factory, ID2D1Geometry,
            ID2D1GeometrySink, ID2D1Image, ID2D1StrokeStyle,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
    core::Interface,
};
use windows_numerics::{Matrix3x2, Vector2};

use self::{cache::Baked, gradient::Paint};
use crate::{
    geom::{Mat4, rect},
    gfx::Gfx,
    render::{DrawCx, GeometryKind, cached_geometry, color_f, rect_f},
    view::{NshView, ViewState},
};

/// True if `backfaceVisibility: "hidden"` hides the view: with `world`
/// (its full transform to the window) its front faces away from the
/// viewer.
pub(crate) fn backface_away(state: &ViewState, world: &Mat4) -> bool {
    state.style.backface_hidden && faces_away(world)
}

/// True if the plane z = 0 seen through `m` shows its back: CSS's test, the
/// z-z entry of the inverse matrix is negative. That entry is the minor of
/// rows and columns x, y and w (the plane's homography) over the whole
/// determinant, so a mirror (`scaleX(-1)`) is not a back face, a half turn
/// about y is.
fn faces_away(m: &Mat4) -> bool {
    let a = &m.m;
    let h = [
        [a[0][0], a[0][1], a[0][3]],
        [a[1][0], a[1][1], a[1][3]],
        [a[3][0], a[3][1], a[3][3]],
    ];
    let minor = det3(&h);
    let det = det4(a);
    det.abs() > 1e-12 && minor / det < 0.0
}

fn det3(m: &[[f32; 3]; 3]) -> f32 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn det4(m: &[[f32; 4]; 4]) -> f32 {
    (0..4)
        .map(|c| {
            let minor: [[f32; 3]; 3] = std::array::from_fn(|r| {
                let row = &m[r + 1];
                let mut k = 0;
                std::array::from_fn(|_| {
                    if k == c {
                        k += 1;
                    }
                    k += 1;
                    row[k - 1]
                })
            });
            let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
            sign * m[0][c] * det3(&minor)
        })
        .sum()
}

/// How far the view's own decoration reaches out of its bounds (points):
/// shadows, the outline, filters.
pub(crate) fn outset(state: &ViewState) -> f32 {
    let mut o: f32 = 0.0;
    let outline = state.style.outline;
    if outline.is_visible() {
        // Positive widths and offsets snap up to at least 1 device pixel (at
        // most 1 pt at 1x scale); a negative offset smaller in magnitude than
        // the width can round down by up to 1 pixel relative to it.
        let w = outline.width.0;
        let off = outline.offset.0;
        let reach = if off > 0.0 {
            off.max(1.0) + w.max(1.0)
        } else if off < 0.0 {
            if off + w > 0.0 { off + w + 1.0 } else { 0.0 }
        } else {
            w.max(1.0)
        };
        o = o.max(reach);
    }
    if let Some(e) = &state.style.effects {
        for b in e.box_shadows.iter().filter(|b| !b.inset && b.is_visible()) {
            o = o.max(
                b.offset_x.0.abs().max(b.offset_y.0.abs()) + b.spread.0 + 1.5 * b.blur.0.max(0.0),
            );
        }
        o += layer::filters_outset(&e.filters);
    }
    o.ceil()
}

/// True if the view has a `maskImage`.
pub(crate) fn masked(state: &ViewState) -> bool {
    state
        .style
        .effects
        .as_ref()
        .is_some_and(|e| !e.mask_images.is_empty())
}

/// The brush whose alpha masks the view (in its coordinates): the topmost
/// gradient of its `maskImage`, as the other backends draw it. `None` when
/// the mask lets nothing through (an empty box) or could not be made; the
/// view then draws nothing, as an all-transparent mask hides it.
pub(crate) fn mask_brush(cx: &DrawCx<'_>, state: &ViewState) -> Option<ID2D1Brush> {
    let g = state.style.effects.as_ref()?.mask_images.first()?;
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    paint_brush(cx, gradient::paint(cx, g, w, h)?)
}

/// `paint` as one brush in the view's coordinates.
fn paint_brush(cx: &DrawCx<'_>, paint: Paint) -> Option<ID2D1Brush> {
    match paint {
        Paint::Brush(brush) => Some(brush),
        // A conic gradient's bitmap covers the box in its points.
        Paint::Bitmap(baked) => {
            let props = D2D1_IMAGE_BRUSH_PROPERTIES {
                sourceRectangle: rect_f(0.0, 0.0, baked.width, baked.height),
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
            };
            let image: ID2D1Image = baked.bitmap.cast().ok()?;
            // SAFETY: a COM call on the live context with a live image.
            let brush = unsafe { cx.dc.CreateImageBrush(&image, &props, None) }
                .map_err(|err| log::debug!("decor: gradient brush not made: {err}"))
                .ok()?;
            // SAFETY: a COM call on a live brush.
            unsafe { brush.SetTransform(&Matrix3x2::translation(baked.x, baked.y)) };
            brush.cast().ok()
        }
    }
}

/// Whether `state` paints its background inside its text's glyphs
/// (`backgroundClip: "text"`) instead of its box.
pub(crate) fn clips_background_to_text(state: &ViewState) -> bool {
    state.text.is_some()
        && state
            .style
            .effects
            .as_deref()
            .is_some_and(|e| e.background_clip_text)
}

/// The brush a `backgroundClip: "text"` view draws its glyphs with, in its
/// coordinates: its topmost background gradient, else its background
/// color. Direct2D fills a glyph run with one brush, so lower gradient
/// layers do not show. `None` when the view does not clip its background
/// to its text, or has no background.
pub(crate) fn text_clip_brush(cx: &DrawCx<'_>, state: &ViewState) -> Option<ID2D1Brush> {
    if !clips_background_to_text(state) {
        return None;
    }
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    let gradients = state
        .style
        .effects
        .as_deref()
        .map_or(&[][..], |e| &e.background_images[..]);
    if let Some(brush) = gradients
        .iter()
        .find_map(|g| paint_brush(cx, gradient::paint(cx, g, w, h)?))
    {
        return Some(brush);
    }
    let bg = state.background();
    if bg.is_transparent() {
        return None;
    }
    // Its own brush: the pass's solid brush is recolored for decorations
    // while the glyphs draw. A text view is never faded in place
    // (`paints_one_shape`), so the color needs no fade.
    // SAFETY: a COM call on the live context.
    let brush = unsafe { cx.dc.CreateSolidColorBrush(&color_f(bg), None) }.ok()?;
    brush.cast().ok()
}

/// The brush whose alpha fades a scroll view's content at the ends of its
/// axis ([`crate::scroll::ContentFade`]), in the view's coordinates.
pub(crate) fn fade_brush(cx: &DrawCx<'_>, fade: &crate::scroll::ContentFade) -> Option<ID2D1Brush> {
    let to = if fade.horizontal {
        (fade.length, 0.0)
    } else {
        (0.0, fade.length)
    };
    let stops = fade.stops.map(|(opacity, at)| {
        (
            Color::rgba(0, 0, 0, (opacity.clamp(0.0, 1.0) * 255.0).round() as u8),
            at,
        )
    });
    gradient::linear_brush(cx, (0.0, 0.0), to, &stops)
}

/// True if the view is drawn offscreen and composited as one image
/// ([`draw_layered`]): it has filters or a blend mode.
pub(crate) fn layered(state: &ViewState) -> bool {
    state.style.blend_mode != nsh_core::BlendMode::Normal
        || state
            .style
            .effects
            .as_ref()
            .is_some_and(|e| layer::filters_visible(&e.filters))
}

/// Draws `view` (at `world`, set on the context) offscreen, then through
/// its filters and its blend mode.
pub(crate) fn draw_layered(cx: &mut DrawCx<'_>, view: &NshView, world: Mat4) {
    let Some(list) = layer::record(cx, |inner| {
        inner.set_transform(world);
        // Filters and blend modes draw the subtree as one image: the view
        // paints all of it.
        crate::render::draw_content(inner, view, world, true);
    }) else {
        return;
    };
    let state = view.state();
    let lin = layer::linear(&world);
    let filters = state
        .style
        .effects
        .as_ref()
        .map_or(&[][..], |e| &e.filters[..]);
    let image = (|| -> windows::core::Result<ID2D1Image> {
        let mut image = layer::apply_filters(cx.dc, list.cast()?, filters, &lin, false)?;
        if let Some(mode) = layer::blend_mode(state.style.blend_mode)
            && cx.backdrop
        {
            let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
            let area = state.overflow.unwrap_or(rect(0.0, 0.0, w, h));
            let o = layer::filters_outset(filters);
            let text = if state.clips() || masked(&state) {
                crate::text::TextOverflow::default()
            } else {
                crate::text::paint_overflow(&state)
            };
            let bounds = world.bounds(
                area.origin.x.0 - o - text.left,
                area.origin.y.0 - o - text.top,
                area.size.width.0 + 2.0 * o + text.left + text.right,
                area.size.height.0 + 2.0 * o + text.top + text.bottom,
            );
            if let Some((x, y, bw, bh)) = bounds
                && let Some((back, bx, by)) = layer::backdrop(cx, x, y, bw, bh)
            {
                let placed = layer::transformed(cx.dc, &back, &Matrix3x2::translation(bx, by))?;
                image = layer::blend(cx.dc, &placed, &image, mode)?;
            }
        }
        Ok(image)
    })();
    drop(state);
    match image {
        Ok(image) => {
            // SAFETY: COM calls on the live context; the image is in window
            // coordinates.
            unsafe {
                cx.dc.SetTransform(&Matrix3x2::identity());
                cx.dc.DrawImage(
                    &image,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            }
        }
        Err(err) => log::debug!("decor: filters not applied: {err}"),
    }
    cx.set_transform(world);
}

/// Window-space rectangle read behind a view of size `(w, h)` with a
/// `backdropFilter` whose blur/outset is `outset` DIPs under `world`, shared
/// between backdrop capture and partial-damage expansion.
pub(crate) fn backdrop_filter_bounds(
    world: &crate::geom::Mat4,
    w: f32,
    h: f32,
    outset: f32,
) -> Option<(f32, f32, f32, f32)> {
    let lin = layer::linear(world);
    let o = outset * layer::length_scale(&lin);
    let (x, y, bw, bh) = world.bounds(0.0, 0.0, w, h)?;
    Some((x - o, y - o, bw + 2.0 * o, bh + 2.0 * o))
}

/// Draws the view's backdrop filter: what the window drew behind it,
/// filtered, inside its rounded bounds.
pub(crate) fn draw_backdrop(cx: &mut DrawCx<'_>, view: &crate::view::NshView, state: &ViewState) {
    #[cfg(test)]
    probe::count(state.id, |counts| counts.backdrops += 1);
    if !cx.backdrop {
        return;
    }
    let Some(e) = state.style.effects.as_deref() else {
        return;
    };
    if !layer::filters_visible(&e.backdrop_filters) {
        return;
    }
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if cx.records && !cx.filter_readers.iter().any(|v| v == view) {
        cx.filter_readers.push(view.clone());
    }
    let world = cx.transform;
    let lin = layer::linear(&world);
    let Some((rx, ry, rw, rh)) =
        backdrop_filter_bounds(&world, w, h, layer::filters_outset(&e.backdrop_filters))
    else {
        return;
    };
    let Some((back, bx, by)) = layer::backdrop(cx, rx, ry, rw, rh) else {
        return;
    };
    let image = match layer::apply_filters(cx.dc, back, &e.backdrop_filters, &lin, true) {
        Ok(image) => image,
        Err(err) => {
            log::debug!("decor: backdrop filter not applied: {err}");
            return;
        }
    };
    cx.push_clip_rounded_shapes(rect(0.0, 0.0, w, h), state.radii());
    // SAFETY: COM calls on the live context; the image is in window
    // coordinates, offset to where it was copied from.
    unsafe {
        cx.dc.SetTransform(&Matrix3x2::identity());
        cx.dc.DrawImage(
            &image,
            Some(&Vector2 { X: bx, Y: by }),
            None,
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
    }
    cx.set_transform(world);
    cx.pop();
}

/// True when `state` has at least one visible outer `boxShadow`.
pub(crate) fn has_outer_shadows(state: &ViewState) -> bool {
    state
        .style
        .effects
        .as_deref()
        .is_some_and(|e| e.box_shadows.iter().any(|b| !b.inset && b.is_visible()))
}

/// Draws only the view's outer `boxShadow` layers (outside its box bounds).
pub(crate) fn draw_outer_shadows(cx: &mut DrawCx<'_>, state: &ViewState) {
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(e) = state.style.effects.as_deref() else {
        return;
    };
    let radii = state.radii();
    // CSS lists the top layer first.
    for b in e.box_shadows.iter().rev() {
        if !b.inset && b.is_visible() {
            #[cfg(test)]
            probe::count(state.id, |counts| counts.shadows += 1);
            let spec = ShadowSpec {
                dx: b.offset_x.0,
                dy: b.offset_y.0,
                spread: b.spread.0,
                blur: b.blur.0.max(0.0),
                color: b.color,
                cut: true,
            };
            outer_shadow(cx, w, h, radii, &spec);
        }
    }
}

/// Draws the view's shadows, background color, gradients and inset
/// shadows, under its content.
pub(crate) fn draw_background(cx: &mut DrawCx<'_>, state: &ViewState) {
    draw_outer_shadows(cx, state);
    draw_background_interior(cx, state);
}

/// Draws the view's interior background color, gradients, and inset shadows
/// (without outer `boxShadow` layers).
pub(crate) fn draw_background_interior(cx: &mut DrawCx<'_>, state: &ViewState) {
    #[cfg(test)]
    probe::count(state.id, |counts| counts.backgrounds += 1);
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let radii = state.radii();
    let effects = state.style.effects.as_deref();

    // `backgroundClip: "text"`: the text draws the fills in its glyphs.
    let clip_text = clips_background_to_text(state);
    let bg = if clip_text {
        Color::TRANSPARENT
    } else {
        state.background()
    };
    let gradients = match effects {
        Some(e) if !clip_text => &e.background_images[..],
        _ => &[][..],
    };
    let fills = usize::from(!bg.is_transparent()) + gradients.len();
    if fills > 0 {
        let mut shape = BoxShape::new(w, h, radii, under_border(state, radii, cx.scale));
        // Several fills of one rounded shape each cover its edge pixels
        // partly, and stacked they cover them more than once: clipped
        // once, the edge is covered once.
        let clipped = fills > 1 && shape.clip(cx, w, h);
        if clipped {
            shape.square();
        }
        if !bg.is_transparent() {
            shape.fill_color(cx, bg);
        }
        for g in gradients.iter().rev() {
            match gradient::paint(cx, g, w, h) {
                Some(Paint::Brush(brush)) => shape.fill(cx, &brush),
                Some(Paint::Bitmap(baked)) => {
                    let clipped = shape.clip(cx, w, h);
                    draw_baked(cx, &baked);
                    if clipped {
                        cx.pop();
                    }
                }
                None => {}
            }
        }
        if clipped {
            cx.pop();
        }
    }

    if let Some(e) = effects {
        let widths = snap_widths(state.style.borders.widths, cx.scale);
        for b in e.box_shadows.iter().rev() {
            if b.inset && b.is_visible() {
                let spec = ShadowSpec {
                    dx: b.offset_x.0,
                    dy: b.offset_y.0,
                    spread: b.spread.0,
                    blur: b.blur.0.max(0.0),
                    color: b.color,
                    cut: true,
                };
                inset_shadow(cx, w, h, radii, widths, &spec);
            }
        }
    }
}

/// How far inside the border box the background is filled: half the
/// border when an opaque solid border covers every side of a rounded box.
/// The fill's antialiased edge then lies under the border's opaque middle;
/// filled to the border box, it would share the border's antialiased outer
/// edge, and the two partial coverages stacked let the background show
/// outside the border at the corners. Anything else is filled to the
/// border box, as CSS's `background-clip: border-box`.
pub(crate) fn under_border(state: &ViewState, radii: CornerRadii, scale: f32) -> f32 {
    if radii.is_zero() {
        return 0.0;
    }
    let b = state.borders();
    if b.style != BorderStyle::Solid || !b.colors.iter().all(|c| c.0 & 0xff == 0xff) {
        return 0.0;
    }
    let widths = snap_widths(b.widths, scale);
    widths
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min)
        .max(0.0)
        / 2.0
}

/// How a fill of a box with `radii` is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FillKind {
    /// Square corners: a plain rectangle.
    Rectangle,
    /// Equal circular corners: a rounded rectangle, no geometry.
    Rounded,
    /// Continuous or unequal corners: the outline, made when the fill asks.
    Geometry,
}

/// Direct2D's rounded rectangle represents only equal circular corners.
pub(crate) fn uniform_radius(radii: CornerRadii) -> Option<f32> {
    let r = radii.top_left;
    (radii.to_array() == [r; 4] && (!radii.continuous || r == Points::ZERO)).then_some(r.0)
}

fn fill_kind(radii: CornerRadii) -> FillKind {
    if radii.is_zero() {
        FillKind::Rectangle
    } else if uniform_radius(radii).is_some() {
        FillKind::Rounded
    } else {
        FillKind::Geometry
    }
}

/// The view's rounded box, filled the cheapest way its corners allow.
struct BoxShape {
    /// How far inside the border box it is.
    inset: f32,
    w: f32,
    h: f32,
    radii: CornerRadii,
    /// Remember failed geometry creation too, for the rest of this draw.
    geometry: OnceCell<Option<ID2D1Geometry>>,
}

impl BoxShape {
    /// The `w` x `h` box with `radii`, `inset` points inside its edges.
    fn new(w: f32, h: f32, radii: CornerRadii, inset: f32) -> BoxShape {
        let (w, h) = ((w - 2.0 * inset).max(0.0), (h - 2.0 * inset).max(0.0));
        let radii = radii.inset(Points(inset));
        BoxShape {
            inset,
            w,
            h,
            radii,
            geometry: OnceCell::new(),
        }
    }

    /// The rounded outline, made at most once for this short-lived shape:
    /// `None` when no corner is round.
    fn geometry(&self, cx: &DrawCx<'_>) -> Option<&ID2D1Geometry> {
        self.geometry_with(|| {
            #[cfg(test)]
            probe::geometry_made();
            cx.rounded_geometry(rect(self.inset, self.inset, self.w, self.h), self.radii)
        })
    }

    /// [`BoxShape::geometry`], its construction supplied by the caller
    /// (tests count the calls).
    fn geometry_with(
        &self,
        make: impl FnOnce() -> Option<ID2D1Geometry>,
    ) -> Option<&ID2D1Geometry> {
        if self.radii.is_zero() {
            return None;
        }
        self.geometry.get_or_init(make).as_ref()
    }

    fn clip(&self, cx: &mut DrawCx<'_>, w: f32, h: f32) -> bool {
        let Some(path) = self.geometry(cx) else {
            return false;
        };
        cx.push_clip_shapes(path, rect_f(0.0, 0.0, w, h));
        true
    }

    /// The shared clip already covers the corners of every fill.
    fn square(&mut self) {
        self.radii = CornerRadii::default();
        self.geometry.take();
    }

    fn fill_color(&self, cx: &DrawCx<'_>, color: Color) {
        if self.radii.continuous && !self.radii.is_zero() {
            if let Some(path) = self.geometry(cx) {
                let bounds = rect(self.inset, self.inset, self.w, self.h);
                fill_solid(cx, path, color, bounds, self.radii, [0.0; 4]);
            }
        } else {
            self.fill(cx, cx.solid(color));
        }
    }

    fn fill<B: windows::core::Param<ID2D1Brush>>(&self, cx: &DrawCx<'_>, brush: B) {
        let bounds = rect_f(self.inset, self.inset, self.w, self.h);
        // SAFETY: COM calls between BeginDraw and EndDraw.
        unsafe {
            match fill_kind(self.radii) {
                FillKind::Rectangle => cx.dc.FillRectangle(&bounds, brush),
                FillKind::Rounded => {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: bounds,
                        radiusX: self.radii.top_left.0,
                        radiusY: self.radii.top_left.0,
                    };
                    cx.dc.FillRoundedRectangle(&rr, brush);
                }
                FillKind::Geometry => {
                    if let Some(g) = self.geometry(cx) {
                        cx.dc.FillGeometry(g, brush, None);
                    }
                }
            }
        }
    }
}

/// Reuse Direct2D coverage for small, repeated solid fills and
/// rings. Only translations with the same subpixel phase share pixels.
/// Avoid allocating a full-window texture or resampling a moving edge.
fn fill_solid(
    cx: &DrawCx<'_>,
    path: &ID2D1Geometry,
    color: Color,
    bounds: Bounds<Points>,
    radii: CornerRadii,
    widths: [f32; 4],
) {
    // At most 1 MiB per BGRA tile, within the shared decoration budget.
    const MAX_SIDE: f32 = 512.0;
    let scale = cx.scale;
    if radii.continuous
        && bounds.size.width.0 * scale <= MAX_SIDE
        && bounds.size.height.0 * scale <= MAX_SIDE
        && let Some((dx, dy)) = cx.fill_phase()
    {
        let mut hash = FxHasher::default();
        hash.write_u8(b'f');
        hash.write_u32(color.0);
        for v in [
            dx,
            dy,
            bounds.origin.x.0,
            bounds.origin.y.0,
            bounds.size.width.0,
            bounds.size.height.0,
            scale,
        ]
        .into_iter()
        .chain(radii.to_array().map(|r| r.0))
        .chain(widths)
        {
            hash.write_u32(v.to_bits());
        }
        if let Some(bitmap) = cache::repeated(hash.finish(), || {
            // Snap in target pixels, then map back to local coordinates.
            let mut region = bounds;
            region.origin.x += Points(dx / scale);
            region.origin.y += Points(dy / scale);
            region = snapped(region, scale);
            // A fractional origin can add a pixel to either dimension.
            if (region.size.width.0 * scale).round() > MAX_SIDE
                || (region.size.height.0 * scale).round() > MAX_SIDE
            {
                return None;
            }
            region.origin.x -= Points(dx / scale);
            region.origin.y -= Points(dy / scale);
            bake(cx.gfx, region, scale, path, color, 0.0, None)
        }) {
            draw_baked(cx, &bitmap);
            return;
        }
    }
    // SAFETY: COM call between BeginDraw and EndDraw.
    unsafe { cx.dc.FillGeometry(path, cx.solid(color), None) };
}

/// Draws a decoration bitmap where it goes (view coordinates).
fn draw_baked(cx: &DrawCx<'_>, b: &Baked) {
    // SAFETY: a COM call between BeginDraw and EndDraw.
    unsafe {
        cx.dc.DrawBitmap(
            &b.bitmap,
            Some(&rect_f(b.x, b.y, b.width, b.height)),
            1.0,
            D2D1_INTERPOLATION_MODE_LINEAR,
            None,
            None,
        );
    }
}

/// One shadow: a `boxShadow` layer.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ShadowSpec {
    dx: f32,
    dy: f32,
    /// How far the shape grows (negative: shrinks).
    spread: f32,
    /// CSS blur: twice the Gaussian's deviation.
    blur: f32,
    color: Color,
    /// Cut out of the box (outer CSS shadows): a translucent fill does not
    /// show it.
    cut: bool,
}

/// Most pixels along a side of a shadow bitmap; larger shadows are drawn
/// at a lower resolution (a blur has no fine detail to lose).
const MAX_BAKE: f32 = 4096.0;

/// The cache key of a shadow of kind `kind` (`b'o'` outer, `b'i'` inset)
/// on a `w` x `h` box: everything its bitmap depends on.
fn shadow_key(
    kind: u8,
    w: f32,
    h: f32,
    radii: CornerRadii,
    widths: [f32; 4],
    spec: &ShadowSpec,
    scale: f32,
) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write_u8(kind);
    hasher.write_u8(radii.continuous as u8);
    for v in [w, h, spec.dx, spec.dy, spec.spread, spec.blur, scale]
        .into_iter()
        .chain(radii.to_array().map(|r| r.0))
        .chain(widths)
    {
        hasher.write_u32(v.to_bits());
    }
    hasher.write_u32(spec.color.0);
    hasher.write_u8(spec.cut as u8);
    hasher.finish()
}

/// `r` snapped outwards to whole pixels at `scale`.
fn snapped(r: Bounds<Points>, scale: f32) -> Bounds<Points> {
    let x0 = (r.origin.x.0 * scale).floor() / scale;
    let y0 = (r.origin.y.0 * scale).floor() / scale;
    let x1 = ((r.origin.x.0 + r.size.width.0) * scale).ceil() / scale;
    let y1 = ((r.origin.y.0 + r.size.height.0) * scale).ceil() / scale;
    rect(x0, y0, x1 - x0, y1 - y0)
}

/// The scale a bitmap of `r` is drawn at: the window's, less when it would
/// exceed [`MAX_BAKE`] pixels.
fn bake_scale(r: Bounds<Points>, scale: f32) -> f32 {
    scale
        .min(MAX_BAKE / r.size.width.0.max(1.0))
        .min(MAX_BAKE / r.size.height.0.max(1.0))
}

/// The side, at most `side`, of a box an outer shadow is baked for: past
/// `reach` points from both of its edges (corner radii, blur, offset and
/// spread) a shadow of a rounded box is the same along that axis, so a box
/// a little wider than `2 * reach` holds every distinct column (row) and
/// the bitmap is stretched in between when drawn ([`draw_shadow`]). The
/// difference to `side` is whole pixels at `scale`, so both boxes snap the
/// same way.
fn compact_side(side: f32, reach: f32, scale: f32) -> f32 {
    let want = 2.0 * reach + 4.0;
    if side <= want + 8.0 {
        return side;
    }
    side - ((side - want) * scale).floor() / scale
}

/// Stretch only the straight middle of each axis. The outer tiles keep
/// their original pixel mapping. A zero extension needs just one span.
fn draw_shadow(cx: &DrawCx<'_>, b: &Baked, scale: f32, grow_x: f32, grow_y: f32) {
    if grow_x == 0.0 && grow_y == 0.0 {
        return draw_baked(cx, b);
    }

    let spans = |len: f32, grow: f32, origin: f32| {
        // A fractional join would blend both neighboring tiles into
        // the same pixel. Preserve the outer tiles' 1:1 mapping.
        let mid = if grow > 0.0 {
            ((origin + len / 2.0) * scale).floor() / scale - origin
        } else {
            len
        };
        let one = 1.0 / scale;
        [
            (0.0, mid, 0.0, mid),
            (mid, mid + one, mid, mid + one + grow),
            (mid + one, len, mid + one + grow, len + grow),
        ]
        .into_iter()
        .take(if grow > 0.0 { 3 } else { 1 })
    };
    let (x, y) = if cx.transform.is_pure_translation() && scale == cx.scale {
        (cx.transform.m[3][0] + b.x, cx.transform.m[3][1] + b.y)
    } else {
        (0.0, 0.0)
    };
    let xs = spans(b.width, grow_x, x);
    for (sy0, sy1, dy0, dy1) in spans(b.height, grow_y, y) {
        for (sx0, sx1, dx0, dx1) in xs.clone() {
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe {
                cx.dc.DrawBitmap(
                    &b.bitmap,
                    Some(&rect_f(b.x + dx0, b.y + dy0, dx1 - dx0, dy1 - dy0)),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&rect_f(sx0, sy0, sx1 - sx0, sy1 - sy0)),
                    None,
                );
            }
        }
    }
}

/// Draws an outer shadow of the `w` x `h` box with `radii`.
fn outer_shadow(cx: &DrawCx<'_>, w: f32, h: f32, radii: CornerRadii, spec: &ShadowSpec) {
    let (fw, fh) = (w, h);
    // Keep the entire transition in the unstretched part of each slice.
    let reach = if radii.continuous {
        1.0 + shape::SMOOTHING as f32
    } else {
        1.0
    };
    let radius = radii
        .to_array()
        .into_iter()
        .map(|r| r.0)
        .fold(0.0_f32, f32::max);
    let corner = reach * radius.max(grown(radius, spec.spread));
    let extra = (3.0 * spec.blur / 2.0).ceil() + spec.spread.abs() + 2.0 + corner;
    let full_scale = cx.scale;
    let w = compact_side(fw, extra + spec.dx.abs(), full_scale);
    let h = compact_side(fh, extra + spec.dy.abs(), full_scale);
    let s = spec.spread;
    let shape = rect(spec.dx - s, spec.dy - s, w + 2.0 * s, h + 2.0 * s);
    if shape.size.width.0 <= 0.0 || shape.size.height.0 <= 0.0 {
        return;
    }
    let sigma = spec.blur / 2.0;
    let e = (3.0 * sigma).ceil();
    let region = rect(
        shape.origin.x.0 - e,
        shape.origin.y.0 - e,
        shape.size.width.0 + 2.0 * e,
        shape.size.height.0 + 2.0 * e,
    );
    let scale = bake_scale(region, cx.scale);
    let region = snapped(region, scale);
    let key = shadow_key(b'o', w, h, radii, [0.0; 4], spec, scale);
    let gfx = cx.gfx;
    let baked = cache::get_or_make(key, || {
        let shape_radii = grow_radii(radii, s);
        let shape_geometry = crate::render::rounded_geometry(gfx, shape, shape_radii)?;
        let cut = if spec.cut {
            Some(crate::render::rounded_geometry(
                gfx,
                rect(0.0, 0.0, w, h),
                radii,
            )?)
        } else {
            None
        };
        bake(
            gfx,
            region,
            scale,
            &shape_geometry,
            spec.color,
            sigma,
            cut.as_ref()
                .map(|g| (g, D2D1_COMPOSITE_MODE_DESTINATION_OUT)),
        )
    });
    if let Some(b) = baked {
        draw_shadow(cx, &b, scale, fw - w, fh - h);
    }
}

/// Draws an inset shadow of the `w` x `h` box with `radii` and border
/// `widths`: inside the padding box.
fn inset_shadow(
    cx: &DrawCx<'_>,
    w: f32,
    h: f32,
    radii: CornerRadii,
    widths: [f32; 4],
    spec: &ShadowSpec,
) {
    let (mut padding, corners) = padding_box(w, h, radii.to_array().map(|r| r.0), widths);
    if padding.size.width.0 <= 0.0 || padding.size.height.0 <= 0.0 {
        return;
    }
    let sigma = spec.blur / 2.0;
    // A resizing panel only changes the straight middle of a long edge.
    // Retain the full transition on both the padding clip and the hole.
    let (fw, fh) = (padding.size.width.0, padding.size.height.0);
    let slice = radii.continuous && cx.transform.is_pure_translation();
    #[cfg(test)]
    let slice = slice && !probe::WHOLE.get();
    if slice {
        let reach = |r: f32| (1.0 + shape::SMOOTHING as f32) * r.max(r - spec.spread);
        let x = corners.iter().map(|c| reach(c.0)).fold(0.0, f32::max);
        let y = corners.iter().map(|c| reach(c.1)).fold(0.0, f32::max);
        let extra = (3.0 * sigma).ceil() + spec.spread.abs() + 2.0;
        padding.size.width = Points(compact_side(fw, x + extra + spec.dx.abs(), cx.scale));
        padding.size.height = Points(compact_side(fh, y + extra + spec.dy.abs(), cx.scale));
    }
    let (cw, ch) = (padding.size.width.0, padding.size.height.0);
    let scale = bake_scale(padding, cx.scale);
    let region = snapped(padding, scale);
    let key = shadow_key(b'i', cw, ch, radii, widths, spec, scale);
    let gfx = cx.gfx;
    let baked = cache::get_or_make(key, || {
        let s = spec.spread;
        // The shadow is everything outside the hole: the padding box moved
        // and shrunk by the spread.
        let hole = rect(
            padding.origin.x.0 + spec.dx + s,
            padding.origin.y.0 + spec.dy + s,
            padding.size.width.0 - 2.0 * s,
            padding.size.height.0 - 2.0 * s,
        );
        let hole_corners = corners.map(|(x, y)| ((x - s).max(0.0), (y - s).max(0.0)));
        let reach = 3.0 * sigma + spec.dx.abs() + spec.dy.abs() + s.abs() + 2.0;
        let outside = rect(
            region.origin.x.0 - reach,
            region.origin.y.0 - reach,
            region.size.width.0 + 2.0 * reach,
            region.size.height.0 + 2.0 * reach,
        );
        let figures = [(outside, [(0.0, 0.0); 4]), (hole, hole_corners)];
        let paint = path(&gfx.factory, &figures, radii.continuous).ok()?;
        let clip = path(&gfx.factory, &[(padding, corners)], radii.continuous).ok()?;
        bake(
            gfx,
            region,
            scale,
            &paint,
            spec.color,
            sigma,
            Some((&clip, D2D1_COMPOSITE_MODE_DESTINATION_IN)),
        )
    });
    if let Some(b) = baked {
        draw_shadow(cx, &b, scale, fw - cw, fh - ch);
    }
}

/// A bitmap of `region` (points, at `scale` pixels per point) holding
/// `shape` filled with `color` and blurred by `sigma`, then composited with
/// an optional opaque mask that cuts out or retains the covered pixels.
fn bake(
    gfx: &Gfx,
    region: Bounds<Points>,
    scale: f32,
    shape: &ID2D1Geometry,
    color: Color,
    sigma: f32,
    mask: Option<(&ID2D1Geometry, D2D1_COMPOSITE_MODE)>,
) -> Option<Baked> {
    let px = (
        (region.size.width.0 * scale).round().max(1.0) as u32,
        (region.size.height.0 * scale).round().max(1.0) as u32,
    );
    layer::with_context(gfx, |dc| {
        // Prepare all fallible inputs before BeginDraw. A failed effect
        // or brush must never leave a blank bitmap in the cache.
        let mut image: ID2D1Image = record_fill(dc, scale, shape, color)?.cast().ok()?;
        if sigma > 0.0 {
            image = layer::blur(dc, &image, sigma, false).ok()?;
        }
        let mask = match mask {
            Some((m, mode)) => Some((record_fill(dc, scale, m, Color(0xffff_ffff))?, mode)),
            None => None,
        };
        // SAFETY: COM calls on the offscreen context and its own target;
        // `EndDraw` follows `BeginDraw`.
        unsafe {
            let bitmap = dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: px.0,
                        height: px.1,
                    },
                    None,
                    0,
                    &D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0 * scale,
                        dpiY: 96.0 * scale,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    },
                )
                .map_err(|err| log::debug!("decor: bitmap not made: {err}"))
                .ok()?;
            dc.SetTarget(&bitmap);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.BeginDraw();
            dc.Clear(Some(&color_f(Color::TRANSPARENT)));
            dc.SetTransform(&Matrix3x2::translation(
                -region.origin.x.0,
                -region.origin.y.0,
            ));
            dc.DrawImage(
                &image,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            if let Some((mask, mode)) = mask {
                dc.DrawImage(&mask, None, None, D2D1_INTERPOLATION_MODE_LINEAR, mode);
            }
            dc.EndDraw(None, None)
                .map_err(|err| log::debug!("decor: bitmap not drawn: {err}"))
                .ok()?;
            dc.SetTarget(None);
            Some(Baked {
                bitmap,
                x: region.origin.x.0,
                y: region.origin.y.0,
                width: region.size.width.0,
                height: region.size.height.0,
            })
        }
    })
    .flatten()
}

/// A command list of `geometry` filled with `color`, recorded by `dc` (no
/// target set) at `scale`.
fn record_fill(
    dc: &ID2D1DeviceContext,
    scale: f32,
    geometry: &ID2D1Geometry,
    color: Color,
) -> Option<ID2D1CommandList> {
    // SAFETY: COM calls on the offscreen context; `EndDraw` follows
    // `BeginDraw` and the list is closed before use.
    unsafe {
        let brush = dc.CreateSolidColorBrush(&color_f(color), None).ok()?;
        let list = dc.CreateCommandList().ok()?;
        dc.SetTarget(&list);
        dc.SetDpi(96.0 * scale, 96.0 * scale);
        dc.BeginDraw();
        dc.SetTransform(&Matrix3x2::identity());
        dc.FillGeometry(geometry, &brush, None);
        let ended = dc.EndDraw(None, None);
        dc.SetTarget(None);
        ended.ok()?;
        list.Close().ok()?;
        Some(list)
    }
}

/// Draws the border and the outline, over the children (as UIKit draws
/// layer borders, so content the core placed under a border never covers
/// it).
pub(crate) fn draw_border(cx: &mut DrawCx<'_>, state: &ViewState) {
    let (w, h) = (state.frame.size.width.0, state.frame.size.height.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // With the animated color: a border declared transparent shows once
    // its color is animated.
    let b = state.borders();
    let o = state.style.outline;
    if !b.is_visible() && !o.is_visible() {
        return;
    }
    let radii = state.radii();
    if b.is_visible() {
        draw_borders(cx, &b, w, h, radii);
    }
    if o.is_visible() {
        draw_outline(cx, &o, w, h, radii);
    }
}

/// A border or outline width (points) snapped to whole device pixels at
/// `scale`, as browsers paint them (CSS Values 4, "snap as a border width"):
/// at least one device pixel when positive, otherwise rounded down.
///
/// A 1 pt border at 125% or 150% scale becomes one clean row of pixels
/// instead of one full row and a partly covered second row.
fn snap_width(width: f32, scale: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    if !scale.is_finite() || scale <= 0.0 {
        return width;
    }
    // The epsilon keeps a width given as `n / scale` (e.g. `2.0 / 1.5`) at
    // `n` device pixels despite float rounding.
    (width * scale + 1e-3).floor().max(1.0) / scale
}

fn snap_widths(widths: nsh_core::Edges<Points>, scale: f32) -> [f32; 4] {
    widths.to_array().map(|w| snap_width(w.0, scale))
}

/// An outline offset (points) snapped to whole device pixels at `scale` with
/// the same rule as [`snap_width`], preserving sign so an inset outline
/// (`offset == -width`) stays flush with the box's outer edge.
fn snap_offset(offset: f32, scale: f32) -> f32 {
    if offset > 0.0 {
        snap_width(offset, scale)
    } else if offset < 0.0 {
        -snap_width(-offset, scale)
    } else {
        0.0
    }
}

/// The borders of a `w` x `h` box with `radii`.
fn draw_borders(cx: &mut DrawCx<'_>, b: &Borders, w: f32, h: f32, radii: CornerRadii) {
    let widths = snap_widths(b.widths, cx.scale);
    let uniform = (widths.iter().all(|&x| x == widths[0])
        && b.colors.iter().all(|&c| c == b.colors[0]))
    .then_some((widths[0], b.colors[0]));

    if b.style == BorderStyle::Solid {
        if let Some((bw, c)) = uniform {
            let half = bw / 2.0;
            let line = rect_f(half, half, (w - bw).max(0.0), (h - bw).max(0.0));
            // Stroking the middle line is exact while the inner corners
            // stay round (or square).
            if let Some(radius) = uniform_radius(radii)
                && (radius <= 0.0 || radius >= bw)
            {
                // SAFETY: COM calls between BeginDraw and EndDraw.
                unsafe {
                    if radius <= 0.0 {
                        cx.dc.DrawRectangle(&line, cx.solid(c), bw, None);
                    } else {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: line,
                            radiusX: radius - half,
                            radiusY: radius - half,
                        };
                        cx.dc.DrawRoundedRectangle(&rr, cx.solid(c), bw, None);
                    }
                }
                return;
            }
        }
        // The ring between the border box and the padding box.
        let outer = rect(0.0, 0.0, w, h);
        let kind = GeometryKind::Border {
            widths: widths.map(f32::to_bits),
        };
        let Some(ring) = cached_geometry(outer.size, radii, kind, || {
            let inner = padding_box(w, h, radii.to_array().map(|r| r.0), widths);
            let figures = [(outer, round_corners(radii)), inner];
            path(&cx.gfx.factory, &figures, radii.continuous).ok()
        }) else {
            return;
        };
        let mut drawn = (0..4).filter(|&i| widths[i] > 0.0);
        let first = drawn.next().map_or(Color::TRANSPARENT, |i| b.colors[i]);
        if drawn.all(|i| b.colors[i] == first) {
            fill_solid(cx, &ring, first, outer, radii, widths);
            return;
        }
        for (side, quad) in side_quads(w, h, widths).iter().enumerate() {
            let c = b.colors[side];
            if widths[side] <= 0.0 || c.is_transparent() {
                continue;
            }
            let Some(clip) = polygon(cx.gfx, quad) else {
                continue;
            };
            cx.push_clip_shapes(&clip, rect_f(0.0, 0.0, w, h));
            // SAFETY: as above.
            unsafe { cx.dc.FillGeometry(&ring, cx.solid(c), None) };
            cx.pop();
        }
        return;
    }
    let Some(style) = stroke_style(cx.gfx, b.style) else {
        return;
    };
    let line = |bw: f32| {
        let half = bw / 2.0;
        crate::render::rounded_geometry(
            cx.gfx,
            rect(half, half, (w - bw).max(0.0), (h - bw).max(0.0)),
            radii.inset(Points(half)),
        )
    };
    if let Some((bw, c)) = uniform {
        if let Some(g) = line(bw) {
            // SAFETY: as above.
            unsafe { cx.dc.DrawGeometry(&g, cx.solid(c), bw, &style) };
        }
        return;
    }
    // Sides that differ: the whole line stroked with each side's width and
    // color, clipped to that side's part of the box.
    for (side, quad) in corner_quads(w, h, dash_corners(widths)).iter().enumerate() {
        let (bw, c) = (widths[side], b.colors[side]);
        if bw <= 0.0 || c.is_transparent() {
            continue;
        }
        let (Some(clip), Some(g)) = (polygon(cx.gfx, quad), line(bw)) else {
            continue;
        };
        cx.push_clip_shapes(&clip, rect_f(0.0, 0.0, w, h));
        // SAFETY: as above.
        unsafe { cx.dc.DrawGeometry(&g, cx.solid(c), bw, &style) };
        cx.pop();
    }
}

/// The outline: outside the border box by its offset; rounded corners
/// follow the border radius outwards, square ones stay square.
fn draw_outline(cx: &mut DrawCx<'_>, o: &Outline, w: f32, h: f32, radii: CornerRadii) {
    let width = snap_width(o.width.0, cx.scale);
    let off = snap_offset(o.offset.0, cx.scale);
    let d = off + width;
    let (ow, oh) = (w + 2.0 * d, h + 2.0 * d);
    if ow <= 0.0 || oh <= 0.0 {
        return;
    }
    if o.style == BorderStyle::Solid {
        let kind = GeometryKind::Outline {
            width: width.to_bits(),
            offset: off.to_bits(),
        };
        let size = nsh_core::Size::new(Points(w), Points(h));
        if let Some(ring) = cached_geometry(size, radii, kind, || {
            let outer = (rect(-d, -d, ow, oh), round_corners(grow_radii(radii, d)));
            let inner = rect(-off, -off, w + 2.0 * off, h + 2.0 * off);
            let figures = [outer, (inner, round_corners(grow_radii(radii, off)))];
            path(&cx.gfx.factory, &figures, radii.continuous).ok()
        }) {
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe { cx.dc.FillGeometry(&ring, cx.solid(o.color), None) };
        }
        return;
    }
    let half = width / 2.0;
    let line = crate::render::rounded_geometry(
        cx.gfx,
        rect(-d + half, -d + half, ow - width, oh - width),
        grow_radii(radii, d - half),
    );
    if let (Some(line), Some(style)) = (line, stroke_style(cx.gfx, o.style)) {
        // SAFETY: as above.
        unsafe { cx.dc.DrawGeometry(&line, cx.solid(o.color), width, &style) };
    }
}

/// A corner radius `d` points further out (CSS: only rounded corners grow;
/// shrinking stops at square).
fn grown(r: f32, d: f32) -> f32 {
    if r > 0.0 { (r + d).max(0.0) } else { 0.0 }
}

/// Horizontal and vertical radii of the corners, clockwise from the top
/// left.
type Corners = [(f32, f32); 4];

/// Equal horizontal and vertical radii, before fitting the curve.
fn round_corners(radii: CornerRadii) -> Corners {
    radii.to_array().map(|r| (r.0, r.0))
}

fn grow_radii(radii: CornerRadii, d: f32) -> CornerRadii {
    CornerRadii {
        continuous: radii.continuous,
        ..CornerRadii::circular(radii.corners().map(|r| Points(grown(r.0, d))))
    }
}

/// The padding box (inside the borders `widths`: top, right, bottom, left)
/// of a `w` x `h` box; its corners are the outer ones less the borders'
/// widths on each axis, elliptical where they differ, square where a
/// border is wider than its corner.
fn padding_box(w: f32, h: f32, radii: [f32; 4], widths: [f32; 4]) -> (Bounds<Points>, Corners) {
    let [top, right, bottom, left] = widths;
    let r = rect(
        left,
        top,
        (w - left - right).max(0.0),
        (h - top - bottom).max(0.0),
    );
    let c = |r: f32, x: f32, y: f32| ((r - x).max(0.0), (r - y).max(0.0));
    (
        r,
        [
            c(radii[0], left, top),
            c(radii[1], right, top),
            c(radii[2], right, bottom),
            c(radii[3], left, bottom),
        ],
    )
}

/// `c` scaled down as CSS does when adjacent corners overlap on a `w` x
/// `h` box.
fn fit_corners(w: f32, h: f32, c: Corners) -> Corners {
    let sides = [
        (c[0].0 + c[1].0, w),
        (c[1].1 + c[2].1, h),
        (c[2].0 + c[3].0, w),
        (c[3].1 + c[0].1, h),
    ];
    let f = sides
        .iter()
        .filter(|(sum, _)| *sum > 0.0)
        .map(|(sum, len)| len / sum)
        .fold(1.0f32, f32::min);
    if f < 1.0 {
        c.map(|(x, y)| (x * f, y * f))
    } else {
        c
    }
}

/// The widths each corner of a dashed or dotted border is split by
/// (top-left, top-right, bottom-right, bottom-left; the vertical side's,
/// then the horizontal side's): where one of a corner's sides has no
/// border it takes the other's, so the corner is cut as between equal
/// sides. Such a border's line is stroked whole and only clipped, so a
/// split that hands a side the edge of a side without a border (as
/// [`side_quads`] does for the solid ring, which is empty there) would
/// draw that edge's dashes too.
fn dash_corners(widths: [f32; 4]) -> [(f32, f32); 4] {
    let [t, r, b, l] = widths;
    let even = |x: f32, y: f32| match (x > 0.0, y > 0.0) {
        (true, false) => (x, x),
        (false, true) => (y, y),
        _ => (x, y),
    };
    [even(l, t), even(r, t), even(r, b), even(l, b)]
}

/// Each side's part of a `w` x `h` box with border `widths`, clockwise from
/// the top: the corners are split along the lines from the outer corners
/// through the inner ones (as CSS joins differing borders), ending at the
/// box's middle lines.
fn side_quads(w: f32, h: f32, widths: [f32; 4]) -> [[(f32, f32); 4]; 4] {
    let [t, r, b, l] = widths;
    corner_quads(w, h, [(l, t), (r, t), (r, b), (l, b)])
}

/// [`side_quads`] with each corner split by its own pair of widths
/// (top-left, top-right, bottom-right, bottom-left; the vertical side's,
/// then the horizontal side's).
fn corner_quads(w: f32, h: f32, corners: [(f32, f32); 4]) -> [[(f32, f32); 4]; 4] {
    let [(tl_x, tl_y), (tr_x, tr_y), (br_x, br_y), (bl_x, bl_y)] = corners;
    // Each corner's split, from the outer corner inwards.
    let end = |(cx, cy): (f32, f32), (dx, dy): (f32, f32)| {
        let (dx, dy) = if dx == 0.0 && dy == 0.0 {
            (
                if cx == 0.0 { 1.0 } else { -1.0 },
                if cy == 0.0 { 1.0 } else { -1.0 },
            )
        } else {
            (dx, dy)
        };
        let kx = if dx != 0.0 {
            (w / 2.0) / dx.abs()
        } else {
            f32::INFINITY
        };
        let ky = if dy != 0.0 {
            (h / 2.0) / dy.abs()
        } else {
            f32::INFINITY
        };
        let k = kx.min(ky);
        (cx + dx * k, cy + dy * k)
    };
    let tl = end((0.0, 0.0), (tl_x, tl_y));
    let tr = end((w, 0.0), (-tr_x, tr_y));
    let br = end((w, h), (-br_x, -br_y));
    let bl = end((0.0, h), (bl_x, -bl_y));
    [
        [(0.0, 0.0), (w, 0.0), tr, tl],
        [(w, 0.0), (w, h), br, tr],
        [(w, h), (0.0, h), bl, br],
        [(0.0, h), (0.0, 0.0), tl, bl],
    ]
}

/// Adds the rounded rectangle `r` with corners `c` as a closed figure.
///
/// # Safety
///
/// `sink` must be open.
unsafe fn add_rounded(sink: &ID2D1GeometrySink, r: Bounds<Points>, c: Corners, continuous: bool) {
    let c = fit_corners(r.size.width.0, r.size.height.0, c);
    if continuous {
        let corners = c
            .map(|(x, y)| shape::Corner::new(Points(x), Points(y)))
            .into();
        let v = |p: nsh_core::Point<Points>| Vector2 { X: p.x.0, Y: p.y.0 };
        // SAFETY: the caller keeps the sink open for the whole figure.
        shape::rounded_rect(r, corners, true, false, &mut |segment| unsafe {
            match segment {
                Segment::Move(p) => sink.BeginFigure(v(p), D2D1_FIGURE_BEGIN_FILLED),
                Segment::Line(p) => sink.AddLine(v(p)),
                Segment::Cubic([a, b, p]) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: v(a),
                    point2: v(b),
                    point3: v(p),
                }),
                Segment::Close => sink.EndFigure(D2D1_FIGURE_END_CLOSED),
            }
        });
        return;
    }
    let (x, y, w, h) = (r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0);
    let p = |px: f32, py: f32| Vector2 { X: px, Y: py };
    let arc = |to: Vector2, (rx, ry): (f32, f32)| D2D1_ARC_SEGMENT {
        point: to,
        size: D2D_SIZE_F {
            width: rx,
            height: ry,
        },
        rotationAngle: 0.0,
        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
        arcSize: D2D1_ARC_SIZE_SMALL,
    };
    let round = |(rx, ry): (f32, f32)| rx > 0.0 && ry > 0.0;
    // Square corners (either radius zero) count as no corner.
    let c = c.map(|k| if round(k) { k } else { (0.0, 0.0) });
    // SAFETY: the caller keeps the sink open.
    unsafe {
        sink.BeginFigure(p(x + c[0].0, y), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(p(x + w - c[1].0, y));
        if round(c[1]) {
            sink.AddArc(&arc(p(x + w, y + c[1].1), c[1]));
        }
        sink.AddLine(p(x + w, y + h - c[2].1));
        if round(c[2]) {
            sink.AddArc(&arc(p(x + w - c[2].0, y + h), c[2]));
        }
        sink.AddLine(p(x + c[3].0, y + h));
        if round(c[3]) {
            sink.AddArc(&arc(p(x, y + h - c[3].1), c[3]));
        }
        sink.AddLine(p(x, y + c[0].1));
        if round(c[0]) {
            sink.AddArc(&arc(p(x + c[0].0, y), c[0]));
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    }
}

/// A single outline for the geometry cache.
pub(crate) fn rounded_path(
    factory: &ID2D1Factory,
    rect: Bounds<Points>,
    radii: CornerRadii,
) -> windows::core::Result<ID2D1Geometry> {
    path(factory, &[(rect, round_corners(radii))], radii.continuous)
}

/// A path of rounded rectangles, filled alternately (a rectangle inside
/// another makes a ring).
fn path(
    factory: &ID2D1Factory,
    figures: &[(Bounds<Points>, Corners)],
    continuous: bool,
) -> windows::core::Result<ID2D1Geometry> {
    // SAFETY: COM calls on live objects; the sink is closed before use.
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
        for &(r, c) in figures {
            // Wide borders and large spreads can consume the entire hole.
            if r.size.width.0 > 0.0 && r.size.height.0 > 0.0 {
                add_rounded(&sink, r, c, continuous);
            }
        }
        sink.Close()?;
        path.cast()
    }
}

/// Clips what follows to `clip`'s outline in a box of `size`, until it is
/// popped.
pub(crate) fn push_clip_path(cx: &mut DrawCx, clip: &ClipPath, size: Size<Points>) {
    let b = clip.bounds(size);
    let bounds = rect_f(b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
    let geometry = (|| {
        let v = |p: Point<Points>| Vector2 { X: p.x.0, Y: p.y.0 };
        // SAFETY: COM calls on live objects; the sink is closed before use.
        unsafe {
            let path = cx.gfx.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.SetFillMode(match clip.fill_rule() {
                FillRule::NonZero => D2D1_FILL_MODE_WINDING,
                FillRule::EvenOdd => D2D1_FILL_MODE_ALTERNATE,
            });
            clip.outline(size, &mut |s| match s {
                Segment::Move(p) => sink.BeginFigure(v(p), D2D1_FIGURE_BEGIN_FILLED),
                Segment::Line(p) => sink.AddLine(v(p)),
                Segment::Cubic([a, b, p]) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: v(a),
                    point2: v(b),
                    point3: v(p),
                }),
                Segment::Close => sink.EndFigure(D2D1_FIGURE_END_CLOSED),
            });
            sink.Close()?;
            path.cast::<ID2D1Geometry>()
        }
    })();
    match geometry {
        Ok(geometry) => cx.push_clip_geometry(&geometry, bounds),
        Err(e) => {
            log::error!("render: no clip path geometry: {e}");
            cx.push_clip_rect(b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
        }
    }
}

/// A closed polygon.
fn polygon(gfx: &Gfx, points: &[(f32, f32)]) -> Option<ID2D1Geometry> {
    let (&(x0, y0), rest) = points.split_first()?;
    // SAFETY: as above.
    unsafe {
        let path = gfx.factory.CreatePathGeometry().ok()?;
        let sink = path.Open().ok()?;
        sink.BeginFigure(Vector2 { X: x0, Y: y0 }, D2D1_FIGURE_BEGIN_FILLED);
        for &(x, y) in rest {
            sink.AddLine(Vector2 { X: x, Y: y });
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close().ok()?;
        path.cast().ok()
    }
}

/// Stroke styles of dashed and dotted lines, made again with the factory.
struct StrokeStyles {
    generation: u64,
    dashed: ID2D1StrokeStyle,
    dotted: ID2D1StrokeStyle,
}

thread_local! {
    static STROKES: RefCell<Option<StrokeStyles>> = const { RefCell::new(None) };
}

/// The stroke style of a dashed or dotted line (`None` for solid lines,
/// which need none). Dashes are as long as three widths, as the gaps
/// between them; dots are round, two widths apart.
fn stroke_style(gfx: &Gfx, style: BorderStyle) -> Option<ID2D1StrokeStyle> {
    if style == BorderStyle::Solid {
        return None;
    }
    let generation = crate::gfx::generation();
    STROKES.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.as_ref().is_none_or(|s| s.generation != generation) {
            let make = |cap, join, dashes: &[f32]| {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: cap,
                    endCap: cap,
                    dashCap: cap,
                    lineJoin: join,
                    miterLimit: 10.0,
                    dashStyle: D2D1_DASH_STYLE_CUSTOM,
                    dashOffset: 0.0,
                };
                // SAFETY: a COM call on the live factory with valid
                // properties.
                unsafe { ID2D1Factory::CreateStrokeStyle(&gfx.factory, &props, Some(dashes)) }
            };
            // Zero-length dashes with round caps draw dots.
            let made =
                make(D2D1_CAP_STYLE_FLAT, D2D1_LINE_JOIN_MITER, &[3.0, 3.0]).and_then(|dashed| {
                    Ok((
                        dashed,
                        make(D2D1_CAP_STYLE_ROUND, D2D1_LINE_JOIN_ROUND, &[0.0, 2.0])?,
                    ))
                });
            match made {
                Ok((dashed, dotted)) => {
                    *cell = Some(StrokeStyles {
                        generation,
                        dashed,
                        dotted,
                    })
                }
                Err(err) => {
                    log::debug!("decor: no stroke style: {err}");
                    return None;
                }
            }
        }
        let s = cell.as_ref()?;
        Some(if style == BorderStyle::Dotted {
            s.dotted.clone()
        } else {
            s.dashed.clone()
        })
    })
}

/// Test-only counts: which views reached the decoration entry points, and
/// how many rounded-box geometries were made. A probe rather than a
/// behavior: decoration entry points keep their production signatures.
#[cfg(test)]
pub(crate) mod probe {
    use std::cell::{Cell, RefCell};

    use nsh_core::NodeId;
    use rustc_hash::FxHashMap;

    /// Invocations of the decoration entry points for one view.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct Counts {
        /// [`super::draw_backdrop`] calls.
        pub(crate) backdrops: usize,
        /// [`super::draw_background`] calls.
        pub(crate) backgrounds: usize,
        /// Outer shadows that reached the bake path.
        pub(crate) shadows: usize,
    }

    thread_local! {
        /// Compare segmented drawing with a single full-size layer.
        pub(crate) static WHOLE: Cell<bool> = const { Cell::new(false) };
        pub(crate) static SPLITS: Cell<u32> = const { Cell::new(0) };
        static COUNTS: RefCell<FxHashMap<NodeId, Counts>> = RefCell::new(FxHashMap::default());
        static GEOMETRIES: Cell<usize> = const { Cell::new(0) };
    }

    /// Forgets every count.
    pub(crate) fn reset() {
        COUNTS.with(|counts| counts.borrow_mut().clear());
        GEOMETRIES.with(|count| count.set(0));
        SPLITS.set(0);
    }

    /// What `view` reached since the last [`reset`].
    pub(crate) fn counts(view: NodeId) -> Counts {
        COUNTS.with(|counts| counts.borrow().get(&view).copied().unwrap_or_default())
    }

    pub(crate) fn count(view: NodeId, add: impl FnOnce(&mut Counts)) {
        COUNTS.with(|counts| add(counts.borrow_mut().entry(view).or_default()));
    }

    /// Rounded-box geometries made since the last [`reset`].
    pub(crate) fn geometries() -> usize {
        GEOMETRIES.with(Cell::get)
    }

    /// Records one rounded-box geometry made by [`super::BoxShape`].
    pub(crate) fn geometry_made() {
        GEOMETRIES.with(|count| count.set(count.get() + 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn back_faces() {
        let turned = |deg: f32| {
            Mat4::new()
                .translate(50.0, 50.0)
                .perspective(800.0)
                .rotate_y(deg)
                .translate(-50.0, -50.0)
        };
        assert!(!faces_away(&turned(0.0)));
        assert!(!faces_away(&turned(60.0)));
        assert!(faces_away(&turned(120.0)));
        assert!(faces_away(&turned(180.0)));
        assert!(!faces_away(&turned(300.0)));
        // A mirror is not a back face; a half turn about x is.
        assert!(!faces_away(&Mat4::new().scale(-1.0, 1.0)));
        assert!(faces_away(&Mat4::new().rotate_x(180.0)));
        // A parent's half turn turns the child too.
        let child = Mat4::new().translate(10.0, 10.0).then(&turned(180.0));
        assert!(faces_away(&child));
        assert!(close(det4(&Mat4::new().scale(2.0, 3.0).m), 6.0));
    }

    #[test]
    fn padding_box_corners() {
        // Uniform 2 pt borders inside 10 pt corners: 8 pt inner corners.
        let (r, c) = padding_box(100.0, 50.0, [10.0; 4], [2.0; 4]);
        assert_eq!(
            (r.origin.x.0, r.origin.y.0, r.size.width.0, r.size.height.0),
            (2.0, 2.0, 96.0, 46.0)
        );
        assert_eq!(c[0], (8.0, 8.0));
        // Differing borders make elliptical corners, square past the radius.
        let (_, c) = padding_box(100.0, 50.0, [6.0, 0.0, 1.0, 0.0], [6.0, 2.0, 4.0, 1.0]);
        assert_eq!(c[0], (5.0, 0.0));
        assert_eq!(c[1], (0.0, 0.0));
        assert_eq!(c[2], (0.0, 0.0));
    }

    #[test]
    fn corners_fit_the_box() {
        let c = fit_corners(
            10.0,
            100.0,
            [(10.0, 10.0), (10.0, 10.0), (0.0, 0.0), (0.0, 0.0)],
        );
        assert!(close(c[0].0, 5.0) && close(c[1].0, 5.0));
        let c = fit_corners(100.0, 100.0, [(10.0, 20.0); 4]);
        assert_eq!(c[0], (10.0, 20.0));
    }

    #[test]
    fn a_dashed_corner_without_one_border_splits_as_between_equal_sides() {
        // Only the left border: its corners are cut at 45 degrees.
        assert_eq!(
            dash_corners([0.0, 0.0, 0.0, 2.0]),
            [(2.0, 2.0), (0.0, 0.0), (0.0, 0.0), (2.0, 2.0)]
        );
        // Sides of their own widths split as solid ones do.
        assert_eq!(
            dash_corners([4.0, 2.0, 3.0, 1.0]),
            [(1.0, 4.0), (2.0, 4.0), (2.0, 3.0), (1.0, 3.0)]
        );
        // Each corner by its own sides, not the wider neighbor's.
        assert_eq!(
            dash_corners([0.0, 6.0, 0.0, 2.0]),
            [(2.0, 2.0), (6.0, 6.0), (6.0, 6.0), (2.0, 2.0)]
        );
    }

    #[test]
    fn side_quads_split_at_the_corners() {
        // A square with even borders: every side ends at the center.
        let q = side_quads(100.0, 100.0, [4.0; 4]);
        assert_eq!(q[0], [(0.0, 0.0), (100.0, 0.0), (50.0, 50.0), (50.0, 50.0)]);
        // A wide top border takes more of the top corners: the split runs
        // from the corner through the inner corner (10, 40).
        let q = side_quads(200.0, 100.0, [40.0, 10.0, 10.0, 10.0]);
        let (x, y) = q[0][3];
        assert!(close(y / x, 4.0), "{x} {y}");
        // No left border: the top and bottom parts reach the left edge.
        let q = side_quads(100.0, 100.0, [4.0, 4.0, 4.0, 0.0]);
        assert!(close(q[0][3].0, 0.0));
        assert!(close(q[3][2].0, 0.0) && close(q[3][3].0, 0.0));
    }

    #[test]
    fn fills_choose_the_cheapest_shape() {
        assert_eq!(fill_kind(CornerRadii::default()), FillKind::Rectangle);
        let smooth = CornerRadii {
            continuous: true,
            ..CornerRadii::all(Points(8.0))
        };
        assert_eq!(fill_kind(smooth), FillKind::Geometry);
        assert_eq!(fill_kind(smooth.inset(Points(8.0))), FillKind::Rectangle);
        assert_eq!(fill_kind(CornerRadii::all(Points(8.0))), FillKind::Rounded);
        assert_eq!(
            fill_kind(CornerRadii::circular(
                [8.0, 2.0, 8.0, 8.0].map(Points).into()
            )),
            FillKind::Geometry
        );
    }

    #[test]
    fn a_shape_makes_its_geometry_once() {
        let shape = BoxShape::new(
            100.0,
            50.0,
            CornerRadii::circular([8.0, 2.0, 8.0, 8.0].map(Points).into()),
            0.0,
        );
        let calls = std::cell::Cell::new(0);
        let make = || {
            calls.set(calls.get() + 1);
            None
        };
        assert!(shape.geometry_with(make).is_none());
        assert!(shape.geometry_with(make).is_none());
        assert_eq!(calls.get(), 1, "made once; the refusal is kept");
    }

    #[test]
    fn a_uniform_shape_never_asks_for_its_geometry() {
        let shape = BoxShape::new(100.0, 50.0, CornerRadii::all(Points(8.0)), 0.0);
        let calls = std::cell::Cell::new(0);
        // `fill` asks only for `FillKind::Geometry`; this is that branch's
        // predicate (drawing needs a device).
        if fill_kind(shape.radii) == FillKind::Geometry {
            shape.geometry_with(|| {
                calls.set(calls.get() + 1);
                None
            });
        }
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn a_multi_fill_clip_forgets_its_geometry() {
        let mut shape = BoxShape::new(100.0, 50.0, CornerRadii::all(Points(8.0)), 0.0);
        let calls = std::cell::Cell::new(0);
        let make = || {
            calls.set(calls.get() + 1);
            None
        };
        // The clip asks for the outline, then the fills draw square inside
        // it.
        shape.geometry_with(make);
        shape.square();
        // A bitmap gradient's clip asks again: no corner is round, so none
        // is made.
        shape.geometry_with(make);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn grown_corners() {
        assert_eq!(grown(10.0, 4.0), 14.0);
        assert_eq!(grown(0.0, 4.0), 0.0);
        assert_eq!(grown(3.0, -5.0), 0.0);
    }

    #[test]
    fn shadow_keys() {
        let spec = ShadowSpec {
            dx: 0.0,
            dy: 4.0,
            spread: 0.0,
            blur: 12.0,
            color: Color(0x0000_0040),
            cut: true,
        };
        let key = |spec: &ShadowSpec, w: f32, scale: f32| {
            shadow_key(
                b'o',
                w,
                50.0,
                CornerRadii::all(Points(8.0)),
                [0.0; 4],
                spec,
                scale,
            )
        };
        let base = key(&spec, 100.0, 1.5);
        let smooth = CornerRadii {
            continuous: true,
            ..CornerRadii::all(Points(8.0))
        };
        assert_ne!(
            base,
            shadow_key(b'o', 100.0, 50.0, smooth, [0.0; 4], &spec, 1.5)
        );
        assert_eq!(base, key(&spec, 100.0, 1.5));
        assert_ne!(base, key(&spec, 101.0, 1.5));
        assert_ne!(base, key(&spec, 100.0, 2.0));
        assert_ne!(base, key(&ShadowSpec { blur: 10.0, ..spec }, 100.0, 1.5));
        assert_ne!(
            base,
            key(
                &ShadowSpec {
                    color: Color(0x0000_0041),
                    ..spec
                },
                100.0,
                1.5
            )
        );
        assert_ne!(base, key(&ShadowSpec { cut: false, ..spec }, 100.0, 1.5));
        assert_ne!(
            base,
            shadow_key(
                b'i',
                100.0,
                50.0,
                CornerRadii::all(Points(8.0)),
                [0.0; 4],
                &spec,
                1.5
            )
        );
    }

    #[test]
    fn regions_snap_outwards() {
        let r = snapped(rect(0.3, -0.2, 10.0, 5.0), 2.0);
        assert_eq!((r.origin.x.0, r.origin.y.0), (0.0, -0.5));
        assert!(r.origin.x.0 + r.size.width.0 >= 10.3 && r.origin.y.0 + r.size.height.0 >= 4.8);
        assert!(close(bake_scale(rect(0.0, 0.0, 8192.0, 10.0), 2.0), 0.5));
    }

    #[test]
    fn snap_width_snaps_to_whole_device_pixels() {
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            assert_eq!(snap_width(0.0, scale), 0.0);
            assert_eq!(snap_width(-1.0, scale), 0.0);
            assert_eq!(snap_width(f32::NAN, scale), 0.0);
        }
        assert_eq!(snap_width(1.5, 0.0), 1.5);
        assert_eq!(snap_width(1.5, -1.0), 1.5);

        // (width_pt, scale, expected_device_px)
        let cases: &[(f32, f32, f32)] = &[
            // Sub-1pt widths always produce at least 1 device pixel.
            (0.5, 1.0, 1.0),
            (0.5, 1.25, 1.0),
            (0.5, 1.5, 1.0),
            (0.5, 1.75, 1.0),
            (0.5, 2.0, 1.0),
            (0.25, 1.5, 1.0),
            // 1pt borders snap down to 1 device pixel at 125%/150%/175%.
            (1.0, 1.0, 1.0),
            (1.0, 1.25, 1.0),
            (1.0, 1.5, 1.0),
            (1.0, 1.75, 1.0),
            (1.0, 2.0, 2.0),
            // 1.5pt borders.
            (1.5, 1.0, 1.0),
            (1.5, 1.25, 1.0),
            (1.5, 1.5, 2.0),
            (1.5, 1.75, 2.0),
            (1.5, 2.0, 3.0),
            // 2pt borders.
            (2.0, 1.0, 2.0),
            (2.0, 1.25, 2.0),
            (2.0, 1.5, 3.0),
            (2.0, 1.75, 3.0),
            (2.0, 2.0, 4.0),
            // 3pt borders.
            (3.0, 1.0, 3.0),
            (3.0, 1.25, 3.0),
            (3.0, 1.5, 4.0),
            (3.0, 1.75, 5.0),
            (3.0, 2.0, 6.0),
            // Exact device-pixel multiples given as `n / scale` survive float
            // rounding without dropping a pixel.
            (1.0 / 1.25, 1.25, 1.0),
            (2.0 / 1.5, 1.5, 2.0),
            (3.0 / 1.75, 1.75, 3.0),
            (2.0 / 2.625, 2.625, 2.0),
        ];
        for &(width, scale, expected_px) in cases {
            let got = snap_width(width, scale);
            let got_px = got * scale;
            assert!(
                (got_px - expected_px).abs() < 1e-4,
                "snap_width({width}, {scale}) = {got} pt ({got_px} px), expected {expected_px} px"
            );
        }
    }

    #[test]
    fn snap_offset_preserves_sign_and_flush_insets() {
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            assert_eq!(snap_offset(0.0, scale), 0.0);
            assert_eq!(snap_offset(-0.0, scale), 0.0);
            assert_eq!(snap_offset(f32::NAN, scale), 0.0);
            for w in [0.5f32, 1.0, 1.5, 2.0, 3.0] {
                let sw = snap_width(w, scale);
                assert_eq!(snap_offset(w, scale), sw);
                assert_eq!(snap_offset(-w, scale), -sw);
                // `outline-2 -outline-offset-2` stays flush with the box edge.
                assert_eq!(snap_offset(-w, scale) + sw, 0.0);
            }
        }
    }

    #[test]
    fn outset_covers_snapped_outline_reach() {
        for (width, offset) in [
            (0.5, 0.0),
            (0.5, 0.5),
            (1.0, 0.0),
            (1.0, 2.0),
            (2.0, -2.0),
            (2.5, -1.5),
            (3.0, 1.5),
        ] {
            let v = NshView::new(1, nsh_core::ViewKind::View);
            {
                let mut state = v.state_mut();
                state.style.outline.width = Points(width);
                state.style.outline.offset = Points(offset);
                state.style.outline.color = Color::BLACK;
            }
            let o = outset(&v.state());
            for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                let d = (snap_offset(offset, scale) + snap_width(width, scale)).max(0.0);
                assert!(
                    o + 1e-4 >= d,
                    "outset({width}, {offset}) = {o} < snapped reach {d} at scale {scale}"
                );
            }
        }
        // Flush inset outline needs no outset.
        let flush = NshView::new(1, nsh_core::ViewKind::View);
        {
            let mut state = flush.state_mut();
            state.style.outline.width = Points(2.0);
            state.style.outline.offset = Points(-2.0);
            state.style.outline.color = Color::BLACK;
        }
        assert_eq!(outset(&flush.state()), 0.0);
    }

    #[test]
    fn under_border_uses_snapped_widths() {
        let v = NshView::new(1, nsh_core::ViewKind::View);
        {
            let mut state = v.state_mut();
            state.style.borders.widths = nsh_core::Edges::all(Points(1.0));
            state.style.borders.colors = [Color::BLACK; 4];
        }
        let round = CornerRadii::all(Points(8.0));
        assert_eq!(under_border(&v.state(), CornerRadii::default(), 1.5), 0.0);
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            assert!(close(
                under_border(&v.state(), round, scale),
                snap_width(1.0, scale) / 2.0
            ));
        }
        // Translucent border fills to the border box.
        v.state_mut().style.borders.colors = [Color::rgba(0, 0, 0, 128); 4];
        assert_eq!(under_border(&v.state(), round, 1.5), 0.0);
    }
}
