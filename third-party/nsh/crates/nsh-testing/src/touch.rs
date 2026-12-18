//! Several fingers at once (`nsh/test`'s `app.touch`), as W3C WebDriver's
//! Actions put several touch pointers down: each finger has its own
//! actions, and the n-th action of every finger runs in the same tick.

use std::time::Duration;

use nsh_core::geometry::{Point, Points};

/// One finger and what it does, an action per tick
/// ([`crate::Headless::touch`]); WebDriver's touch pointer input source.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TouchPointer {
    /// The touch's `identifier` while the finger is down, which the
    /// following `touch` steps name it by.
    pub id: u32,
    /// What it does, the first in the first tick; a finger with fewer
    /// actions than another rests in the ticks after its last.
    pub actions: Vec<TouchAction>,
}

impl TouchPointer {
    /// Finger `id`, doing `actions`.
    pub fn new(id: u32, actions: Vec<TouchAction>) -> Self {
        Self { id, actions }
    }
}

/// What a finger does in a tick: WebDriver's `pointerDown`,
/// `pointerMove`, `pointerUp`, `pointerCancel` and `pause`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum TouchAction {
    /// The finger goes down on what `target` (a selector) names, at
    /// `position` in it (points from its top left corner), else on its
    /// middle.
    Down {
        /// What the finger lands on.
        target: String,
        /// Where in it; its middle when `None`.
        position: Option<Point<Points>>,
    },
    /// The finger moves to `position` in the view it went down on (points
    /// from that view's top left corner, as it was laid out then).
    Move {
        /// Where the finger goes.
        position: Point<Points>,
    },
    /// The finger lifts.
    Up,
    /// The system cancels the finger's touch (`onTouchCancel`,
    /// `onResponderTerminate`).
    Cancel,
    /// The finger does nothing this tick; the tick lasts `duration` when
    /// it is longer than a display frame.
    Pause {
        /// How long the tick lasts, at least a display frame.
        duration: Option<Duration>,
    },
}
