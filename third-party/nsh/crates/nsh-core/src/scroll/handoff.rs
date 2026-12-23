//! A drag handed from a scroll view to the one around it along the same
//! axis, for backends whose toolkit keeps a drag on the inner scroll view
//! (iOS: UIKit hands nested drags over only for zoomable scroll views).
//!
//! The inner scroll view moves while it can; a drag that starts at its
//! edge, or reaches it, moves the outer one by the rest. Turning back moves
//! the outer one back to where it was when the drag began first, then the
//! inner one again. Without room in the outer one that way the inner one
//! keeps the drag (and rubber-bands as it would alone). The backend
//! applies the offsets [`Handoff::moved`] returns, and on release glides the
//! outer one to [`Handoff::release`]'s target, which snaps and pages as the
//! outer view's own fling would ([`crate::ScrollBehavior::snap_target`]).
//!
//! Offsets are each view's own along its axis, and so are the finger's
//! movements: `inner_by` and `outer_by` are the same movement of the finger
//! as each view moves its content (positive: the offset grows). A view
//! mirrored against the other has them opposite.

use crate::{Points, ScrollBehavior};

/// Offsets closer than this are the same (points).
const EPSILON: f32 = 0.01;

/// Where a scroll view's offset can go along its axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    min: f32,
    max: f32,
}

impl Range {
    /// From `min` to `max`, or only `min` when `max` is below it (content
    /// shorter than the viewport).
    pub fn new(min: Points, max: Points) -> Self {
        Self {
            min: min.0,
            max: max.0.max(min.0),
        }
    }

    /// `at`, within the range.
    pub fn clamp(self, at: Points) -> Points {
        Points(self.limit(at.0))
    }

    fn limit(self, at: f32) -> f32 {
        at.clamp(self.min, self.max)
    }

    /// Whether an offset at `at` can still move by `by`'s sign.
    fn room(self, at: f32, by: f32) -> bool {
        (by > 0.0 && at < self.max - EPSILON) || (by < 0.0 && at > self.min + EPSILON)
    }
}

/// One drag of an inner scroll view with an outer one around it.
#[derive(Debug, Clone, PartialEq)]
pub struct Handoff {
    /// The outer view's offset when the drag began.
    anchor: f32,
    /// The inner view's offset after the last move.
    inner_at: f32,
    /// The inner view's edge it is held at while the outer one moves, and
    /// where the outer one was left: the toolkit may move it too (UIKit
    /// passes an inner view's rubber band on), and these offsets win.
    held: Option<(f32, f32)>,
    /// Whether the outer view moved during this drag.
    moved_outer: bool,
}

/// What a move leaves: the offsets to apply.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moved {
    pub inner: Points,
    pub outer: Points,
    /// The outer view moved for the first time in this drag.
    pub outer_began: bool,
}

impl Handoff {
    /// A drag began with the inner view at `inner_at` and the outer one at
    /// `outer_at`.
    pub fn new(inner_at: Points, outer_at: Points) -> Self {
        Self {
            anchor: outer_at.0,
            inner_at: inner_at.0,
            held: None,
            moved_outer: false,
        }
    }

    /// Whether the outer view moved during this drag.
    pub fn moved_outer(&self) -> bool {
        self.moved_outer
    }

    /// Whether the outer view holds the drag: the inner one stays at its
    /// edge (and glides nowhere when the finger lifts).
    pub fn holds_outer(&self) -> bool {
        self.held.is_some()
    }

    /// The finger moved by `inner_by` / `outer_by` (see the module docs).
    /// `inner_now` is where the toolkit moved the inner view for it (from
    /// the previous move's offset, perhaps rubber-banded); `outer_at` where
    /// the outer view is (while the outer view holds the drag, where it was
    /// left counts instead). Returns the offsets to apply instead, or `None`
    /// to leave the toolkit's move as it is.
    pub fn moved(
        &mut self,
        inner_now: Points,
        inner_by: Points,
        outer_by: Points,
        inner: Range,
        outer_at: Points,
        outer: Range,
    ) -> Option<Moved> {
        let result = self.step(inner_by.0, outer_by.0, inner, outer_at.0, outer);
        self.inner_at = result.map_or(inner_now.0, |(inner, _)| inner);
        let (inner, outer) = result?;
        let began = !self.moved_outer && (outer - self.anchor).abs() > EPSILON;
        self.moved_outer |= began;
        Some(Moved {
            inner: Points(inner),
            outer: Points(outer),
            outer_began: began,
        })
    }

    /// [`Self::moved`]'s offsets of the inner and the outer view, in points.
    fn step(
        &mut self,
        inner_by: f32,
        outer_by: f32,
        inner: Range,
        outer_at: f32,
        outer: Range,
    ) -> Option<(f32, f32)> {
        if let Some((edge, outer_at)) = self.held {
            let shift = outer_at - self.anchor;
            let to = outer_at + outer_by;
            if (to - self.anchor) * shift > 0.0 {
                let to = outer.limit(to);
                self.held = Some((edge, to));
                return Some((edge, to));
            }
            // Back past where the outer view began: the rest moves the
            // inner one away from its edge.
            self.held = None;
            let rest = if outer_by.abs() > EPSILON {
                (to - self.anchor) * inner_by / outer_by
            } else {
                0.0
            };
            return Some((inner.limit(edge + rest), self.anchor));
        }
        // Past an edge already (still rubber-banding from a fling when the
        // drag began, or held there with no room around), all of a move
        // further out is past it; a move back in is the toolkit's.
        let from = self.inner_at;
        let to = from + inner_by;
        let (edge, past) = if inner_by > 0.0 && to > inner.max {
            (inner.max, to - inner.max.max(from))
        } else if inner_by < 0.0 && to < inner.min {
            (inner.min, to - inner.min.min(from))
        } else {
            return None;
        };
        // The share of the inner view's movement that the outer view moves
        // by (opposite when one is mirrored against the other).
        let outer_part = if inner_by.abs() > EPSILON {
            past * outer_by / inner_by
        } else {
            0.0
        };
        if !outer.room(outer_at, outer_part) {
            return None;
        }
        let to = outer.limit(outer_at + outer_part);
        self.held = Some((edge, to));
        Some((edge, to))
    }

    /// Where the outer view glides when the finger lifts, the outer view at
    /// `outer_at` in `outer` moving at `velocity` (points per ms, along its
    /// offset): its snap point or page for `behavior`, else where its glide
    /// would stop. `viewport` and `content` are its sizes along its axis.
    pub fn release(
        &self,
        outer_at: Points,
        velocity: f32,
        outer: Range,
        behavior: &ScrollBehavior,
        viewport: Points,
        content: Points,
    ) -> Points {
        let projected = super::projected(outer_at, velocity, super::rate(behavior));
        let target = behavior
            .snap_target(outer_at, projected, velocity, viewport, content)
            .unwrap_or(projected);
        outer.clamp(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INNER: Range = Range {
        min: 0.0,
        max: 400.0,
    };
    const OUTER: Range = Range {
        min: 0.0,
        max: 800.0,
    };

    fn p(v: f32) -> Points {
        Points(v)
    }

    /// Moves the finger by `by` with the views at `inner_now` (where the
    /// toolkit moved the inner one) and `outer_at`; returns the offsets.
    fn step(
        h: &mut Handoff,
        inner_now: f32,
        by: f32,
        outer_by: f32,
        outer_at: f32,
    ) -> Option<(f32, f32)> {
        h.moved(p(inner_now), p(by), p(outer_by), INNER, p(outer_at), OUTER)
            .map(|m| (m.inner.0, m.outer.0))
    }

    /// Moves the finger by `by` (both views in the same direction), applying
    /// what `moved` returns as the backend does.
    fn drag(h: &mut Handoff, at: &mut (f32, f32), by: f32) {
        let inner_now = (at.0 + by).clamp(INNER.min - 50.0, INNER.max + 50.0);
        match step(h, inner_now, by, by, at.1) {
            Some(m) => *at = m,
            None => at.0 = inner_now,
        }
    }

    fn begin(inner_at: f32, outer_at: f32) -> ((f32, f32), Handoff) {
        ((inner_at, outer_at), Handoff::new(p(inner_at), p(outer_at)))
    }

    #[test]
    fn the_inner_view_moves_while_it_can() {
        let (mut at, mut h) = begin(100.0, 400.0);
        drag(&mut h, &mut at, 150.0);
        assert_eq!(at, (250.0, 400.0));
        assert!(!h.moved_outer());
    }

    #[test]
    fn a_drag_reaching_the_edge_moves_the_outer_view_by_the_rest() {
        let (mut at, mut h) = begin(350.0, 400.0);
        drag(&mut h, &mut at, 30.0);
        assert_eq!(at, (380.0, 400.0));
        let m = h
            .moved(p(410.0), p(30.0), p(30.0), INNER, p(400.0), OUTER)
            .unwrap();
        assert_eq!(
            (m.inner, m.outer, m.outer_began),
            (p(400.0), p(410.0), true)
        );
        at = (m.inner.0, m.outer.0);
        drag(&mut h, &mut at, 100.0);
        assert_eq!(at, (400.0, 510.0));
        assert!(h.holds_outer());
    }

    #[test]
    fn a_drag_starting_at_the_edge_moves_the_outer_view() {
        let (mut at, mut h) = begin(400.0, 400.0);
        drag(&mut h, &mut at, 20.0);
        assert_eq!(at, (400.0, 420.0));
    }

    #[test]
    fn the_outer_view_moves_by_the_finger_alone_while_it_holds_the_drag() {
        let mut h = Handoff::new(p(400.0), p(400.0));
        assert_eq!(step(&mut h, 410.0, 10.0, 10.0, 400.0), Some((400.0, 410.0)));
        // The toolkit moved the outer view on by itself as well.
        assert_eq!(step(&mut h, 410.0, 10.0, 10.0, 425.0), Some((400.0, 420.0)));
    }

    #[test]
    fn turning_back_moves_the_outer_view_back_first() {
        let (mut at, mut h) = begin(400.0, 400.0);
        drag(&mut h, &mut at, 60.0);
        assert_eq!(at, (400.0, 460.0));
        drag(&mut h, &mut at, -40.0);
        assert_eq!(at, (400.0, 420.0));
        drag(&mut h, &mut at, -50.0);
        assert_eq!(at, (370.0, 400.0));
        assert!(!h.holds_outer());
        drag(&mut h, &mut at, -70.0);
        assert_eq!(at, (300.0, 400.0));
    }

    #[test]
    fn without_room_around_the_inner_view_keeps_the_drag() {
        let (mut at, mut h) = begin(0.0, 0.0);
        drag(&mut h, &mut at, -30.0);
        assert_eq!(at, (-30.0, 0.0));
        drag(&mut h, &mut at, -10.0);
        assert_eq!(at, (-40.0, 0.0));
        assert!(!h.moved_outer());
    }

    #[test]
    fn a_drag_out_while_rubber_banding_moves_the_outer_view() {
        let (mut at, mut h) = begin(430.0, 400.0);
        drag(&mut h, &mut at, 20.0);
        assert_eq!(at, (400.0, 420.0));
        let (mut at, mut h) = begin(430.0, 400.0);
        drag(&mut h, &mut at, -20.0);
        assert_eq!(at, (410.0, 400.0));
    }

    #[test]
    fn a_mirrored_outer_view_moves_the_other_way() {
        let mut h = Handoff::new(p(400.0), p(400.0));
        assert_eq!(
            step(&mut h, 420.0, 20.0, -20.0, 400.0),
            Some((400.0, 380.0))
        );
    }

    #[test]
    fn a_release_pages_the_outer_view() {
        let h = Handoff::new(p(400.0), p(0.0));
        let paging = ScrollBehavior {
            paging: true,
            ..Default::default()
        };
        let range = Range::new(p(0.0), p(804.0));
        let release = |at: f32, v: f32| h.release(p(at), v, range, &paging, p(402.0), p(1206.0)).0;
        // 402 wide pages: a flick forward from just past the first goes to
        // the second, a slow release short of half way back to the first.
        assert_eq!(release(40.0, 1.0), 402.0);
        assert_eq!(release(40.0, 0.0), 0.0);
        assert_eq!(release(300.0, 0.0), 402.0);
    }
}
