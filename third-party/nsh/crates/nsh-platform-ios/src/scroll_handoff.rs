//! A drag of a horizontal scroll view handed on to the horizontal scroll
//! view around it (a scroll view in a page of a pager).
//!
//! UIKit keeps a drag on the scroll view whose pan began; it hands nested
//! drags over only for zoomable scroll views. One that starts at an inner
//! view's edge and moves out already goes to the outer view (the inner
//! pan does not begin), but one that reaches the edge on the way stops
//! there. Each scroll view's pan also calls `scrollPanned:` on the event
//! target, after UIKit moved the view for it: while the drag cannot go on
//! in the inner view, the outer view moves by the rest and the inner one
//! is held at its edge, by the rules of `nsh_core::scroll::handoff`. On
//! release the inner view glides nowhere and the outer one animates to
//! where its own fling would end (its page). The outer view reports the
//! drag as its own: `onScrollDragStart` when it first moves,
//! `onScrollDragEnd`, then `onMomentumStart` … `onMomentumEnd` and
//! `onScrollEnd`, as a pager's handlers expect.
//!
//! The move comes after UIKit's own (its pan's targets run in the order
//! added), and UIKit moves a scroll view by each change of the finger
//! rather than to where the drag began plus the whole translation, so the
//! offsets set here hold. Vertical nesting is left to UIKit: pulls to
//! refresh, sheets and keyboards depend on its vertical drags.

use nsh_core::{
    EventKind, NodeId, Points, ScrollBehavior,
    scroll::handoff::{Handoff, Range},
};
use objc2::rc::Retained;
use objc2_core_foundation::{CGFloat, CGPoint};
use objc2_ui_kit::{UIPanGestureRecognizer, UIScrollView};

/// The drag of `inner`, with `outer` around it.
pub(crate) struct DragHandoff {
    pub(crate) inner: NodeId,
    pub(crate) outer: NodeId,
    handoff: Handoff,
    /// The finger's translation along the axis at the last move, as the
    /// inner and the outer view see it (one may be mirrored).
    moved: (CGFloat, CGFloat),
    /// The inner view's `bounces`, turned off while it is held at its edge:
    /// UIKit would rubber-band it and pass the rubber band on to the outer
    /// view, which bounces back as the finger lifts.
    bounces: Option<bool>,
}

/// What a move or a release changes: offsets to set and events of the
/// outer view to send after them.
#[derive(Default)]
pub(crate) struct HandoffStep {
    pub(crate) offsets: Vec<(Retained<UIScrollView>, CGPoint, bool)>,
    pub(crate) events: Vec<(Retained<UIScrollView>, EventKind)>,
}

/// Where `scroll`'s offset can go horizontally.
fn range(scroll: &UIScrollView) -> Range {
    let inset = scroll.adjustedContentInset();
    let min = -inset.left;
    let max = scroll.contentSize().width + inset.right - scroll.bounds().size.width;
    Range::new(Points(min as f32), Points(max as f32))
}

/// The finger's translation along x as `view` sees it. Measured in the
/// window, since a translation in the view itself counts the view's own
/// movement (the scroll views move under the finger); `view`'s scale along
/// x turns it, negative in a mirrored view.
fn along(pan: &UIPanGestureRecognizer, view: &UIScrollView) -> CGFloat {
    let from = view.convertPoint_fromView(CGPoint::new(0.0, 0.0), None);
    let to = view.convertPoint_fromView(CGPoint::new(1.0, 0.0), None);
    pan.translationInView(None).x * (to.x - from.x)
}

impl DragHandoff {
    /// `pan`, the pan of scroll view `inner` (`inner_id`), began, with
    /// `outer` (`outer_id`) around it along the same axis.
    pub(crate) fn begin(
        pan: &UIPanGestureRecognizer,
        (inner_id, inner): (NodeId, &UIScrollView),
        (outer_id, outer): (NodeId, &UIScrollView),
    ) -> Self {
        Self {
            inner: inner_id,
            outer: outer_id,
            handoff: Handoff::new(
                Points(inner.contentOffset().x as f32),
                Points(outer.contentOffset().x as f32),
            ),
            moved: (along(pan, inner), along(pan, outer)),
            bounces: None,
        }
    }

    /// Whether the outer view holds the drag: the inner one stays at its
    /// edge when the finger lifts.
    pub(crate) fn holds_outer(&self) -> bool {
        self.handoff.holds_outer()
    }

    /// Where the inner view `inner` stays when the finger lifts while
    /// [`Self::holds_outer`].
    pub(crate) fn held_at(inner: &UIScrollView) -> CGPoint {
        let at = inner.contentOffset();
        let r = range(inner);
        CGPoint::new(r.clamp(Points(at.x as f32)).0 as CGFloat, at.y)
    }

    /// The finger moved: what to change, if anything.
    pub(crate) fn moved(
        &mut self,
        pan: &UIPanGestureRecognizer,
        inner: &Retained<UIScrollView>,
        outer: &Retained<UIScrollView>,
    ) -> Option<HandoffStep> {
        let now = (along(pan, inner), along(pan, outer));
        // The content moves against the finger.
        let by = (self.moved.0 - now.0, self.moved.1 - now.1);
        self.moved = now;
        let (inner_at, outer_at) = (inner.contentOffset(), outer.contentOffset());
        let m = self.handoff.moved(
            Points(inner_at.x as f32),
            Points(by.0 as f32),
            Points(by.1 as f32),
            range(inner),
            Points(outer_at.x as f32),
            range(outer),
        )?;
        if self.holds_outer() {
            if self.bounces.is_none() {
                self.bounces = Some(inner.bounces());
                inner.setBounces(false);
            }
        } else {
            self.restore(inner);
        }
        let mut step = HandoffStep::default();
        step.offsets.push((
            inner.clone(),
            CGPoint::new(m.inner.0 as CGFloat, inner_at.y),
            false,
        ));
        step.offsets.push((
            outer.clone(),
            CGPoint::new(m.outer.0 as CGFloat, outer_at.y),
            false,
        ));
        if m.outer_began {
            step.events
                .push((outer.clone(), EventKind::ScrollDragStart));
        }
        Some(step)
    }

    /// Gives the inner view `inner` its `bounces` back.
    fn restore(&mut self, inner: &UIScrollView) {
        if let Some(bounces) = self.bounces.take() {
            inner.setBounces(bounces);
        }
    }

    /// The finger lifted (or the pan was cancelled: `cancelled`): the inner
    /// view bounces again, and the outer view, if it moved in this drag,
    /// glides to where its fling ends for `behavior`. Returns the step and
    /// whether the outer view glides.
    pub(crate) fn released(
        &mut self,
        pan: &UIPanGestureRecognizer,
        cancelled: bool,
        (inner, outer): (&UIScrollView, &Retained<UIScrollView>),
        behavior: &ScrollBehavior,
    ) -> Option<(HandoffStep, bool)> {
        self.restore(inner);
        if !self.handoff.moved_outer() {
            return None;
        }
        // UIKit's velocities are points per second, the core's per ms; the
        // content moves against the finger.
        let velocity = if cancelled {
            0.0
        } else {
            -pan.velocityInView(Some(outer)).x / 1000.0
        };
        let at = outer.contentOffset();
        let target = self
            .handoff
            .release(
                Points(at.x as f32),
                velocity as f32,
                range(outer),
                behavior,
                Points(outer.bounds().size.width as f32),
                Points(outer.contentSize().width as f32),
            )
            .0 as CGFloat;
        let mut step = HandoffStep::default();
        step.events.push((outer.clone(), EventKind::ScrollDragEnd));
        let glides = (target - at.x).abs() > 0.5;
        if glides {
            step.offsets
                .push((outer.clone(), CGPoint::new(target, at.y), true));
            step.events.push((outer.clone(), EventKind::MomentumStart));
        } else {
            step.events.push((outer.clone(), EventKind::ScrollEnd));
        }
        Some((step, glides))
    }
}
