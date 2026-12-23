//! The Core Graphics colors of a macOS or iOS canvas's drawing, made once
//! when the drawing is set.
//!
//! An animated canvas replays its drawing on every frame, and each fill,
//! stroke, text and shadow sets a color: making a `CGColor` for each would
//! allocate one per operation per frame, while a drawing names few distinct
//! colors. [`DrawingColors`] makes each color the drawing names once, and
//! replays hand out the same objects (Core Graphics colors are immutable
//! and thread-safe). Colors read from animated slots change from frame to
//! frame and are made when drawn.

use std::f64::consts::TAU;

use nsh_core::{
    Color,
    canvas::{CanvasGradient, CanvasOp, GradientShape, Paint},
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint};
use objc2_core_graphics::{
    CGColor, CGContext, CGGradient, CGGradientDrawingOptions, CGMutablePath,
};
use rustc_hash::FxHashMap;

/// The colors a drawing names, by value.
#[derive(Default)]
pub struct DrawingColors {
    colors: FxHashMap<u32, CFRetained<CGColor>>,
}

impl DrawingColors {
    /// The colors `ops` name: fill, stroke and shadow colors.
    pub fn new(ops: &[CanvasOp]) -> Self {
        let mut colors = FxHashMap::default();
        for op in ops {
            let color = match op {
                CanvasOp::FillStyle(Paint::Color(c))
                | CanvasOp::StrokeStyle(Paint::Color(c))
                | CanvasOp::ShadowColor(c) => *c,
                _ => continue,
            };
            colors.entry(color.0).or_insert_with(|| srgb(color));
        }
        // A canvas's state starts with black fills and strokes.
        colors
            .entry(Color::BLACK.0)
            .or_insert_with(|| srgb(Color::BLACK));
        Self { colors }
    }

    /// `color`, when the drawing names it.
    pub fn get(&self, color: Color) -> Option<CFRetained<CGColor>> {
        self.colors.get(&color.0).cloned()
    }

    /// How many colors it holds.
    pub fn len(&self) -> usize {
        self.colors.len()
    }

    /// Whether it holds no color.
    pub fn is_empty(&self) -> bool {
        self.colors.is_empty()
    }
}

/// `color` in sRGB.
pub fn srgb(color: Color) -> CFRetained<CGColor> {
    let (r, g, b, a) = color.to_f64();
    CGColor::new_srgb(r, g, b, a)
}

/// Draws a gradient paint over the clip (in user space).
pub fn draw_gradient(c: Option<&CGContext>, paint: &Paint) {
    let Paint::Gradient(g) = paint else { return };
    if g.stops.is_empty() {
        return;
    }
    let options = CGGradientDrawingOptions::DrawsBeforeStartLocation
        | CGGradientDrawingOptions::DrawsAfterEndLocation;
    match g.shape {
        GradientShape::Linear { start, end } => {
            let [x0, y0, x1, y1] = [start.x, start.y, end.x, end.y].map(|v| v.0);
            let Some(gradient) = cg_gradient(g) else {
                return;
            };
            CGContext::draw_linear_gradient(
                c,
                Some(&gradient),
                CGPoint::new(x0 as f64, y0 as f64),
                CGPoint::new(x1 as f64, y1 as f64),
                options,
            );
        }
        GradientShape::Radial {
            start,
            start_radius,
            end,
            end_radius,
        } => {
            let [x0, y0, r0, x1, y1, r1] =
                [start.x, start.y, start_radius, end.x, end.y, end_radius].map(|v| v.0);
            let Some(gradient) = cg_gradient(g) else {
                return;
            };
            CGContext::draw_radial_gradient(
                c,
                Some(&gradient),
                CGPoint::new(x0 as f64, y0 as f64),
                r0 as f64,
                CGPoint::new(x1 as f64, y1 as f64),
                r1 as f64,
                options,
            );
        }
        GradientShape::Conic {
            start_angle,
            center,
        } => conic(
            c,
            g,
            start_angle.0 as f64,
            center.x.0 as f64,
            center.y.0 as f64,
        ),
    }
}

/// The gradient's stops as a CoreGraphics gradient (sRGB).
fn cg_gradient(g: &CanvasGradient) -> Option<CFRetained<CGGradient>> {
    let space = objc2_core_graphics::CGColorSpace::new_device_rgb()?;
    let mut components = Vec::with_capacity(g.stops.len() * 4);
    let mut locations = Vec::with_capacity(g.stops.len());
    for (offset, color) in &g.stops {
        let (r, gr, b, a) = color.to_f64();
        components.extend_from_slice(&[r, gr, b, a]);
        locations.push(offset.0 as CGFloat);
    }
    // SAFETY: four components per location, both arrays live for the call.
    unsafe {
        CGGradient::with_color_components(
            Some(&space),
            components.as_ptr(),
            locations.as_ptr(),
            locations.len(),
        )
    }
}

/// The gradient's color at `t` (0..1).
fn stop_color(g: &CanvasGradient, t: f32) -> Color {
    let stops = &g.stops;
    if t <= stops[0].0.0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let ((o0, c0), (o1, c1)) = (w[0], w[1]);
        let (o0, o1) = (o0.0, o1.0);
        if t <= o1 {
            let f = if o1 > o0 { (t - o0) / (o1 - o0) } else { 1.0 };
            return lerp(c0, c1, f);
        }
    }
    stops[stops.len() - 1].1
}

fn lerp(a: Color, b: Color, t: f32) -> Color {
    let mut out = 0u32;
    for shift in [24, 16, 8, 0] {
        let (x, y) = (
            ((a.0 >> shift) & 0xff) as f32,
            ((b.0 >> shift) & 0xff) as f32,
        );
        out |= ((x + (y - x) * t).round() as u32 & 0xff) << shift;
    }
    Color(out)
}

/// A conic gradient as thin wedges around `(x, y)`, over the clip
fn conic(c: Option<&CGContext>, g: &CanvasGradient, angle: f64, x: f64, y: f64) {
    const WEDGES: usize = 360;
    // Far enough to cover any clip.
    let r = 1e5;
    for i in 0..WEDGES {
        let t0 = i as f64 / WEDGES as f64;
        let t1 = (i + 1) as f64 / WEDGES as f64;
        let color = stop_color(g, ((t0 + t1) / 2.0) as f32);
        let p = CGMutablePath::new();
        // SAFETY: a valid path; a null transform is the identity.
        unsafe {
            CGMutablePath::move_to_point(Some(&p), std::ptr::null(), x, y);
            // Slightly overlapping wedges hide antialiasing seams.
            CGMutablePath::add_arc(
                Some(&p),
                std::ptr::null(),
                x,
                y,
                r,
                angle + t0 * TAU,
                angle + t1 * TAU + 0.002,
                false,
            );
            CGMutablePath::close_subpath(Some(&p));
            CGContext::add_path(c, Some(&p));
        }
        CGContext::set_fill_color_with_color(c, Some(&srgb(color)));
        CGContext::fill_path(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_color_a_drawing_names_is_made_once() {
        let (red, blue) = (Color(0xff00_00ff), Color(0x0000_ff80));
        let mut ops = Vec::new();
        for _ in 0..1000 {
            ops.push(CanvasOp::FillStyle(Paint::Color(red)));
            ops.push(CanvasOp::StrokeStyle(Paint::Color(blue)));
            ops.push(CanvasOp::ShadowColor(red));
            ops.push(CanvasOp::Save);
        }
        let colors = DrawingColors::new(&ops);
        assert_eq!(colors.len(), 3, "red, blue and the initial black");
        let a = colors.get(red).unwrap();
        let b = colors.get(red).unwrap();
        assert!(std::ptr::eq::<CGColor>(&*a, &*b), "the same object");
        assert!(CGColor::equal_to_color(Some(&a), Some(&srgb(red))));
        assert!(colors.get(Color(0x00ff_00ff)).is_none());
    }
}
