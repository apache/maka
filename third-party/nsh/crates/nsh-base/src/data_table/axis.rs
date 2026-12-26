//! One axis of the table's scroll range: the real extent of the content and
//! the extent the scroll views are given.
//!
//! Platforms keep scroll offsets and content sizes in 32-bit floats and
//! layers cannot be arbitrarily large, so a table of ten million rows (a
//! quarter of a billion points) cannot be a scroll view's content as it is.
//! Past [`MAX_EXTENT`] the scroll view gets that extent and its offset is
//! scaled to the content's (`ratio`): the table finds the rows from the
//! scaled offset and places them relative to its first row, so what is
//! drawn is exact at any size, and a scroll bar still spans the content.
//!
//! Scaled, a finger would move the content several times as far as itself
//! (a million rows of 28 points, nine times). Where the scroll bar is not
//! dragged (touch, or web desktop wheels and keys), the offset is followed
//! from an [`Anchor`] instead: the content moves as far as the scroll
//! ([`Axis::content_offset_from`]). Once the scroll comes to rest, the scroll
//! view moves, unseen, to the content's anchor ([`Axis::anchor_at`]): the
//! proportional bar position in the interior, with native scroll room
//! reserved near either end for a one-to-one reverse gesture.

use nsh_core::Points;

/// The largest extent, in points, a scroll view is given.
pub(crate) const MAX_EXTENT: f64 = 3_000_000.0;

/// The content and viewport lengths of one axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Axis {
    /// The content's length.
    pub(crate) total: f64,
    /// The viewport's length.
    pub(crate) viewport: f64,
}

impl Axis {
    pub(crate) fn new(total: f64, viewport: f64) -> Axis {
        Axis { total, viewport }
    }

    /// The length of the box the scroll view holds.
    pub(crate) fn extent(&self) -> f64 {
        self.total.min(MAX_EXTENT)
    }

    /// Whether the content is longer than a scroll view can hold.
    pub(crate) fn scaled(&self) -> bool {
        self.total > MAX_EXTENT
    }

    /// Content points per scroll point.
    pub(crate) fn ratio(&self) -> f64 {
        if !self.scaled() {
            return 1.0;
        }
        let content = (self.total - self.viewport).max(0.0);
        let scroll = (self.extent() - self.viewport).max(1.0);
        content / scroll
    }

    /// The content offset a scroll offset stands for.
    pub(crate) fn content_offset(&self, scroll: f64) -> f64 {
        let max = (self.total - self.viewport).max(0.0);
        (scroll * self.ratio()).clamp(0.0, max)
    }

    /// The scroll offset showing content offset `content` at the start.
    pub(crate) fn scroll_offset(&self, content: f64) -> f64 {
        let max = (self.extent() - self.viewport).max(0.0);
        (content / self.ratio()).clamp(0.0, max)
    }

    /// A proportional scrollbar has only f32 precision. Keep the logical
    /// offset alongside the value the platform will report, so successive
    /// changes of the extent don't round the position over and over.
    pub(crate) fn project(&self, content: f64) -> Anchor {
        let content = content.clamp(0.0, (self.total - self.viewport).max(0.0));
        Anchor {
            scroll: f64::from(self.scroll_offset(content) as f32),
            content,
        }
    }

    pub(crate) fn projected_content(&self, scroll: f64, projection: Anchor) -> f64 {
        // Resizing a scaled axis can keep the native bar in exactly the
        // same place while changing which content point belongs there.
        if scroll == projection.scroll && projection.content != 0.0 {
            let current = self.project(projection.content);
            if current.scroll == scroll {
                return current.content;
            }
        }
        self.content_offset(scroll)
    }

    /// The content offset scroll offset `scroll` stands for, followed from
    /// `anchor`: as far from the anchor's content as the scroll is from its
    /// scroll offset, for half the room to the scroll view's end that way;
    /// faster past that, so the scroll view's ends are still the content's.
    pub(crate) fn content_offset_from(&self, scroll: f64, anchor: Anchor) -> f64 {
        if !self.scaled() {
            return self.content_offset(scroll);
        }
        let smax = (self.extent() - self.viewport).max(0.0);
        let cmax = (self.total - self.viewport).max(0.0);
        let (a_scroll, a_content) = (
            anchor.scroll.clamp(0.0, smax),
            anchor.content.clamp(0.0, cmax),
        );
        let at = if scroll >= a_scroll {
            a_content + follow(scroll - a_scroll, smax - a_scroll, cmax - a_content)
        } else {
            a_content - follow(a_scroll - scroll, a_scroll, a_content)
        };
        at.clamp(0.0, cmax)
    }

    /// A scrollbar drag spans the full content, linearly on each side of
    /// where it started. Keeping that starting point avoids a jump when a
    /// wheel's one-to-one offset has not yet been recentered at rest.
    pub(crate) fn content_offset_drag(&self, scroll: f64, anchor: Anchor) -> f64 {
        if !self.scaled() {
            return self.content_offset(scroll);
        }
        let smax = (self.extent() - self.viewport).max(0.0);
        let cmax = (self.total - self.viewport).max(0.0);
        let at = if scroll >= anchor.scroll {
            anchor.content
                + (scroll - anchor.scroll) * (cmax - anchor.content)
                    / (smax - anchor.scroll).max(f64::MIN_POSITIVE)
        } else {
            anchor.content * scroll / anchor.scroll.max(f64::MIN_POSITIVE)
        };
        at.clamp(0.0, cmax)
    }

    /// The anchor that shows content offset `content`, on a device pixel
    /// of `pixel_ratio`, where the platforms keep a scroll offset.
    /// It follows the proportional bar position ([`Self::scroll_offset`])
    /// in the interior and reserves native scroll room near either end so
    /// a reverse gesture follows the content one to one. While the reserve
    /// clamps that proportional position, successive content offsets can
    /// share the same native anchor.
    pub(crate) fn anchor_at(&self, content: f64, pixel_ratio: f64) -> Anchor {
        let max = (self.total - self.viewport).max(0.0);
        let content = content.clamp(0.0, max);
        let room = (self.extent() - self.viewport).max(0.0);
        let pad = (room / 64.0).min(room / 2.0);
        let scroll = self
            .scroll_offset(content)
            .clamp(content.min(pad), (room - (max - content).min(pad)).max(0.0));
        let ratio = pixel_ratio.max(f64::MIN_POSITIVE);
        let scroll = (scroll * ratio).round() / ratio;
        // The `f32` the scroll view reports, so the anchor's offset is met
        // exactly when the scroll comes back to it.
        Anchor {
            scroll: f64::from((scroll as f32).clamp(0.0, room as f32)),
            content,
        }
    }

    /// The scroll offset to give a scroll view to show content offset
    /// `content` at the start: [`Self::scroll_offset`] as the 32-bit float
    /// platforms keep, the first that does not stop short of `content`.
    /// Far down a scaled axis one step of that float is several content
    /// points, so the nearest could leave a sliver of the row before in
    /// view (a scroll to row 500 000 showing row 499 999 first).
    pub(crate) fn scroll_points(&self, content: f64) -> Points {
        let max = (self.extent() - self.viewport).max(0.0) as f32;
        let mut at = (self.scroll_offset(content) as f32).min(max);
        while at < max && self.content_offset(f64::from(at)) < content - 1e-6 {
            at = at.next_up().min(max);
        }
        Points(at)
    }

    /// The content offset that brings `start..end` into view from content
    /// offset `from`: the nearest offset that shows it, unchanged when it
    /// already shows (and it is not taller than the viewport; then its start
    /// is shown).
    pub(crate) fn reveal(&self, from: f64, start: f64, end: f64) -> f64 {
        if start < from || end - start > self.viewport {
            start
        } else if end > from + self.viewport {
            end - self.viewport
        } else {
            from
        }
    }
}

/// A scroll offset and the content offset it shows: where content offsets
/// are followed from ([`Axis::content_offset_from`]).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Anchor {
    pub(crate) scroll: f64,
    pub(crate) content: f64,
}

/// How far the content moves for a scroll of `by`, with `room` left to the
/// scroll view's end and `content` to the content's: as far as the scroll
/// for the first half of the room, then as fast as reaches the content's
/// end with the scroll view's.
fn follow(by: f64, room: f64, content: f64) -> f64 {
    if content <= room {
        return by.min(content);
    }
    let half = room / 2.0;
    if by <= half {
        by
    } else {
        half + (by - half) * (content - half) / (room - half).max(f64::MIN_POSITIVE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_content_is_not_scaled() {
        let axis = Axis::new(10_000.0, 500.0);
        assert!(!axis.scaled());
        assert_eq!(axis.extent(), 10_000.0);
        assert_eq!(axis.content_offset(1234.0), 1234.0);
        assert_eq!(axis.scroll_offset(1234.0), 1234.0);
    }

    #[test]
    fn huge_content_scales_the_offset_to_the_range() {
        let axis = Axis::new(240_000_000.0, 600.0);
        assert!(axis.scaled());
        assert_eq!(axis.extent(), MAX_EXTENT);
        // The scroll view's end is the content's end.
        let end = axis.content_offset(MAX_EXTENT - 600.0);
        assert!((end - (240_000_000.0 - 600.0)).abs() < 1.0, "{end}");
        assert_eq!(axis.content_offset(0.0), 0.0);
        // And back.
        let at = axis.scroll_offset(axis.content_offset(1_000_000.0));
        assert!((at - 1_000_000.0).abs() < 1e-6);
    }

    #[test]
    fn scroll_points_never_stop_short_of_a_row() {
        // A million rows of 32 points, scaled about ten times.
        let axis = Axis::new(32_000_000.0, 540.0);
        for row in [1_u32, 7, 499_999, 500_000, 777_777, 999_983] {
            let top = f64::from(row) * 32.0;
            let at = axis.content_offset(f64::from(axis.scroll_points(top).0));
            assert!(at >= top - 1e-6, "row {row}: {at} < {top}");
            assert!(at < top + 32.0, "row {row}: {at} past the row");
        }
        // Not scaled, offsets are exact.
        let small = Axis::new(10_000.0, 500.0);
        assert_eq!(small.scroll_points(1234.5), Points(1234.5));
    }

    #[test]
    fn changing_scaled_extents_keeps_the_content_between_rows() {
        let content = 4525.0;
        let mut axis = Axis::new(2_000_000.0 * 28.0, 666.0);
        let mut anchor = axis.project(content);
        for count in 2_000_001..2_001_000 {
            let shown = axis.projected_content(anchor.scroll, anchor);
            axis = Axis::new(f64::from(count) * 28.0, 666.0);
            anchor = axis.project(shown);
            assert_eq!(anchor.content, content);
            assert_eq!(
                axis.projected_content(anchor.scroll + 1.0, anchor),
                axis.content_offset(anchor.scroll + 1.0)
            );
        }
    }

    #[test]
    fn resizing_a_scaled_axis_invalidates_an_old_projection() {
        let old = Axis::new(3_500_000.0, 300.0);
        let wide = Axis::new(4_000_000.0, 300.0);
        let end = old.project(3_499_700.0);
        assert!((wide.projected_content(end.scroll, end) - 3_999_700.0).abs() < 1e-6);
        let middle = wide.project(1_000_000.0);
        for resized in [old, Axis::new(wide.total, 600.0)] {
            assert_eq!(
                resized.projected_content(middle.scroll, middle),
                resized.content_offset(middle.scroll)
            );
        }
    }

    #[test]
    fn projecting_into_a_shorter_table_stops_at_its_last_page() {
        let axis = Axis::new(2800.0, 600.0);
        assert_eq!(
            axis.project(4525.0),
            Anchor {
                scroll: 2200.0,
                content: 2200.0
            }
        );
        assert_eq!(Axis::new(500.0, 600.0).project(4525.0), Anchor::default());
    }

    #[test]
    fn a_followed_offset_moves_as_far_as_the_scroll() {
        // A million rows of 28 points, scaled about nine times.
        let axis = Axis::new(28_000_000.0, 600.0);
        let anchor = axis.anchor_at(14_000_000.0, 2.625);
        let at = |scroll: f64| axis.content_offset_from(scroll, anchor);
        assert_eq!(at(anchor.scroll), 14_000_000.0);
        // A finger's scroll moves the content as far, either way.
        assert!((at(anchor.scroll + 76.0) - 14_000_076.0).abs() < 1e-6);
        assert!((at(anchor.scroll - 300.0) - 13_999_700.0).abs() < 1e-6);
        // The scroll view's ends are still the content's.
        let smax = MAX_EXTENT - 600.0;
        assert!((at(smax) - (28_000_000.0 - 600.0)).abs() < 1e-3);
        assert_eq!(at(0.0), 0.0);
        // Monotonic between.
        let mut last = 0.0;
        for i in 0..=1000 {
            let c = at(smax * f64::from(i) / 1000.0);
            assert!(c >= last, "{i}: {c} < {last}");
            last = c;
        }
    }

    #[test]
    fn a_stale_anchor_at_the_origin_jumps_until_it_is_retargeted() {
        // A million rows of 28 points. The scroll view was brought back to 0
        // while the anchor still stood for scaled content further down (a rest
        // that skipped retargeting because the offset was already the bar's).
        let axis = Axis::new(28_000_000.0, 600.0);
        let stale = axis.anchor_at(900_000.0, 2.0);
        assert!(
            axis.content_offset_from(0.0, stale).abs() < 1.0,
            "the origin still shows the top"
        );
        let jumped = axis.content_offset_from(58.0, stale);
        assert!(
            jumped > 500.0,
            "a short drag is followed from the stale anchor: {jumped}"
        );
        let fresh = axis.anchor_at(0.0, 2.0);
        assert!((axis.content_offset_from(58.0, fresh) - 58.0).abs() < 1e-6);
    }

    #[test]
    fn resting_near_either_end_keeps_reverse_scrolls_one_to_one() {
        // A million rows of 28 points. After settling a few dozen rows from
        // the top, a reverse gesture must have one-to-one scroll room all the
        // way back to row 0 instead of compressing 900pt into 96.5pt.
        let axis = Axis::new(28_000_000.0, 600.0);
        let near_top = axis.anchor_at(900.0, 2.0);
        assert_eq!(near_top.scroll, 900.0);
        for step in [60.0, 240.0, 600.0, 900.0] {
            let at = axis.content_offset_from(near_top.scroll - step, near_top);
            assert!(
                (at - (900.0 - step)).abs() < 1e-6,
                "step {step} back from 900 landed at {at}"
            );
        }

        let cmax = 28_000_000.0 - 600.0;
        let smax = MAX_EXTENT - 600.0;
        let near_bottom = axis.anchor_at(cmax - 900.0, 2.0);
        assert_eq!(near_bottom.scroll, smax - 900.0);
        for step in [60.0, 240.0, 600.0, 900.0] {
            let at = axis.content_offset_from(near_bottom.scroll + step, near_bottom);
            assert!(
                (at - (cmax - 900.0 + step)).abs() < 1e-6,
                "step {step} forward from cmax - 900 landed at {at}"
            );
        }
    }

    #[test]
    fn an_anchor_stands_where_the_bar_does() {
        let axis = Axis::new(28_000_000.0, 600.0);
        let anchor = axis.anchor_at(14_000_000.0, 2.625);
        assert!((anchor.scroll - axis.scroll_offset(14_000_000.0)).abs() < 1.0);
        // On a device pixel, as near as an `f32` is (an eighth of a point
        // there): what the scroll view reports back moves the content less
        // than a pixel, a finger's scroll being followed one to one.
        let px = anchor.scroll * 2.625;
        assert!((px - px.round()).abs() < 0.25, "{px}");
        assert_eq!(f64::from(anchor.scroll as f32), anchor.scroll);
        // Not scaled, the anchor changes nothing.
        let small = Axis::new(10_000.0, 500.0);
        let a = small.anchor_at(1234.0, 3.0);
        assert_eq!(small.content_offset_from(2000.0, a), 2000.0);
    }

    #[test]
    fn a_web_bar_drag_starts_in_place_and_reaches_both_ends() {
        let axis = Axis::new(68_000_000.0, 672.0);
        // The wheel has moved locally and is still in flight: its native
        // offset is not yet where the proportional scrollbar stands.
        let anchor = Anchor {
            scroll: 1500.0,
            content: 34_000_250.0,
        };
        assert_eq!(
            axis.content_offset_drag(anchor.scroll, anchor),
            anchor.content
        );
        assert_eq!(axis.content_offset_drag(0.0, anchor), 0.0);
        assert_eq!(
            axis.content_offset_drag(MAX_EXTENT - 672.0, anchor),
            68_000_000.0 - 672.0
        );
        let mut previous = 0.0;
        for i in 0..=1000 {
            let content =
                axis.content_offset_drag((MAX_EXTENT - 672.0) * f64::from(i) / 1000.0, anchor);
            assert!(content >= previous);
            previous = content;
        }
        // After a drag ends, the same point becomes the local anchor:
        // the next quarter-pixel wheel delta is a quarter content pixel.
        let ended = Anchor {
            scroll: 1_500_000.0,
            content: 45_000_000.0,
        };
        assert_eq!(
            axis.content_offset_from(ended.scroll + 0.25, ended),
            ended.content + 0.25
        );
    }

    #[test]
    fn offsets_stay_within_the_content() {
        let axis = Axis::new(1000.0, 400.0);
        assert_eq!(axis.content_offset(-5.0), 0.0);
        assert_eq!(axis.content_offset(5000.0), 600.0);
        let short = Axis::new(100.0, 400.0);
        assert_eq!(short.content_offset(50.0), 0.0);
    }

    #[test]
    fn reveal_moves_the_least() {
        let axis = Axis::new(1000.0, 100.0);
        assert_eq!(axis.reveal(50.0, 60.0, 90.0), 50.0);
        assert_eq!(axis.reveal(50.0, 20.0, 40.0), 20.0);
        assert_eq!(axis.reveal(50.0, 140.0, 170.0), 70.0);
        assert_eq!(axis.reveal(50.0, 60.0, 400.0), 60.0);
    }
}
