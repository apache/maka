//! Compile and exercise `ScrollHost` as an external v0.8.0 backend does
//! (without implementing optional newer methods such as `wake_after`).

use std::cell::{Cell, RefCell};

use nsh_core::{
    EventKind, EventPayload, Point, Points, Size,
    scroll::{self, ScrollHost, ScrollState},
};

struct LegacyScrollHost {
    state: RefCell<ScrollState>,
    viewport: Size<Points>,
    now: Cell<f64>,
    starts: Cell<u32>,
}

impl ScrollHost for LegacyScrollHost {
    fn scroll<R>(&self, f: impl FnOnce(&ScrollState, Size<Points>) -> R) -> Option<R> {
        Some(f(&self.state.borrow(), self.viewport))
    }

    fn scroll_mut<R>(&self, f: impl FnOnce(&mut ScrollState, Size<Points>) -> R) -> Option<R> {
        Some(f(&mut self.state.borrow_mut(), self.viewport))
    }

    fn now(&self) -> f64 {
        self.now.get()
    }

    fn listens(&self, _kind: EventKind) -> bool {
        false
    }

    fn event(&self, _kind: EventKind, _payload: EventPayload) {}

    fn report(&self, _offset: Point<Points>, _applied: u32) {}

    fn moved(&self, _offset: Point<Points>) {}

    fn pulled(&self, _distance: Points) {}

    fn relayout(&self) {}

    fn redraw(&self) {}

    fn attached(&self) -> bool {
        true
    }

    fn start_ticking(&self) {
        self.starts.set(self.starts.get() + 1);
    }
}

#[test]
fn existing_scroll_host_without_wake_after_falls_back_to_frame_callbacks() {
    let mut state = ScrollState::default();
    state.content = Size::new(Points(300.0), Points(2000.0));
    state.indicator = true;
    let host = LegacyScrollHost {
        state: RefCell::new(state),
        viewport: Size::new(Points(300.0), Points(500.0)),
        now: Cell::new(0.0),
        starts: Cell::new(0),
    };

    assert!(!host.wake_after(100));

    scroll::scroll_by(&host, Point::new(Points(0.0), Points(100.0)));
    assert_eq!(host.starts.get(), 1);
    assert_eq!(host.state.borrow().live.alpha, 1.0);

    // Without wake_after, frame() keeps the frame callback ticking through the
    // hold window and fades the indicator to 0.
    assert!(scroll::frame(&host, 0.0));
    assert!(scroll::frame(&host, 400.0));
    assert_eq!(host.state.borrow().live.alpha, 1.0);
    assert!(scroll::frame(&host, 900.0));
    let mid_alpha = host.state.borrow().live.alpha;
    assert!(mid_alpha > 0.0 && mid_alpha < 1.0, "alpha={mid_alpha}");
    assert!(!scroll::frame(&host, 1200.0));
    assert_eq!(host.state.borrow().live.alpha, 0.0);
}
