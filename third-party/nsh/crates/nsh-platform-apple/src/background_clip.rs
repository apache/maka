//! `backgroundClip: "text"` on macOS and iOS: a text view's background (its
//! color and gradients) painted only inside its glyphs, where the text
//! draws (CSS `background-clip: text`).
//!
//! The glyphs' outlines make a clip path, so the shape does not depend on
//! the text's color: the usual `color: "transparent"` draws no glyph, and
//! an opaque color draws its glyphs over the background, as in CSS.
//! Color emoji have no outline and show none of it.

use std::{f64::consts::SQRT_2, ptr::NonNull, sync::Arc};

use nsh_core::{
    AttributedText, Color, Gradient, GradientKind, GradientSize, Points, Size,
    canvas::{CanvasGradient, GradientShape, Paint},
    geometry::{Percentage, Point, Radians},
};
use objc2_core_foundation::{
    CFDictionary, CFIndex, CFRange, CFString, CFType, CGAffineTransform, CGFloat, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::{CGContext, CGMutablePath, CGPath};
use objc2_core_text::{CTFont, CTLine, CTRun, kCTFontAttributeName};

/// Adds the outlines of `line`'s glyphs, its origin at `origin` in
/// CoreText's y-up text space, to `path`, mapped by `space` (from the text
/// space to the path's). None of `text`'s hidden runs: nothing of them
/// shows.
pub fn add_line_glyphs(
    path: &CGMutablePath,
    text: &AttributedText,
    line: &CTLine,
    origin: CGPoint,
    space: CGAffineTransform,
) {
    let mut glyphs: Vec<u16> = Vec::new();
    let mut positions: Vec<CGPoint> = Vec::new();
    let mut indices: Vec<CFIndex> = Vec::new();
    let has_hidden = text.has_hidden();
    // SAFETY: the line's own run array (of CTRuns), their attribute
    // dictionaries, and buffers of each run's glyph count.
    unsafe {
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                continue;
            };
            let n = run.glyph_count();
            if n <= 0 {
                continue;
            }
            glyphs.resize(n as usize, 0);
            positions.resize(n as usize, CGPoint::default());
            let all = CFRange {
                location: 0,
                length: 0,
            };
            run.glyphs(all, NonNull::new_unchecked(glyphs.as_mut_ptr()));
            run.positions(all, NonNull::new_unchecked(positions.as_mut_ptr()));
            if has_hidden {
                indices.resize(n as usize, 0);
                run.string_indices(all, NonNull::new_unchecked(indices.as_mut_ptr()));
            }
            for (i, (&glyph, p)) in glyphs.iter().zip(&positions).enumerate() {
                if has_hidden && text.hidden_at(indices[i] as u32) {
                    continue;
                }
                // The outline has the font's matrix (a leaning font's shear)
                // applied already: the run's text matrix, the same one, would
                // lean it twice.
                let Some(outline) = font.path_for_glyph(glyph, std::ptr::null()) else {
                    continue;
                };
                let at = concat(
                    CGAffineTransform {
                        a: 1.0,
                        b: 0.0,
                        c: 0.0,
                        d: 1.0,
                        tx: origin.x + p.x,
                        ty: origin.y + p.y,
                    },
                    space,
                );
                CGMutablePath::add_path(Some(path), &at, Some(&outline));
            }
        }
    }
}

/// `a`, then `b`.
fn concat(a: CGAffineTransform, b: CGAffineTransform) -> CGAffineTransform {
    CGAffineTransform {
        a: a.a * b.a + a.b * b.c,
        b: a.a * b.b + a.b * b.d,
        c: a.c * b.a + a.d * b.c,
        d: a.c * b.b + a.d * b.d,
        tx: a.tx * b.a + a.ty * b.c + b.tx,
        ty: a.tx * b.b + a.ty * b.d + b.ty,
    }
}

/// The map from CoreText's y-up text space, its origin at the bottom left
/// of `content` (a box in the view's y-down space), to the view's space.
pub fn text_to_view(content: CGRect) -> CGAffineTransform {
    CGAffineTransform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: -1.0,
        tx: content.origin.x,
        ty: content.origin.y + content.size.height,
    }
}

/// Paints `background` and `gradients` (top first, as
/// `Effects::background_images`) over a box of `size` (the context's y-down
/// space, from its origin) inside `glyphs`, a path in that space. Nothing
/// when the path is empty.
pub fn paint(
    cx: &CGContext,
    glyphs: &CGPath,
    background: Color,
    gradients: &[Gradient],
    size: CGSize,
) {
    if CGPath::is_empty(Some(glyphs)) {
        return;
    }
    let c = Some(cx);
    CGContext::save_g_state(c);
    CGContext::add_path(c, Some(glyphs));
    CGContext::clip(c);
    let bounds = CGRect::new(CGPoint::new(0.0, 0.0), size);
    if !background.is_transparent() {
        CGContext::set_fill_color_with_color(c, Some(&crate::canvas_colors::srgb(background)));
        CGContext::fill_rect(c, bounds);
    }
    // CSS order is top first: the bottom one paints first.
    for gradient in gradients.iter().rev() {
        paint_gradient(cx, gradient, size);
    }
    CGContext::restore_g_state(c);
}

/// Draws `gradient` over the whole clip, laid out over a box of `size`.
fn paint_gradient(cx: &CGContext, gradient: &Gradient, size: CGSize) {
    let c = Some(cx);
    let (w, h) = (size.width.max(1.0), size.height.max(1.0));
    let to_points = |v: f64| Points(v as f32);
    let point = |x: f64, y: f64| Point {
        x: to_points(x),
        y: to_points(y),
    };
    let box_size = Size::new(to_points(w), to_points(h));
    match gradient.kind {
        GradientKind::Radial {
            circle,
            size: extent,
            x,
            y,
        } => {
            let (cx0, cy0) = (x.0 as f64 * w, y.0 as f64 * h);
            let (rx, ry) = radii(circle, extent, cx0, cy0, w, h);
            if rx <= 0.0 || ry <= 0.0 {
                return;
            }
            // How far the rings go: to the farthest corner when repeating.
            let reach = if gradient.repeating {
                (cx0.max(w - cx0) / rx)
                    .hypot(cy0.max(h - cy0) / ry)
                    .max(1.0)
            } else {
                1.0
            };
            let stops = gradient.unrolled_stops(box_size, Percentage(reach as f32));
            // An ellipse: a circle of radius `rx` scaled vertically.
            CGContext::save_g_state(c);
            CGContext::translate_ctm(c, cx0, cy0);
            CGContext::scale_ctm(c, 1.0, ry / rx);
            let shape = GradientShape::Radial {
                start: point(0.0, 0.0),
                start_radius: Points(0.0),
                end: point(0.0, 0.0),
                end_radius: to_points(rx * reach),
            };
            draw(c, shape, stops);
            CGContext::restore_g_state(c);
        }
        GradientKind::Conic { from, x, y } => {
            let stops = gradient.unrolled_stops(box_size, Percentage(1.0));
            // CSS starts up; the canvas from the right.
            let shape = GradientShape::Conic {
                start_angle: Radians(from.0 - std::f32::consts::FRAC_PI_2),
                center: point(x.0 as f64 * w, y.0 as f64 * h),
            };
            draw(c, shape, stops);
        }
        kind => {
            let angle = kind
                .linear_angle(box_size)
                .unwrap_or(nsh_core::geometry::deg(180.0));
            // CSS: the gradient line through the center at `angle` (0 up,
            // clockwise), long enough that corners get the end colors.
            let (s, co) = (angle.0 as f64).sin_cos();
            let len = (w * s).abs() + (h * co).abs();
            let (dx, dy) = (s * len / 2.0, -co * len / 2.0);
            let (mx, my) = (w / 2.0, h / 2.0);
            let stops = gradient.unrolled_stops(box_size, Percentage(1.0));
            let shape = GradientShape::Linear {
                start: point(mx - dx, my - dy),
                end: point(mx + dx, my + dy),
            };
            draw(c, shape, stops);
        }
    }
}

fn draw(c: Option<&CGContext>, shape: GradientShape, stops: Vec<(Color, Percentage)>) {
    let stops = stops.into_iter().map(|(color, at)| (at, color)).collect();
    let paint = Paint::Gradient(Arc::new(CanvasGradient { shape, stops }));
    crate::canvas_colors::draw_gradient(c, &paint);
}

/// A radial gradient's ending shape radii, centered at (`cx`, `cy`) in a
/// `w` × `h` box (CSS `radial-gradient` sizes).
fn radii(
    circle: bool,
    extent: GradientSize,
    cx: CGFloat,
    cy: CGFloat,
    w: CGFloat,
    h: CGFloat,
) -> (CGFloat, CGFloat) {
    let (dx, dy) = match extent {
        GradientSize::ClosestSide => (cx.min(w - cx), cy.min(h - cy)),
        GradientSize::FarthestSide => (cx.max(w - cx), cy.max(h - cy)),
        GradientSize::ClosestCorner => (cx.min(w - cx) * SQRT_2, cy.min(h - cy) * SQRT_2),
        GradientSize::FarthestCorner => (cx.max(w - cx) * SQRT_2, cy.max(h - cy) * SQRT_2),
    };
    if !circle {
        return (dx, dy);
    }
    let r = match extent {
        GradientSize::ClosestSide => dx.min(dy),
        GradientSize::FarthestSide => dx.max(dy),
        _ => (dx / SQRT_2).hypot(dy / SQRT_2),
    };
    (r, r)
}
