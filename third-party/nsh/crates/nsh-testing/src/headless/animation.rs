//! The native animations of a headless app: the graph platforms run on
//! their UI thread (nsh-core's `animation`, platform-free), run here frame by
//! frame while anything animates, finished animations reported to the
//! engine as a platform reports them. Nothing is drawn: the values only
//! move, so what waits for an animation's end goes on. Animations that
//! loop forever (a spinner) run in the background: their values move with
//! the clock, and nothing waits for them. The transforms they drive go to
//! the screen's views, as a platform's views take them: a pointer finds a
//! view where it is drawn.

use std::time::Duration;

use nsh_core::{
    MAX_TRANSFORMS, MountItem, NodeId, Point, Points,
    animation::{Animator as Bindings, Finished},
    time::{Clock, Instant},
};

use crate::screen::Screen;

/// A display frame at 60 Hz.
pub(crate) const FRAME: Duration = Duration::from_micros(16_667);

pub(crate) struct Animator {
    /// The graph with its bindings to views, gestures and scroll views,
    /// as the desktop backends run it.
    graph: Bindings,
    /// When the graph's clock started (its times are seconds since).
    epoch: Instant,
    /// When the next frame is due, while anything animates.
    next: Option<Instant>,
    /// The app's clock, whose time the frames are at.
    clock: Clock,
    /// The transforms of a write, on their way to the screen (reused).
    written: Vec<(NodeId, [Option<f32>; MAX_TRANSFORMS])>,
}

impl Animator {
    /// An animator on `clock`, the app's.
    pub(crate) fn new(clock: Clock) -> Self {
        Self {
            graph: Bindings::default(),
            epoch: clock.now(),
            next: None,
            clock,
            written: Vec::new(),
        }
    }

    /// Takes in one item of a batch: animation ops, gesture and scroll
    /// values.
    pub(crate) fn apply(&mut self, item: &MountItem) {
        self.graph.apply(item);
        if matches!(item, MountItem::Animation(_)) {
            self.wake();
        }
    }

    /// Hands the views of `screen` whose bound values changed their
    /// transforms' values now, after a batch's items were taken in.
    pub(crate) fn show(&mut self, screen: &mut Screen) {
        // The views the screen does not hold yet stay dirty for the next
        // write, so the lookup only reads it; the values are set after.
        let written = &mut self.written;
        self.graph.write_dirty(
            |id| screen.has_view(id).then_some(id),
            |id, values, _| written.push((id, values.transform)),
        );
        for (id, transform) in self.written.drain(..) {
            screen.set_animated_transform(id, transform);
        }
    }

    /// A scroll view moved: feeds its offset's value.
    pub(crate) fn scrolled(&mut self, id: NodeId, offset: Point<Points>, screen: &mut Screen) {
        if self.graph.scrolled(id, offset) {
            self.wake();
            self.show(screen);
        }
    }

    /// A vertical scroll view is pulled `distance` past its top: feeds its
    /// pull value.
    pub(crate) fn pulled(&mut self, id: NodeId, distance: Points, screen: &mut Screen) {
        if self.graph.pulled(id, distance) {
            self.wake();
            self.show(screen);
        }
    }

    /// Scroll view `id` came to rest: the snapping values that follow it
    /// settle.
    pub(crate) fn scroll_ended(&mut self, id: NodeId, screen: &mut Screen) {
        if self.graph.scroll_ended(id) {
            self.wake();
            self.show(screen);
        }
    }

    /// A drag of view `id` began: grabbing its animating pan values stops
    /// them where they are.
    pub(crate) fn pan_began(&mut self, id: NodeId, screen: &mut Screen) {
        self.graph.pan_began(id);
        self.wake();
        self.show(screen);
    }

    /// The drag of view `id` moved by `translation` since it began: its pan
    /// values follow.
    pub(crate) fn pan_moved(
        &mut self,
        id: NodeId,
        translation: Point<Points>,
        screen: &mut Screen,
    ) {
        self.graph.pan_moved(id, translation);
        self.wake();
        self.show(screen);
    }

    /// View `id`'s pan values now, for `onPanStart` / `onPanEnd`.
    pub(crate) fn pan_values(&self, id: NodeId) -> (Option<f32>, Option<f32>) {
        self.graph.pan_values(id)
    }

    /// A native trackpad pinch began on view id.
    pub(crate) fn transform_began(&mut self, id: NodeId) {
        self.graph.transform_began(id, false);
        self.wake();
    }

    /// A native trackpad pinch moved to scale since it began.
    pub(crate) fn transform_moved(&mut self, id: NodeId, scale: f32) {
        self.graph.transform_moved(id, false, scale);
        self.wake();
    }

    /// Starts the frames when something animates.
    fn wake(&mut self) {
        if self.graph.animating() && self.next.is_none() {
            self.next = Some(self.clock.now());
        }
    }

    /// Whether an animation that ends by itself runs: what steps wait for
    /// (and, on a manual clock, take frames at once for). Animations that
    /// loop forever do not count: no step would end.
    pub(crate) fn finishing(&self) -> bool {
        self.next.is_some() && self.graph.finishing()
    }

    /// When the next frame is due, while anything animates.
    pub(crate) fn next_frame(&self) -> Option<Instant> {
        self.next
    }

    /// Runs the frames that are due; `screen`'s views take the values.
    pub(crate) fn tick(&mut self, screen: &mut Screen) {
        let Some(next) = self.next else {
            return;
        };
        let now = self.clock.now();
        if now < next {
            return;
        }
        // The plain tick: a manual clock moved at once (`fastForward`) is
        // time the test passed, not a frame held by work, so no first frame
        // is counted again (`Animator::tick_frame`).
        self.graph.tick((now - self.epoch).as_secs_f64());
        self.next = self.graph.animating().then(|| (next + FRAME).max(now));
        self.show(screen);
    }

    /// The animations that finished since the last call.
    pub(crate) fn take_finished(&mut self) -> Vec<Finished> {
        std::mem::take(&mut self.graph.finished)
    }
}
