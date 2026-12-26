//! The geometry of layer trees the macOS and iOS backends' shader pictures
//! share: where a tree may draw ([`reaches`]), and which backdrop readers
//! one picture can serve ([`cluster`], [`cut`]): a backdrop is a picture
//! of the window's root, and readers near each other that leave nothing out
//! where another reads are cut out of one picture of their union instead
//! of each taking one.

use objc2::rc::Retained;
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_quartz_core::CALayer;

use crate::layer_picture::casts_unseen;

/// The most layers [`reaches`] looks through before it takes a tree as
/// reaching the area (a whole page that moved).
pub const REACH_LAYERS: u32 = 256;

/// Whether what `layer`'s tree draws may meet `area` (in `layer`'s
/// space). A layer that clips holds its tree in its clip ([`clip_rect`]);
/// what overflows one that does not shows (as in CSS), so its sublayers
/// are looked at too. Unsure (a filter, a coordinate that is not finite,
/// more layers than `budget`): yes.
pub fn reaches(layer: &CALayer, area: CGRect, budget: &mut u32) -> bool {
    if !finite(area) || *budget == 0 {
        return true;
    }
    *budget -= 1;
    let Some(drawn) = drawn(layer) else {
        return true;
    };
    if meets(drawn, area) {
        return true;
    }
    let area = match clip_rect(layer) {
        Some(clip) => match intersection(area, clip) {
            Some(area) => area,
            None => return false,
        },
        None => area,
    };
    // SAFETY: a getter; the sublayers are retained while looked at.
    let Some(sublayers) = (unsafe { layer.sublayers() }) else {
        return false;
    };
    sublayers
        .iter()
        .any(|l| reaches(&l, layer.convertRect_toLayer(area, Some(&l)), budget))
}

/// Where `layer` itself draws, in its space: its bounds (the contents and
/// backing store NSH draws into), a shape layer's path with its stroke,
/// and its shadow's reach, unless pictures leave the shadow out
/// ([`casts_unseen`]). `None`: not known (a filter, such as a blur,
/// draws beyond them; a shadow without a path is cast by the content of
/// the whole tree).
pub fn drawn(layer: &CALayer) -> Option<CGRect> {
    use objc2_core_graphics::CGPath;
    if layer.filters().is_some_and(|f| f.count() > 0) {
        return None;
    }
    let bounds = layer.bounds();
    let shape = layer
        .downcast_ref::<objc2_quartz_core::CAShapeLayer>()
        .and_then(|s| {
            let path = s.path()?;
            // A miter reaches `miterLimit` half widths out.
            let stroke = s.lineWidth() * s.miterLimit().max(1.0) / 2.0;
            Some(grow(CGPath::bounding_box(Some(&*path)), stroke))
        });
    let own = shape.map_or(bounds, |s| union(bounds, s));
    if layer.shadowOpacity() <= 0.0 || casts_unseen(layer) {
        return Some(own);
    }
    let path = layer.shadowPath()?;
    let cast = CGPath::bounding_box(Some(&*path));
    let offset = layer.shadowOffset();
    let cast = CGRect::new(
        CGPoint::new(cast.origin.x + offset.width, cast.origin.y + offset.height),
        cast.size,
    );
    Some(union(own, grow(cast, shadow_reach(layer.shadowRadius()))))
}

/// How far beyond its path a shadow of `radius` may draw: Core Animation
/// blurs it over about twice the radius; this keeps a margin past that.
pub fn shadow_reach(radius: CGFloat) -> CGFloat {
    4.0 * radius.max(0.0) + 2.0
}

/// Where `layer` clips its tree (its sublayers and contents), in its
/// space: its bounds with `masksToBounds`, its mask's frame (a shadow
/// caster's mask reaches beyond the box), or both; `None`: it does not
/// clip.
pub fn clip_rect(layer: &CALayer) -> Option<CGRect> {
    let mask = layer.mask().map(|m| m.frame());
    if !layer.masksToBounds() {
        return mask;
    }
    let bounds = layer.bounds();
    Some(match mask {
        Some(mask) => intersection(bounds, mask)
            .unwrap_or_else(|| CGRect::new(bounds.origin, CGSize::new(0.0, 0.0))),
        None => bounds,
    })
}

/// Whether `a` and `b` are the same layer.
pub fn same(a: &CALayer, b: &CALayer) -> bool {
    std::ptr::eq(a, b)
}

/// `r` grown by `by` on each side.
pub fn grow(r: CGRect, by: CGFloat) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x - by, r.origin.y - by),
        CGSize::new(r.size.width + 2.0 * by, r.size.height + 2.0 * by),
    )
}

/// Whether `r`'s coordinates are all finite (a transform that flattens a
/// layer makes conversions through it infinite or NaN).
pub fn finite(r: CGRect) -> bool {
    [r.origin.x, r.origin.y, r.size.width, r.size.height]
        .iter()
        .all(|v| v.is_finite())
}

/// `r` as `(x0, y0, x1, y1)`, with a negative size taken from the other
/// side, as Core Graphics does.
pub fn span(r: CGRect) -> (CGFloat, CGFloat, CGFloat, CGFloat) {
    let (x0, x1) = (r.origin.x, r.origin.x + r.size.width);
    let (y0, y1) = (r.origin.y, r.origin.y + r.size.height);
    (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

/// Where `a` and `b` overlap; `None`: they do not (touching edges do not).
pub fn intersection(a: CGRect, b: CGRect) -> Option<CGRect> {
    let (a, b) = (span(a), span(b));
    let (x0, y0, x1, y1) = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (x1 > x0 && y1 > y0).then(|| CGRect::new(CGPoint::new(x0, y0), CGSize::new(x1 - x0, y1 - y0)))
}

/// Whether `a` and `b` overlap; yes when either is not finite.
pub fn meets(a: CGRect, b: CGRect) -> bool {
    !finite(a) || !finite(b) || intersection(a, b).is_some()
}

/// The smallest rectangle holding `a` and `b`.
pub fn union(a: CGRect, b: CGRect) -> CGRect {
    let (a, b) = (span(a), span(b));
    let (x0, y0, x1, y1) = (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
    CGRect::new(CGPoint::new(x0, y0), CGSize::new(x1 - x0, y1 - y0))
}

/// A picture shared by readers covers at most this many times the pixels
/// of the backdrops cut out of it: `renderInContext:` costs about as much
/// as the pixels it draws, so readers far apart are pictured on their own.
pub const SHARE_SLACK: f64 = 2.0;

/// A picture of `areas`' union at `scale`, which each area (with its
/// picture's pixels) is cut out of: the union, where each area starts in
/// it in pixels, and its pixels. `None` unless every area starts on a
/// whole pixel of it, where its own picture's pixels would be the same.
pub type Cut = (CGRect, Vec<(usize, usize)>, (usize, usize));

/// [`Cut`] of `areas` at `scale`.
pub fn cut(areas: &[(CGRect, (usize, usize))], scale: CGFloat) -> Option<Cut> {
    let union = areas.iter().map(|a| a.0).reduce(union)?;
    // Every area lies inside the union, so the sign check only guards float noise.
    let whole = |v: CGFloat| (v - v.round()).abs() < 1e-3 && v > -1e-3;
    let at = areas
        .iter()
        .map(|(area, _)| {
            let x = (area.origin.x - union.origin.x) * scale;
            let y = (area.origin.y - union.origin.y) * scale;
            (whole(x) && whole(y)).then(|| (x.round() as usize, y.round() as usize))
        })
        .collect::<Option<Vec<_>>>()?;
    let size = at
        .iter()
        .zip(areas)
        .fold((0, 0), |(w, h), (&(x, y), &(_, (pw, ph)))| {
            (w.max(x + pw), h.max(y + ph))
        });
    Some((union, at, size))
}

/// Whether a shared picture of `size` pixels stays within [`SHARE_SLACK`]
/// times the pixels of `areas`.
pub fn fits_slack(areas: &[(CGRect, (usize, usize))], size: (usize, usize)) -> bool {
    let own: f64 = areas
        .iter()
        .map(|&(_, (w, h))| (w as f64) * (h as f64))
        .sum();
    (size.0 as f64) * (size.1 as f64) <= SHARE_SLACK * own
}

/// Groups readers' areas (in one root's points, each with its picture's
/// pixels at `scale`) into the sets one picture can serve ([`cut`]),
/// whose union covers at most [`SHARE_SLACK`] times their pixels. Greedy,
/// in order; only sets of two or more, as indices into `areas`.
pub fn cluster(areas: &[(CGRect, (usize, usize))], scale: CGFloat) -> Vec<Vec<usize>> {
    struct Set {
        members: Vec<usize>,
        x: CGFloat,
        y: CGFloat,
        w: usize,
        h: usize,
        own: f64,
    }
    let whole = |v: CGFloat| (v - v.round()).abs() < 1e-3;
    let mut sets: Vec<Set> = Vec::new();
    for (i, &(rect, (pw, ph))) in areas.iter().enumerate() {
        let px = (pw as f64) * (ph as f64);
        let joined = sets.iter_mut().any(|set| {
            let dx = (rect.origin.x - set.x) * scale;
            let dy = (rect.origin.y - set.y) * scale;
            if !whole(dx) || !whole(dy) {
                return false;
            }
            let (nx, nw) = if dx < 0.0 {
                (rect.origin.x, (set.w + (-dx).round() as usize).max(pw))
            } else {
                (set.x, set.w.max(dx.round() as usize + pw))
            };
            let (ny, nh) = if dy < 0.0 {
                (rect.origin.y, (set.h + (-dy).round() as usize).max(ph))
            } else {
                (set.y, set.h.max(dy.round() as usize + ph))
            };
            let nown = set.own + px;
            if (nw as f64) * (nh as f64) > SHARE_SLACK * nown {
                return false;
            }
            set.x = nx;
            set.y = ny;
            set.w = nw;
            set.h = nh;
            set.own = nown;
            set.members.push(i);
            true
        });
        if !joined {
            sets.push(Set {
                members: vec![i],
                x: rect.origin.x,
                y: rect.origin.y,
                w: pw,
                h: ph,
                own: px,
            });
        }
    }
    sets.into_iter()
        .filter(|set| set.members.len() > 1)
        .map(|set| set.members)
        .collect()
}

/// Whether `layer` is one of `list`.
pub fn listed(list: &[Retained<CALayer>], layer: &CALayer) -> bool {
    list.iter().any(|l| same(l, layer))
}

/// Keeps the backdrop readers among `members` (each its area in `root`'s
/// points and the layers its picture leaves out) that one picture
/// leaving out all their left-out layers gives the pixels of their own:
/// none of the layers only the others leave out reaches a reader's area
/// ([`reaches`]; unsure: it does). A reader that fails takes its own
/// picture, and the others are checked again without it. The layers to
/// leave out of the shared picture.
pub fn keep_shareable<T>(
    members: &mut Vec<T>,
    root: &CALayer,
    reader: impl Fn(&T) -> (CGRect, &[Retained<CALayer>]),
) -> Vec<Retained<CALayer>> {
    let mut hide: Vec<Retained<CALayer>> = Vec::new();
    loop {
        hide.clear();
        for m in members.iter() {
            for l in reader(m).1 {
                if !l.isHidden() && !listed(&hide, l) {
                    hide.push(l.clone());
                }
            }
        }
        let before = members.len();
        members.retain(|m| {
            let (area, over) = reader(m);
            hide.iter().filter(|l| !listed(over, l)).all(|l| {
                let mut budget = REACH_LAYERS;
                !reaches(l, root.convertRect_toLayer(area, Some(l)), &mut budget)
            })
        });
        if members.len() == before || members.len() < 2 {
            return hide;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_cluster_by_whole_pixels_and_nearness() {
        let rect = |x, y, w, h| CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
        // Side by side, then one far below them, then one half a pixel off.
        let areas = [
            (rect(0.0, 0.0, 40.0, 30.0), (80, 60)),
            (rect(50.0, 0.0, 40.0, 30.0), (80, 60)),
            (rect(0.0, 500.0, 40.0, 30.0), (80, 60)),
            (rect(100.25, 0.0, 40.0, 30.0), (80, 60)),
            (rect(0.0, 520.0, 40.0, 30.0), (80, 60)),
        ];
        assert_eq!(cluster(&areas, 2.0), [vec![0, 1], vec![2, 4]]);
        // At 4 pixels a point the quarter point is a whole pixel.
        let fine: Vec<_> = areas
            .iter()
            .map(|&(r, (w, h))| (r, (w * 2, h * 2)))
            .collect();
        assert_eq!(cluster(&fine, 4.0), [vec![0, 1, 3], vec![2, 4]]);
        // Right-to-left order still shifts the union origin and keeps exact cuts.
        let reversed = [
            (rect(50.0, 20.0, 40.0, 30.0), (80, 60)),
            (rect(0.0, 0.0, 40.0, 30.0), (80, 60)),
        ];
        assert_eq!(cluster(&reversed, 2.0), [vec![0, 1]]);
        let (_, at, size) = cut(&reversed, 2.0).unwrap();
        assert_eq!((at, size), (vec![(100, 40), (0, 0)], (180, 100)));
        assert!(!fits_slack(
            &[(rect(0.0, 0.0, 10.0, 10.0), (10, 10))],
            (15, 14)
        ));
        assert!(fits_slack(
            &[(rect(0.0, 0.0, 10.0, 10.0), (10, 10))],
            (10, 20)
        ));
    }

    #[test]
    fn keep_shareable_ignores_already_hidden_layers() {
        let rect = |x, y, w, h| CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
        let root = CALayer::new();
        root.setFrame(rect(0.0, 0.0, 200.0, 100.0));
        let a = CALayer::new();
        a.setFrame(rect(0.0, 0.0, 40.0, 40.0));
        let b = CALayer::new();
        b.setFrame(rect(60.0, 0.0, 40.0, 40.0));
        let hidden_overlay = CALayer::new();
        hidden_overlay.setFrame(rect(0.0, 0.0, 200.0, 100.0));
        hidden_overlay.setHidden(true);
        root.addSublayer(&a);
        root.addSublayer(&b);
        root.addSublayer(&hidden_overlay);

        let mut members = vec![
            (a.frame(), vec![a.clone()]),
            (b.frame(), vec![b.clone(), hidden_overlay.clone()]),
        ];
        let hide = keep_shareable(&mut members, &root, |(area, over)| (*area, &over[..]));
        assert_eq!(members.len(), 2);
        assert!(!listed(&hide, &hidden_overlay));
    }

    #[test]
    fn a_shadow_pictures_leave_out_reaches_no_further_than_its_box() {
        let layer = CALayer::new();
        let bounds = CGRect::new(CGPoint::ZERO, CGSize::new(40.0, 20.0));
        layer.setFrame(bounds);
        // SAFETY: no transform.
        let path = unsafe { objc2_core_graphics::CGPath::with_rect(bounds, std::ptr::null()) };
        layer.setShadowPath(Some(&path));
        layer.setShadowOpacity(1.0);
        layer.setShadowRadius(12.0);
        assert_eq!(drawn(&layer), Some(bounds));
        // One that draws casts its shadow in pictures too.
        layer.setBorderWidth(1.0);
        assert!(drawn(&layer).unwrap().size.height > 100.0);
    }

    #[test]
    fn readers_within_each_others_shadows_share_a_picture() {
        let root = CALayer::new();
        let area = |y| CGRect::new(CGPoint::new(0.0, y), CGSize::new(40.0, 20.0));
        let reader = |y, border| {
            let layer = CALayer::new();
            layer.setFrame(area(y));
            let shadow = CALayer::new();
            shadow.setFrame(layer.bounds());
            // SAFETY: no transform.
            let path = unsafe {
                objc2_core_graphics::CGPath::with_rect(shadow.bounds(), std::ptr::null())
            };
            shadow.setShadowPath(Some(&path));
            shadow.setShadowOpacity(1.0);
            shadow.setShadowRadius(12.0);
            shadow.setBorderWidth(border);
            layer.addSublayer(&shadow);
            root.addSublayer(&layer);
            (area(y), [layer])
        };
        let mut lone = vec![reader(0.0, 0.0), reader(30.0, 0.0)];
        keep_shareable(&mut lone, &root, |(area, own)| (*area, &own[..]));
        assert_eq!(lone.len(), 2);
        // Shadows pictures do hold: each reader is on its own.
        let mut drawn = vec![reader(0.0, 1.0), reader(30.0, 1.0)];
        keep_shareable(&mut drawn, &root, |(area, own)| (*area, &own[..]));
        assert!(drawn.len() < 2);
    }
}
