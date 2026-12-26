//! CSS for static transforms, compositor keyframes and the inline values
//! that stay on a view after the animation ends.

use std::fmt::Write as _;

use nsh_core::{Transform, TransformKind};

/// The CSS transform functions of a transform list (`value(i)` overrides
/// entry `i`).
pub(crate) fn css_transform(t: &Transform, value: impl Fn(usize) -> Option<f32>) -> String {
    write_transform(t, value, false)
}

/// The current value of a bound transform. A motion binds both 3D axes
/// even for a plain slide. Leaving rotateX(0deg) or rotateY(0deg) on the
/// view can keep a compositor layer for as long as the view lives.
/// Keyframes keep all steps so a turn through zero still interpolates
/// against the matching axis in the next frame.
pub(crate) fn inline_transform(t: &Transform, value: impl Fn(usize) -> Option<f32>) -> String {
    write_transform(t, value, true)
}

fn write_transform(t: &Transform, value: impl Fn(usize) -> Option<f32>, inline: bool) -> String {
    let mut out = String::new();
    for (i, op) in t.ops().iter().enumerate() {
        let v = value(i).unwrap_or(op.value);
        let _ = match op.kind {
            TransformKind::RotateX | TransformKind::RotateY if inline && v == 0.0 => continue,
            TransformKind::TranslateX => write!(out, "translateX({v}px) "),
            TransformKind::TranslateY => write!(out, "translateY({v}px) "),
            TransformKind::TranslateXFraction => write!(out, "translateX({}%) ", v * 100.0),
            TransformKind::TranslateYFraction => write!(out, "translateY({}%) ", v * 100.0),
            TransformKind::Scale => write!(out, "scale({v}) "),
            TransformKind::ScaleX => write!(out, "scaleX({v}) "),
            TransformKind::ScaleY => write!(out, "scaleY({v}) "),
            TransformKind::Rotate => write!(out, "rotate({v}deg) "),
            TransformKind::RotateX => write!(out, "rotateX({v}deg) "),
            TransformKind::RotateY => write!(out, "rotateY({v}deg) "),
            TransformKind::SkewX => write!(out, "skewX({v}deg) "),
            TransformKind::SkewY => write!(out, "skewY({v}deg) "),
            TransformKind::Perspective => write!(out, "perspective({v}px) "),
        };
    }
    if inline && out.is_empty() && !t.ops().is_empty() {
        // An empty value unbinds the transform and restores the static one.
        // Keep an identity transform and its stacking context instead.
        out.push_str("rotate(0deg)");
    }
    out
}
