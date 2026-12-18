//! The rows a virtualized view makes: those in view and a reach around
//! them, moved only when the viewport nears the window's edge. Scrolling a
//! little then changes no rows (no commit), and a scroll finds the rows of
//! the next frames made already instead of a blank: the platform moves the
//! content at once, the rows the move needs come a frame or two later.
//! A fast scroll moves that far again in each of those frames, so the
//! window reaches further ahead by its last steps.

use std::{cell::Cell, ops::Range, rc::Rc};

/// Rows kept made past the viewport's edges, at least: the window moves
/// when the viewport comes closer to its edge than this or half a viewport.
const MARGIN: usize = 4;
/// Rows made ahead of the viewport, in the way it scrolls, when the window
/// moves, at least (a viewport and a half, else); behind it, half that.
const MIN_AHEAD: usize = 16;
/// How many of its last steps a scroll's window reaches further ahead:
/// the rows made for a step show a frame or two later (the engine's
/// commit, then the platform's next frame), when the viewport has moved
/// on as far again.
const LEAD_STEPS: usize = 3;
/// The furthest a window reaches ahead for a scroll's speed, in
/// viewports (as content culling does, `nsh_core`'s `cull.rs`); a longer
/// step is a jump (a line revealed far away), which reaches no further.
const LEAD_MAX: usize = 8;

/// The window of rows made last, which the next one keeps when it can.
#[derive(Debug, Clone)]
pub(crate) struct RowWindow {
    window: Rc<Cell<Window>>,
    /// Rows kept made past the viewport's edges, at least.
    margin: usize,
    /// Rows made ahead of the viewport when the window moves, at least.
    ahead: usize,
    /// The window follows the viewport row by row instead of jumping ahead.
    follow: bool,
}

#[derive(Debug, Default, Clone, Copy)]
struct Window {
    start: usize,
    end: usize,
    /// The first row in view when it was made.
    first: usize,
    /// The first row in view at the last call.
    last: usize,
    /// How much further it reached ahead for the scroll's speed.
    lead: usize,
}

impl Default for RowWindow {
    fn default() -> Self {
        RowWindow::reaching(MARGIN, MIN_AHEAD)
    }
}

impl RowWindow {
    /// A window keeping `margin` items made past the viewport's edges and
    /// making `ahead` ahead of it when it moves, at least (a window of
    /// columns, which are wide, reaches less far than one of rows).
    pub(crate) fn reaching(margin: usize, ahead: usize) -> Self {
        RowWindow {
            window: Rc::default(),
            margin,
            ahead,
            follow: false,
        }
    }

    /// A window of the rows in view and `margin` past each edge, moved with
    /// every row the viewport crosses: a scroll makes as many rows as it
    /// brings into reach, each frame alike, never a viewport and a half at
    /// once (rows whose cells are many views, each a text a platform lays
    /// out: one jump of a table's window took ~20 ms on Android, a stall of
    /// several frames while the scroll view moved on).
    pub(crate) fn following(margin: usize) -> Self {
        RowWindow {
            window: Rc::default(),
            margin,
            ahead: 0,
            follow: true,
        }
    }

    /// The rows to make with `visible` of `count` rows in view: the
    /// previous window while it covers them with half a viewport to spare
    /// (and as far as the scroll goes in the next few of its steps), else
    /// the visible rows and a viewport and a half more ahead (the way they
    /// scrolled, plus those steps), half a viewport behind. Scrolled to an
    /// end of the rows, what it cannot reach there it reaches on the other
    /// side.
    pub(crate) fn rows(&self, visible: Range<usize>, count: usize) -> Range<usize> {
        if self.follow {
            return visible.start.saturating_sub(self.margin).min(count)
                ..(visible.end + self.margin).min(count);
        }
        let mut w = self.window.get();
        let page = visible.len();
        let margin = (page / 2).max(self.margin);
        // The rows the viewport moved since the last call, and which way.
        let step = match w.end {
            0 => 0,
            _ => visible.start as isize - w.last as isize,
        };
        w.last = visible.start;
        let lead = match step.unsigned_abs() {
            step if step <= page * LEAD_MAX => (step * LEAD_STEPS).min(page * LEAD_MAX),
            _ => 0,
        };
        let up = match step {
            0 => visible.start < w.first,
            step => step < 0,
        };
        let (lead_up, lead_down) = if up { (lead, 0) } else { (0, lead) };
        let need = visible.start.saturating_sub(margin + lead_up)
            ..(visible.end + margin + lead_down).min(count);
        // Kept while it covers what is needed, within the rows there are,
        // and is not much more (the viewport grew smaller).
        let fits = w.start <= need.start && need.end <= w.end && w.end <= count;
        if fits && w.end - w.start <= page * 4 + self.ahead * 3 + w.lead {
            self.window.set(w);
            return w.start..w.end;
        }
        let ahead = (page * 3 / 2).max(self.ahead) + lead;
        let behind = (page / 2).max(self.ahead / 2);
        // A window grows by a viewport a move at most: the rows it adds
        // are views to make, the rows it moves only change (their slots,
        // `each` by slot), and a scroll speeding up would otherwise make
        // a few hundred in one frame. The reach ahead is what waits.
        let most = (w.end - w.start).max(page * 3) + page;
        let ahead = ahead.min(most.saturating_sub(page + behind)).max(behind);
        let (before, after) = if up { (ahead, behind) } else { (behind, ahead) };
        let size = (before + page + after).min(count);
        let mut start = visible.start.saturating_sub(before).min(count);
        let mut end = (visible.end + after).min(count);
        // Scrolled to an end of the rows, the reach ahead it cannot use
        // there goes to the other side (a window made at rest, the first
        // included, stays as it was).
        if step < 0 && start == 0 {
            end = end.max(size);
        } else if step > 0 && end == count {
            start = start.min(count - size);
        }
        self.window.set(Window {
            start,
            end,
            first: visible.start,
            last: visible.start,
            lead,
        });
        start..end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_stays_while_it_covers_the_rows_in_view() {
        let w = RowWindow::default();
        // Scrolling down: a viewport and a half ahead, half behind.
        assert_eq!(w.rows(100..140, 1000), 80..200);
        assert_eq!(w.rows(105..145, 1000), 80..200);
        assert_eq!(w.rows(110..150, 1000), 80..200);
        // Within half a viewport and its next three steps of its end it
        // moves on, as far again ahead as those steps (growing by a
        // viewport at most).
        assert_eq!(w.rows(130..170, 1000), 110..270);
        // Scrolling up: the reach goes up; what it cannot reach above the
        // first row it reaches below.
        assert_eq!(w.rows(100..140, 1000), 0..200);
        assert_eq!(w.rows(0..40, 1000), 0..200);
    }

    #[test]
    fn a_fast_scroll_reaches_ahead_by_its_steps() {
        let w = RowWindow::default();
        assert_eq!(w.rows(0..40, 1000), 0..100);
        // Steps of more than a viewport: three of them ahead, the window
        // growing by a viewport a move.
        assert_eq!(w.rows(50..90, 1000), 30..190);
        assert_eq!(w.rows(100..140, 1000), 80..280);
        // A jump (a line revealed far away) is no step.
        assert_eq!(w.rows(900..940, 1000), 880..1000);
    }

    #[test]
    fn a_following_window_moves_with_each_row() {
        let w = RowWindow::following(4);
        assert_eq!(w.rows(100..140, 1000), 96..144);
        assert_eq!(w.rows(101..141, 1000), 97..145);
        assert_eq!(w.rows(0..40, 1000), 0..44);
        assert_eq!(w.rows(980..1000, 1000), 976..1000);
    }

    #[test]
    fn a_window_follows_the_rows_there_are() {
        let w = RowWindow::default();
        assert_eq!(w.rows(980..1000, 1000), 970..1000);
        assert_eq!(w.rows(980..990, 990), 972..990);
        assert_eq!(w.rows(0..0, 0), 0..0);
        // A smaller viewport makes a smaller window.
        let w = RowWindow::default();
        assert_eq!(w.rows(0..200, 1000), 0..500);
        assert_eq!(w.rows(0..10, 1000), 0..26);
    }
}
