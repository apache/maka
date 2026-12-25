//! What a reviewer does in a diff view besides reading: selecting lines on
//! their numbers (a press, a drag with the mouse, a Shift-press), the app's
//! annotations under lines and its control to add one, moving from change
//! to change, the split sides scrolling sideways together, and the text
//! box's width that soft wrap follows.

use std::ops::Range;

use nsh_core::prelude::*;

use super::{
    DiffHunkBounds, DiffLine, DiffLineRange, DiffSide, DiffViewEvent, DiffVisibleRange,
    controller::{Dv, line_at, wrap_columns},
    geometry::Geometry,
    layout::Row,
};

/// The rows in a viewport `height` tall whose top is at `y` in the rows'
/// coordinates, those partly shown included: none while it shows no row
/// (before it is laid out, or above or below them all).
pub(crate) fn rows_in_view(geometry: &Geometry, y: Points, height: Points) -> Range<usize> {
    let bottom = y + height;
    if height <= Points::ZERO || bottom <= Points::ZERO || y >= geometry.height() {
        return 0..0;
    }
    let first = geometry.row_at(y.max(Points::ZERO));
    let mut last = geometry.row_at(bottom);
    // A row starting at the viewport's bottom edge is not in view.
    if last > first && geometry.top(last) >= bottom {
        last -= 1;
    }
    first..last + 1
}

/// Where the top of the view goes (in the rows' coordinates) to show the
/// box from `top`, `height` tall, as `vertical` places it in a view
/// `view` tall scrolled to `scrolled`: `None` for `Nearest` while the box
/// is in full view or covers the view (CSSOM View's `nearest`, as
/// [`ScrollAlignment`] says).
pub(crate) fn reveal_y(
    top: Points,
    height: Points,
    scrolled: Points,
    view: Points,
    vertical: ScrollAlignment,
) -> Option<Points> {
    let bottom = top + height;
    let start = top;
    let end = bottom - view;
    match vertical {
        ScrollAlignment::Center => Some(top + height / 2.0 - view / 2.0),
        ScrollAlignment::End => Some(end),
        ScrollAlignment::Nearest => {
            let in_view = top >= scrolled && bottom <= scrolled + view;
            let covers = top <= scrolled && bottom >= scrolled + view;
            if in_view || covers {
                None
            } else if (top < scrolled) == (height <= view) {
                Some(start)
            } else {
                Some(end)
            }
        }
        _ => Some(start),
    }
}

/// A press selecting lines on their numbers, while it lasts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineDrag {
    /// The side it selects on.
    side: DiffSide,
    /// The line the selection extends from.
    anchor: usize,
    /// The line the pointer is on.
    head: usize,
    /// The press's y in the rows' box less its y in the root view: what
    /// turns the pointer's root position into the rows' while it drags.
    shift: Points,
    /// The vertical scroll offset at the press (the rows move under the
    /// pointer as they scroll).
    scroll: Points,
    /// The pointer moved to another line.
    moved: bool,
    /// A Shift-press: it extends the selection, it presses no number.
    extended: bool,
}

/// A navigation to a change: the view goes on from that change (not from
/// where it is: a change near the end may not reach the top) until the
/// user scrolls away.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Nav {
    /// The change.
    hunk: usize,
    /// Where the view scrolls to, in content coordinates.
    y: Points,
    /// Top inset when the navigation started; an inset change shifts hunks
    /// relative to the viewport, invalidating this cached target.
    inset_top: Points,
    /// The view got there.
    reached: bool,
}

/// Where the rows are scrolled to, their size and the viewport's, as
/// `onScroll` reports them.
pub(crate) type Scrolled = (Point<Points>, Size<Points>, Size<Points>);

/// What the pointer is over in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoverPart {
    /// Its numbers.
    Gutter,
    /// Its text.
    Text,
    /// The app's add control, which keeps its row hovered.
    Control,
}

/// The lines between `a` and `b` of `side`, in order.
pub(crate) fn range(side: DiffSide, a: usize, b: usize) -> DiffLineRange {
    DiffLineRange {
        side,
        start: a.min(b) as u32,
        end: a.max(b) as u32,
    }
}

/// The other side.
fn other(side: DiffSide) -> DiffSide {
    match side {
        DiffSide::Old => DiffSide::New,
        DiffSide::New => DiffSide::Old,
    }
}

/// Each change's rows: its index, the top of its first row and the bottom
/// of its last, in order.
pub(crate) fn hunk_spans(rows: &[Row], geometry: &Geometry) -> Vec<(usize, Points, Points)> {
    let mut out: Vec<(usize, Points, Points)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Row::Line {
            hunk: Some(hunk), ..
        } = row
        else {
            continue;
        };
        let bottom = geometry.top(index + 1);
        match out.last_mut() {
            Some(last) if last.0 == *hunk => last.2 = bottom,
            _ => out.push((*hunk, geometry.top(index), bottom)),
        }
    }
    out
}

/// The box of each change's rows in `rows`, as wide as `width`.
pub(crate) fn hunk_bounds(
    rows: &[Row],
    geometry: &Geometry,
    width: Points,
    inset: EdgeInsets,
) -> Vec<DiffHunkBounds> {
    let inner_width = (width - inset.left - inset.right).max(Points::ZERO);
    hunk_spans(rows, geometry)
        .into_iter()
        .map(|(hunk, top, bottom)| DiffHunkBounds {
            index: hunk as u32,
            bounds: bounds(
                point(inset.left, top + inset.top),
                size(inner_width, bottom - top),
            ),
        })
        .collect()
}

/// The first change below `y` (a point under it), else the first.
pub(crate) fn next_of(spans: &[(usize, Points, Points)], y: Points) -> Option<usize> {
    spans
        .iter()
        .find(|(_, top, _)| *top > y + px(1.0))
        .or(spans.first())
        .map(|(hunk, ..)| *hunk)
}

/// The last change above `y` (a point over it), else the last.
pub(crate) fn previous_of(spans: &[(usize, Points, Points)], y: Points) -> Option<usize> {
    spans
        .iter()
        .rev()
        .find(|(_, top, _)| *top < y - px(1.0))
        .or(spans.last())
        .map(|(hunk, ..)| *hunk)
}

/// The change at `y`, else the first one that starts between `y` and
/// `y + height`.
pub(crate) fn current_of(
    spans: &[(usize, Points, Points)],
    y: Points,
    height: Points,
) -> Option<usize> {
    spans
        .iter()
        .find(|(_, top, bottom)| *top <= y && y < *bottom)
        .or_else(|| {
            spans
                .iter()
                .find(|(_, top, _)| *top >= y && *top < y + height)
        })
        .map(|(hunk, ..)| *hunk)
}

impl Dv {
    // Line selection.

    /// A press on the gutter at `at` (in the rows' box), `page` in the root
    /// view, over `prefer`'s numbers (`either`: the other side's line when
    /// that side has none there, as unified rows have one). `shift`
    /// extends the selection; `drag`: the mouse may drag on.
    pub(crate) fn line_press(
        &self,
        at: Point<Points>,
        page: Point<Points>,
        prefer: DiffSide,
        either: bool,
        shift: bool,
        drag: bool,
    ) {
        let found = {
            let st = self.st.borrow();
            let row = st.geometry.row_at(at.y);
            // Beside an annotation, under the row's lines, is no line.
            let below = at.y >= st.geometry.top(row) + st.geometry.text_height(row);
            st.rows.get(row).filter(|_| !below).and_then(|r| {
                line_at(r, prefer).map(|line| (prefer, line)).or_else(|| {
                    either
                        .then(|| line_at(r, other(prefer)).map(|l| (other(prefer), l)))
                        .flatten()
                })
            })
        };
        let Some((side, line)) = found else {
            return;
        };
        let anchor = match self.anchor.get() {
            Some((s, a)) if shift && s == side => a,
            _ => line,
        };
        self.anchor.set(Some((side, anchor)));
        self.select(Some(range(side, anchor, line)));
        if drag {
            self.line_drag.set(Some(LineDrag {
                side,
                anchor,
                head: line,
                shift: at.y - page.y,
                scroll: self.row_scroll_y(),
                moved: false,
                extended: shift,
            }));
        } else if !shift {
            self.line_number_press(side, line);
        }
    }

    /// A press on the number of `side`'s line in `row` without a pointer's
    /// place to read (a tap on the number itself, assistive technologies):
    /// selects that line.
    pub(crate) fn number_press(&self, row: usize, side: DiffSide) {
        let line = {
            let st = self.st.borrow();
            st.rows.get(row).and_then(|r| line_at(r, side))
        };
        let Some(line) = line else {
            return;
        };
        self.anchor.set(Some((side, line)));
        self.select(Some(range(side, line, line)));
        self.line_number_press(side, line);
    }

    /// The pointer moved to `page` (in the root view) while pressed on the
    /// numbers.
    pub(crate) fn line_drag_to(&self, page: Point<Points>) {
        let Some(mut drag) = self.line_drag.get() else {
            return;
        };
        let y = page.y + drag.shift + (self.row_scroll_y() - drag.scroll);
        let line = {
            let st = self.st.borrow();
            let row = st.geometry.row_at(y);
            st.rows.get(row).and_then(|r| line_at(r, drag.side))
        };
        // Rows without a line of the side (the filler, separators) keep
        // the line the pointer was on.
        let Some(line) = line.filter(|l| *l != drag.head) else {
            return;
        };
        drag.head = line;
        drag.moved = true;
        self.line_drag.set(Some(drag));
        self.select(Some(range(drag.side, drag.anchor, line)));
    }

    /// The press on the numbers ended (`pressed`: where it began, a press
    /// of its number unless it dragged or extended).
    pub(crate) fn line_release(&self, pressed: bool) {
        let Some(drag) = self.line_drag.take() else {
            return;
        };
        if pressed && !drag.moved && !drag.extended {
            self.line_number_press(drag.side, drag.head);
        }
    }

    /// Selects `range`, reporting it when it changed.
    fn select(&self, range: Option<DiffLineRange>) {
        if self.selection.get_untracked() == range {
            return;
        }
        self.selection.set(range);
        self.emit(DiffViewEvent::LineSelectionChange(range));
    }

    /// Other texts: no lines are selected any more (reported), and
    /// navigation starts from the view again.
    pub(crate) fn texts_changed(&self) {
        self.anchor.set(None);
        self.line_drag.set(None);
        self.nav.set(None);
        self.select(None);
    }

    pub(crate) fn set_selected_lines(&self, range: Option<DiffLineRange>) {
        let range = range.and_then(|r| {
            let st = self.st.borrow();
            let side = match r.side {
                DiffSide::Old => &st.old,
                DiffSide::New => &st.new,
            };
            let lines = side.lines() as u32;
            let (start, end) = (r.start.min(r.end), r.start.max(r.end));
            (start < lines).then(|| DiffLineRange {
                side: r.side,
                start,
                end: end.min(lines - 1),
            })
        });
        self.anchor.set(range.map(|r| (r.side, r.start as usize)));
        self.selection.set(range);
    }

    pub(crate) fn selected_text(&self) -> String {
        let Some(range) = self.selection.get_untracked() else {
            return String::new();
        };
        let st = self.st.borrow();
        let side = match range.side {
            DiffSide::Old => &st.old,
            DiffSide::New => &st.new,
        };
        let end = (range.end as usize).min(side.lines().saturating_sub(1));
        (range.start as usize..=end)
            .filter(|line| *line < side.lines())
            .map(|line| side.line(line))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether row `row`'s line of `side` (`None`: either side's) is
    /// selected.
    pub(crate) fn row_selected(&self, row: usize, side: Option<DiffSide>) -> bool {
        let Some(selection) = self.selection.get() else {
            return false;
        };
        if side.is_some_and(|s| s != selection.side) {
            return false;
        }
        let st = self.st.borrow();
        st.rows
            .get(row)
            .and_then(|r| line_at(r, selection.side))
            .is_some_and(|l| selection.start as usize <= l && l <= selection.end as usize)
    }

    /// Line `line` of `side` with its number and file, `None` past the
    /// side's last line.
    pub(crate) fn line_info(&self, side: DiffSide, line: usize) -> Option<DiffLine> {
        let st = self.st.borrow();
        let text = match side {
            DiffSide::Old => &st.old,
            DiffSide::New => &st.new,
        };
        (line < text.lines()).then(|| DiffLine {
            side,
            line: line as u32,
            number: text.number(line) as u64,
            file: st.files.file_of(side, line).map(|file| file as u32),
        })
    }

    fn line_number_press(&self, side: DiffSide, line: usize) {
        if let Some(info) = self.line_info(side, line) {
            self.emit(DiffViewEvent::LineNumberPress(info));
        }
    }

    // Hover and the add control.

    /// The pointer came over `part` of row `row`, of `side` (`None`: the
    /// side whose line the row shows, new before old).
    pub(crate) fn hover_in(&self, row: usize, part: HoverPart, side: Option<DiffSide>) {
        {
            let mut keys = self.hover_keys.borrow_mut();
            // Only one row is under the pointer: a row left unreported
            // (it scrolled away) is not.
            keys.retain(|(r, _)| *r == row);
            if !keys.contains(&(row, part)) {
                keys.push((row, part));
            }
        }
        let side = side.or_else(|| {
            let st = self.st.borrow();
            let r = st.rows.get(row)?;
            [DiffSide::New, DiffSide::Old]
                .into_iter()
                .find(|s| line_at(r, *s).is_some())
        });
        let Some(side) = side else {
            return;
        };
        if self.hover.get_untracked() != Some((row, side)) {
            self.hover.set(Some((row, side)));
        }
    }

    /// The pointer left `part` of row `row`. The hover ends a frame later
    /// unless it came over another: it may leave one before it enters the
    /// next.
    pub(crate) fn hover_out(&self, row: usize, part: HoverPart) {
        let empty = {
            let mut keys = self.hover_keys.borrow_mut();
            keys.retain(|key| *key != (row, part));
            keys.is_empty()
        };
        if !empty {
            return;
        }
        let dv = self.clone();
        spawn(async move {
            next_frame().await;
            if dv.hover_keys.borrow().is_empty() && dv.hover.get_untracked().is_some() {
                dv.hover.set(None);
            }
        });
    }

    /// Where the app's add control shows: the row and side, its render
    /// key and the lines it adds to. At the last selected line, for the
    /// selection, and at the hovered line when it is not selected.
    pub(crate) fn add_controls(&self) -> Vec<(usize, DiffSide, &'static str, DiffLineRange)> {
        if self.props.render_add_annotation.get().is_none() {
            return Vec::new();
        }
        self.rev.get();
        let selection = self.selection.get();
        let hover = self.hover.get();
        let st = self.st.borrow();
        let mut out = Vec::new();
        if let Some(selection) = selection
            && let Some(row) = st.row_of(selection.side, selection.end as usize)
        {
            out.push((row, selection.side, "add:selection", selection));
        }
        if let Some((row, side)) = hover
            && let Some(line) = st.rows.get(row).and_then(|r| line_at(r, side))
        {
            let selected = selection.is_some_and(|s| {
                s.side == side && s.start as usize <= line && line <= s.end as usize
            });
            if !selected {
                out.push((row, side, "add:hover", range(side, line, line)));
            }
        }
        out
    }

    // Geometry.

    /// The top of row `row`.
    pub(crate) fn row_top(&self, row: usize) -> Points {
        self.rev.get();
        self.geo.get();
        self.st.borrow().geometry.top(row)
    }

    /// The height of row `row`'s lines.
    pub(crate) fn row_height(&self, row: usize) -> Points {
        self.rev.get();
        self.geo.get();
        self.st.borrow().geometry.text_height(row)
    }

    /// The height of every row.
    pub(crate) fn rows_height(&self) -> Points {
        self.rev.get();
        self.geo.get();
        self.st.borrow().geometry.height()
    }

    /// A side's text box laid out `width` wide: lines wrap again when the
    /// columns that fit changed.
    pub(crate) fn text_box_laid_out(&self, width: Points) {
        {
            let mut st = self.st.borrow_mut();
            if (st.text_box - width).abs() < px(0.5) {
                return;
            }
            st.text_box = width;
            let columns = wrap_columns(self.props.soft_wrap.get_untracked(), width, st.column);
            if columns == st.wrap_columns {
                return;
            }
            st.wrap_columns = columns;
            st.measure_rows();
        }
        // The rows' lines change: their cells too.
        self.rev.update(|r| *r += 1);
    }

    /// Annotation `id` laid out `height` tall: the rows below it move.
    pub(crate) fn annotation_laid_out(&self, id: &SharedString, height: Points) {
        if !self.st.borrow_mut().update_annotation_height(id, height) {
            return;
        }
        // Coalesce bursts of `on_layout` callbacks from one layout pass into
        // one reactive geometry bump instead of cascading across every
        // annotation on each callback.
        if !self.geo_pending.replace(true) {
            let dv = self.clone();
            self.spawn(async move {
                if dv.geo_pending.replace(false) {
                    dv.geo.update(|g| *g += 1);
                }
            });
        }
    }

    /// The top of annotation `id`, `None` while it does not show.
    pub(crate) fn annotation_top(&self, id: &SharedString) -> Option<Points> {
        self.rev.get();
        self.geo.get();
        self.st.borrow().annotation_top(id)
    }

    // Scrolling.

    fn row_scroll_y(&self) -> Points {
        self.content_scroll_y.get_untracked() - self.content_inset_untracked().top
    }

    fn scroll_range_end(&self) -> Points {
        let inset = self.content_inset_untracked();
        (self.st.borrow().geometry.height() + inset.top + inset.bottom
            - self.viewport.get_untracked().height)
            .max(Points::ZERO)
    }

    /// Scrolls `y` (in row coordinates) to the top of the view (as far as the
    /// content goes), with an animation: to change `hunk`, which navigation
    /// goes on from. The offset it scrolls to.
    pub(crate) fn scroll_to_y(&self, y: Points, hunk: Option<usize>, animated: bool) -> Points {
        let top = self.content_inset_untracked().top;
        let offset = (y + top).clamp(Points::ZERO, self.scroll_range_end());
        self.nav.set(hunk.map(|hunk| Nav {
            hunk,
            y: offset,
            inset_top: top,
            reached: (self.content_scroll_y.get_untracked() - offset).abs() < px(1.0),
        }));
        self.vscroll.scroll_to(point(px(0.0), offset), animated);
        offset
    }

    /// Scrolls line `line` of `side`'s text (its row's lines, the
    /// annotations under it aside) to where `vertical` puts it, with an
    /// animation or at once; with `Nearest`, only when it is not in full
    /// view. Nothing while no row shows it.
    pub(crate) fn scroll_to_line(
        &self,
        side: DiffSide,
        line: usize,
        vertical: ScrollAlignment,
        animated: bool,
    ) {
        let (top, height) = {
            let st = self.st.borrow();
            let Some(row) = st.row_of(side, line) else {
                return;
            };
            (st.geometry.top(row), st.geometry.text_height(row))
        };
        // Insets scroll with the rows, but the controls they reserve stay over the viewport.
        let inset = self.content_inset_untracked();
        let view = self.viewport.get_untracked().height - inset.top - inset.bottom;
        if view <= Points::ZERO {
            return;
        }
        let scrolled = self.content_scroll_y.get_untracked();
        if let Some(y) = reveal_y(top, height, scrolled, view, vertical) {
            let offset = self.scroll_to_y(y - inset.top, None, animated);
            if !animated {
                // As `set_scroll_offset`: the rows in view follow now, and a
                // reveal right after this one places from here.
                self.content_scroll_y.set(offset);
            }
        }
    }

    /// The view scrolled to `y`: a navigation got there, or the user
    /// scrolled away from it (once it got there, or far on the way).
    pub(crate) fn scrolled_to(&self, y: Points) {
        let Some(mut nav) = self.nav.get() else {
            return;
        };
        if nav.inset_top != self.content_inset_untracked().top {
            self.nav.set(None);
            return;
        }
        let off = (nav.y - y).abs();
        if off < px(1.0) {
            nav.reached = true;
            self.nav.set(Some(nav));
        } else if nav.reached || off > self.viewport.get_untracked().height.max(px(1.0)) {
            self.nav.set(None);
        }
    }

    /// Reports where the rows are scrolled, their size and the
    /// viewport's (`onScroll`) once the view is laid out, and again
    /// whenever one of them changes.
    pub(crate) fn report_scroll(&self) {
        let dv = self.clone();
        let reported = std::cell::Cell::<Option<Scrolled>>::new(None);
        effect(move || {
            let inset = dv.content_inset();
            let offset = point(px(0.0), dv.content_scroll_y.get());
            let viewport = dv.viewport.get();
            let content = size(viewport.width, dv.rows_height() + inset.top + inset.bottom);
            if viewport == Size::default() {
                return;
            }
            let now = (offset, content, viewport);
            if reported.replace(Some(now)) != Some(now) {
                dv.emit(DiffViewEvent::Scroll(offset, content, viewport));
            }
        });
    }

    /// Reports where the changes are (`onHunkBoundsChange`) once the view
    /// is laid out, and again whenever a relayout or a new width moves or
    /// resizes one: the rows can keep their height while a change moves
    /// (one changed line becoming another), which `onScroll` cannot tell.
    pub(crate) fn report_hunk_bounds(&self) {
        let viewport = self.viewport;
        // A new height alone moves no change: only the width is read.
        let width = computed(move || viewport.get().width);
        let dv = self.clone();
        let reported = std::cell::RefCell::<Option<Vec<DiffHunkBounds>>>::new(None);
        effect(move || {
            dv.rev.get();
            dv.geo.get();
            let width = width.get();
            if viewport.get_untracked() == Size::default() {
                return;
            }
            let now = {
                let st = dv.st.borrow();
                hunk_bounds(&st.rows, &st.geometry, width, dv.content_inset())
            };
            if reported.borrow().as_ref() == Some(&now) {
                return;
            }
            *reported.borrow_mut() = Some(now.clone());
            dv.emit(DiffViewEvent::HunkBoundsChange(now));
        });
    }

    /// Reports the lines in view (`onVisibleRangeChange`) once the view is
    /// laid out, and again whenever a scroll, a resize or a relayout
    /// changes them: the rows in view are found first (`Geometry`, by
    /// binary search), and lines are listed only when those rows or the
    /// rows themselves changed, so a scroll within the same rows costs
    /// two searches.
    pub(crate) fn report_visible_range(&self) {
        let dv = self.clone();
        let rows_seen = std::cell::RefCell::<Option<(u64, u64, Range<usize>)>>::new(None);
        let reported = std::cell::RefCell::<Option<DiffVisibleRange>>::new(None);
        effect(move || {
            let rev = dv.rev.get();
            let geo = dv.geo.get();
            let y = dv.content_scroll_y.get() - dv.content_inset().top;
            let viewport = dv.viewport.get();
            if viewport == Size::default() {
                return;
            }
            let rows = rows_in_view(&dv.st.borrow().geometry, y, viewport.height);
            let seen = Some((rev, geo, rows.clone()));
            if *rows_seen.borrow() == seen {
                return;
            }
            *rows_seen.borrow_mut() = seen;
            let now = dv.st.borrow().visible_lines(rows);
            if reported.borrow().as_ref() == Some(&now) {
                return;
            }
            *reported.borrow_mut() = Some(now.clone());
            dv.emit(DiffViewEvent::VisibleRangeChange(now));
        });
    }

    pub(crate) fn visible_range(&self) -> DiffVisibleRange {
        let height = self.viewport.get_untracked().height;
        let st = self.st.borrow();
        let rows = rows_in_view(&st.geometry, self.row_scroll_y(), height);
        st.visible_lines(rows)
    }

    /// Scrolls `y` to the top of the view (as far as the content goes) at once.
    pub(crate) fn set_scroll_offset(&self, y: Points) {
        // The last scroll asked for wins over a jump still waiting.
        self.drop_pending_jump();
        let y = y.clamp(Points::ZERO, self.scroll_range_end());
        // The rows in view follow now; the scroll view reports `y` back.
        self.content_scroll_y.set(y);
        self.vscroll.scroll_to(point(px(0.0), y), false);
    }

    /// How far the content is scrolled.
    pub(crate) fn scroll_offset(&self) -> Point<Points> {
        point(px(0.0), self.content_scroll_y.get_untracked())
    }

    pub(crate) fn hunk_bounds(&self) -> Vec<DiffHunkBounds> {
        let width = self.viewport.get_untracked().width;
        let st = self.st.borrow();
        hunk_bounds(
            &st.rows,
            &st.geometry,
            width,
            self.content_inset_untracked(),
        )
    }

    fn spans(&self) -> Vec<(usize, Points, Points)> {
        let st = self.st.borrow();
        hunk_spans(&st.rows, &st.geometry)
    }

    /// The change after (`by` 1) or before (`by` -1) the last one
    /// navigated to, while the view is still there.
    fn nav_from(&self, spans: &[(usize, Points, Points)], by: isize) -> Option<usize> {
        let nav = self.nav.get()?;
        if nav.inset_top != self.content_inset_untracked().top {
            self.nav.set(None);
            return None;
        }
        let at = spans.iter().position(|(hunk, ..)| *hunk == nav.hunk)?;
        let len = spans.len() as isize;
        Some(spans[(at as isize + by).rem_euclid(len) as usize].0)
    }

    pub(crate) fn next_hunk(&self) -> Option<usize> {
        let spans = self.spans();
        let hunk = self
            .nav_from(&spans, 1)
            .or_else(|| next_of(&spans, self.row_scroll_y()))?;
        self.go_to_hunk(hunk);
        Some(hunk)
    }

    pub(crate) fn previous_hunk(&self) -> Option<usize> {
        let spans = self.spans();
        let hunk = self
            .nav_from(&spans, -1)
            .or_else(|| previous_of(&spans, self.row_scroll_y()))?;
        self.go_to_hunk(hunk);
        Some(hunk)
    }

    pub(crate) fn current_hunk(&self) -> Option<usize> {
        let spans = self.spans();
        self.nav_from(&spans, 0).or_else(|| {
            let height = self.viewport.get_untracked().height;
            current_of(&spans, self.row_scroll_y(), height)
        })
    }

    /// A split side scrolled sideways to `x`: the other follows.
    pub(crate) fn side_scrolled(&self, side: DiffSide, x: Points) {
        if !self.st.borrow().split || (x - self.hscroll_x.get()).abs() < px(0.5) {
            return;
        }
        self.hscroll_x.set(x);
        let follower = match side {
            DiffSide::Old => self.hscroll[1],
            DiffSide::New => self.hscroll[0],
        };
        follower.scroll_to(point(x, px(0.0)), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::layout::Kind;

    fn line(old: Option<usize>, new: Option<usize>, hunk: Option<usize>) -> Row {
        let kind = match (old, new, hunk) {
            (_, _, None) => Kind::Context,
            (Some(_), Some(_), _) => Kind::Modified,
            (Some(_), None, _) => Kind::Deleted,
            _ => Kind::Added,
        };
        Row::Line {
            old,
            new,
            kind,
            hunk,
        }
    }

    /// Context, hunk 0 (two rows), context, a separator, hunk 1.
    fn rows() -> Vec<Row> {
        vec![
            line(Some(0), Some(0), None),
            line(Some(1), None, Some(0)),
            line(None, Some(1), Some(0)),
            line(Some(2), Some(2), None),
            Row::Separator {
                gap: 1,
                lines: 10,
                first: false,
                last: false,
                header: None,
            },
            line(Some(13), Some(13), Some(1)),
        ]
    }

    #[test]
    fn ranges_are_in_order() {
        assert_eq!(
            range(DiffSide::Old, 7, 3),
            DiffLineRange {
                side: DiffSide::Old,
                start: 3,
                end: 7
            }
        );
        let rows = rows();
        assert_eq!(line_at(&rows[1], DiffSide::Old), Some(1));
        assert_eq!(line_at(&rows[1], DiffSide::New), None);
        assert_eq!(line_at(&rows[4], DiffSide::New), None);
    }

    #[test]
    fn hunks_span_their_rows() {
        let rows = rows();
        // Row 2 wraps into three lines.
        let geometry = Geometry::new(&[1, 1, 3, 1, 1, 1], &[], px(10.0));
        let spans = hunk_spans(&rows, &geometry);
        assert_eq!(
            spans,
            vec![(0, px(10.0), px(50.0)), (1, px(70.0), px(80.0))]
        );
    }

    #[test]
    fn hunk_bounds_cover_their_wrapped_rows() {
        let rows = rows();
        // Row 2 wraps into three lines, and an annotation of 15 is under
        // row 5.
        let mut extra = vec![Points::ZERO; 6];
        extra[5] = px(15.0);
        let geometry = Geometry::new(&[1, 1, 3, 1, 1, 1], &extra, px(10.0));
        let marks = hunk_bounds(&rows, &geometry, px(300.0), EdgeInsets::default());
        let got: Vec<_> = marks.iter().map(|m| (m.index, m.bounds)).collect();
        assert_eq!(
            got,
            vec![
                (
                    0,
                    bounds(point(px(0.0), px(10.0)), size(px(300.0), px(40.0)))
                ),
                (
                    1,
                    bounds(point(px(0.0), px(70.0)), size(px(300.0), px(25.0)))
                ),
            ]
        );
        assert_eq!(
            hunk_bounds(&[], &Geometry::default(), px(300.0), EdgeInsets::default()),
            Vec::new()
        );
    }

    #[test]
    fn hunk_bounds_use_the_inset_scroll_content_coordinates() {
        let geometry = Geometry::new(&[1; 6], &[], px(10.0));
        let inset = EdgeInsets {
            top: px(90.0),
            right: px(16.0),
            bottom: px(40.0),
            left: px(12.0),
        };
        let content_height = geometry.height() + inset.top + inset.bottom;
        let marks = hunk_bounds(&rows(), &geometry, px(300.0), inset);
        assert_eq!(
            marks[0].bounds.origin,
            point(inset.left, inset.top + px(10.0))
        );
        assert_eq!(
            marks[0].bounds.size.width,
            px(300.0) - inset.left - inset.right
        );
        let last = marks.last().unwrap().bounds;
        assert_eq!(
            last.origin.y + last.size.height + inset.bottom,
            content_height
        );
    }

    #[test]
    fn navigation_moves_from_the_top_of_the_view() {
        let spans = vec![(0, px(10.0), px(50.0)), (1, px(70.0), px(80.0))];
        assert_eq!(next_of(&spans, px(0.0)), Some(0));
        // At a change's top, the next is the one after it.
        assert_eq!(next_of(&spans, px(10.0)), Some(1));
        // After the last, the first.
        assert_eq!(next_of(&spans, px(70.0)), Some(0));
        assert_eq!(previous_of(&spans, px(70.0)), Some(0));
        assert_eq!(previous_of(&spans, px(100.0)), Some(1));
        // Before the first, the last.
        assert_eq!(previous_of(&spans, px(10.0)), Some(1));
        assert_eq!(next_of(&[], px(0.0)), None);
        assert_eq!(previous_of(&[], px(0.0)), None);
    }

    #[test]
    fn the_current_change_is_at_the_top_or_in_view() {
        let spans = vec![(0, px(10.0), px(50.0)), (1, px(70.0), px(80.0))];
        assert_eq!(current_of(&spans, px(20.0), px(100.0)), Some(0));
        assert_eq!(current_of(&spans, px(55.0), px(100.0)), Some(1));
        assert_eq!(current_of(&spans, px(0.0), px(5.0)), None);
        assert_eq!(current_of(&spans, px(90.0), px(100.0)), None);
    }

    #[test]
    fn rows_in_view_include_partly_shown_rows_only() {
        // Rows of 10, the second with 15 of annotations under it.
        let geometry = Geometry::new(&[1; 5], &[px(0.0), px(15.0)], px(10.0));
        assert_eq!(rows_in_view(&geometry, px(0.0), px(20.0)), 0..2);
        // Row 2 starts at 35: a viewport ending there does not show it.
        assert_eq!(rows_in_view(&geometry, px(5.0), px(30.0)), 0..2);
        assert_eq!(rows_in_view(&geometry, px(5.0), px(31.0)), 0..3);
        // Above the rows (a content inset) and past them.
        assert_eq!(rows_in_view(&geometry, px(-30.0), px(40.0)), 0..1);
        assert_eq!(rows_in_view(&geometry, px(-30.0), px(30.0)), 0..0);
        assert_eq!(rows_in_view(&geometry, px(60.0), px(20.0)), 4..5);
        assert_eq!(rows_in_view(&geometry, px(65.0), px(20.0)), 0..0);
        // Not laid out, or no rows.
        assert_eq!(rows_in_view(&geometry, px(0.0), px(0.0)), 0..0);
        assert_eq!(rows_in_view(&Geometry::default(), px(0.0), px(100.0)), 0..0);
    }
}
