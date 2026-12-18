//! Which part of a box each side of a border whose sides differ draws in.
//!
//! The macOS and iOS backends fill such a border as one ring per color and
//! mask each to its sides' parts. A part is where the distance to its side,
//! in that side's border widths, is less than to any other side. Adjacent
//! parts meet on the line from the outer corner through the inner one (as
//! CSS joins differing borders), which runs on into the box until it meets
//! another: a rounded corner's ring lies whole in the two parts beside it,
//! however far its arc bends inward. A side without width has no part, so
//! its neighbours take the whole arc.

use objc2_core_foundation::{CFRetained, CGFloat};
use objc2_core_graphics::CGMutablePath;

/// The parts of a `w` x `h` box that `sides` of borders `widths` (top,
/// right, bottom, left) draw in, as a mask's path.
pub fn parts_path(
    w: CGFloat,
    h: CGFloat,
    widths: [CGFloat; 4],
    sides: impl Iterator<Item = usize>,
) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    let p = Some(&*path);
    let m = std::ptr::null();
    for side in sides {
        let part = side_part(w, h, widths, side);
        let Some((&(x, y), rest)) = part.points().split_first() else {
            continue;
        };
        // SAFETY: a valid mutable path and a null transform.
        unsafe {
            CGMutablePath::move_to_point(p, m, x, y);
            for &(x, y) in rest {
                CGMutablePath::add_line_to_point(p, m, x, y);
            }
            CGMutablePath::close_subpath(p);
        }
    }
    path
}

/// A convex part of a box, clockwise from the outer edge (`points`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    buf: [(f64, f64); 8],
    len: usize,
}

impl Part {
    /// The corners of the part; fewer than three when it is empty.
    pub fn points(&self) -> &[(f64, f64)] {
        &self.buf[..self.len]
    }

    /// Whether `(x, y)` is in the part (on its edge included).
    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        let p = self.points();
        if p.len() < 3 {
            return false;
        }
        // Clockwise in a y-down frame: each edge has the part on its right.
        (0..p.len()).all(|i| {
            let (ax, ay) = p[i];
            let (bx, by) = p[(i + 1) % p.len()];
            (bx - ax) * (y - ay) - (by - ay) * (x - ax) >= -1e-9
        })
    }
}

/// Side `side`'s part (`0` top, `1` right, `2` bottom, `3` left) of a
/// `w` x `h` box with border `widths` (top, right, bottom, left).
pub fn side_part(w: f64, h: f64, widths: [f64; 4], side: usize) -> Part {
    let mut part = Part {
        buf: [(0.0, 0.0); 8],
        len: 4,
    };
    part.buf[..4].copy_from_slice(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
    let wi = widths[side];
    if wi <= 0.0 {
        part.len = 0;
        return part;
    }
    // The distance to each side: dx * x + dy * y + dc.
    let distance = |s: usize| match s {
        0 => (0.0, 1.0, 0.0),
        1 => (-1.0, 0.0, w),
        2 => (0.0, -1.0, h),
        _ => (1.0, 0.0, 0.0),
    };
    let (ix, iy, ic) = distance(side);
    for (k, &wk) in widths.iter().enumerate() {
        if k == side || part.len == 0 {
            continue;
        }
        let (kx, ky, kc) = distance(k);
        // distance(side) * wk <= distance(k) * wi; always true for a side
        // `k` without width.
        part = clip(
            &part,
            ix * wk - kx * wi,
            iy * wk - ky * wi,
            ic * wk - kc * wi,
        );
    }
    if part.len < 3 {
        part.len = 0;
    }
    part
}

/// The widths [`side_part`] splits a dashed or dotted border by. Such a
/// border strokes each side's line all around the box and only masks it, so
/// a side without width keeps a part of its own (its line drawn nowhere),
/// which hides its neighbours' dashes along its edge.
pub fn pattern_widths(widths: [f64; 4]) -> [f64; 4] {
    let widest = widths.iter().fold(0.0_f64, |m, &w| m.max(w));
    widths.map(|w| if w > 0.0 { w } else { widest })
}

/// `part` where `a * x + b * y + c <= 0`.
fn clip(part: &Part, a: f64, b: f64, c: f64) -> Part {
    let mut out = Part::default();
    let p = part.points();
    let mut push = |pt: (f64, f64)| {
        if out.len < out.buf.len() {
            out.buf[out.len] = pt;
            out.len += 1;
        }
    };
    for i in 0..p.len() {
        let (px, py) = p[i];
        let (qx, qy) = p[(i + 1) % p.len()];
        let fp = a * px + b * py + c;
        let fq = a * qx + b * qy + c;
        if fp <= 0.0 {
            push((px, py));
        }
        if (fp < 0.0 && fq > 0.0) || (fp > 0.0 && fq < 0.0) {
            let s = fp / (fp - fq);
            push((px + (qx - px) * s, py + (qy - py) * s));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The middle of the ring of the top left corner of radius `r`, between
    /// the outer circle and the inner ellipse (`r - left` by `r - top`).
    fn arc_middle(r: f64, top: f64, left: f64) -> (f64, f64) {
        let a = std::f64::consts::FRAC_PI_4;
        let outer = (r - r * a.cos(), r - r * a.sin());
        let inner = (r - (r - left) * a.cos(), r - (r - top) * a.sin());
        ((outer.0 + inner.0) / 2.0, (outer.1 + inner.1) / 2.0)
    }

    fn owner(w: f64, h: f64, widths: [f64; 4], pt: (f64, f64)) -> Vec<usize> {
        (0..4)
            .filter(|&s| side_part(w, h, widths, s).contains(pt))
            .collect()
    }

    #[test]
    fn the_parts_meet_on_the_lines_through_the_inner_corners() {
        // A 1pt top, left and right with rounded top corners of 16: the
        // middle of each arc is on its corner's diagonal, the top's and the
        // side's edge; just above it is the top's, just below the side's.
        let widths = [1.0, 1.0, 0.0, 1.0];
        let (x, y) = arc_middle(16.0, 1.0, 1.0);
        assert_eq!(owner(200.0, 120.0, widths, (x + 0.2, y - 0.2)), [0]);
        assert_eq!(owner(200.0, 120.0, widths, (x - 0.2, y + 0.2)), [3]);
        assert_eq!(owner(200.0, 120.0, widths, (200.0 - x + 0.2, y + 0.2)), [1]);
        // A wide top takes more of its corners: the split runs from the
        // corner through the inner corner (10, 40).
        let widths = [40.0, 10.0, 10.0, 10.0];
        assert_eq!(owner(200.0, 100.0, widths, (9.0, 40.0)), [3]);
        assert_eq!(owner(200.0, 100.0, widths, (11.0, 40.0)), [0]);
    }

    #[test]
    fn a_side_without_width_has_no_part() {
        let widths = [3.0, 3.0, 3.0, 0.0];
        assert!(side_part(200.0, 120.0, widths, 3).points().is_empty());
        // Its corners' arcs are the top's and the bottom's, to the edge.
        assert_eq!(owner(200.0, 120.0, widths, (0.5, 20.0)), [0]);
        assert_eq!(owner(200.0, 120.0, widths, (0.5, 100.0)), [2]);
        let (x, y) = arc_middle(24.0, 3.0, 0.0);
        assert_eq!(owner(200.0, 120.0, widths, (x, y)), [0]);
    }

    #[test]
    fn the_parts_cover_the_box_once() {
        for widths in [
            [1.0, 1.0, 0.0, 1.0],
            [10.0, 1.0, 10.0, 1.0],
            [6.0, 2.0, 4.0, 8.0],
            [3.0, 0.0, 0.0, 0.0],
        ] {
            for i in 0..40 {
                for j in 0..20 {
                    let pt = (i as f64 * 5.0 + 1.3, j as f64 * 5.0 + 1.7);
                    let owners = owner(200.0, 100.0, widths, pt);
                    assert_eq!(owners.len(), 1, "{widths:?} {pt:?}: {owners:?}");
                }
            }
        }
    }

    #[test]
    fn patterns_keep_a_part_for_sides_without_width() {
        // A dashed top only: the top's line is masked off the other edges.
        let widths = pattern_widths([2.0, 0.0, 0.0, 0.0]);
        assert_eq!(widths, [2.0; 4]);
        assert_eq!(owner(200.0, 40.0, widths, (100.0, 39.0)), [2]);
        assert_eq!(owner(200.0, 40.0, widths, (100.0, 1.0)), [0]);
    }
}
