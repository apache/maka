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

use nsh_core::{
    Color,
    canvas::{CanvasOp, Paint},
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGColor;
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
