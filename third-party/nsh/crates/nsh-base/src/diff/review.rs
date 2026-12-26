//! What a reviewer does in a diff view besides reading: selecting lines on
//! their numbers (a press, a drag with the mouse, a Shift-press), the app's
//! annotations under lines and its control to add one, moving from change
//! to change, the split sides scrolling sideways together, and the text
//! box's width that soft wrap follows.

use std::{ops::Range, time::Duration};

use nsh_core::prelude::*;

use super::{
    DiffHunkBounds, DiffLine, DiffLineRange, DiffSide, DiffViewEvent, DiffVisibleRange,
    controller::{Dv, line_at, wrap_columns},
    files,
    geometry::Geometry,
    layout::{self, Row},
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

/// Where a scroll aims: a place of the rows, which moves while the
/// annotations above it show (each takes the height it lays out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Target {
    /// The top of a change.
    Hunk(usize),
    /// The top of a file's header.
    File(usize),
    /// The end of the rows.
    End,
    /// A line of a side's text (`revealLine`): its top, `above` below the
    /// top of the view where the reveal put it.
    Line {
        side: DiffSide,
        line: usize,
        above: Points,
    },
}

/// How long the rows stay as they are, with the view on its target, before
/// the aim at it ends.
const AIM_QUIET: Duration = Duration::from_millis(500);

/// A scroll to a target: the view aims at it again when the rows move,
/// and goes on from a change (not from where it is: a change near the end
/// may not reach the top) until the user scrolls away.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Nav {
    /// Where it scrolls to.
    target: Target,
    /// Where the view scrolls to, in content coordinates.
    y: Points,
    /// Top inset when the navigation started; an inset change shifts hunks
    /// relative to the viewport, invalidating this cached target.
    inset_top: Points,
    /// The view is there now (an animation on its way is not).
    reached: bool,
    /// It scrolls with an animation: the view aims at the target again the
    /// same way while it is on its way.
    animated: bool,
    /// The view aims at the target again when the rows move. Until the
    /// view is there and no card changed the rows for [`AIM_QUIET`] (the
    /// cards near the target change them as they show and render): then the
    /// rows moving never scrolls it back, wherever the user (or a key, or a
    /// bar) took it.
    aim: bool,
    /// The offset the view last reported (or was set to): a report of the
    /// same offset is no movement of the view.
    seen: Points,
}

impl Nav {
    /// The change it went to, `None` for another target.
    fn hunk(&self) -> Option<usize> {
        match self.target {
            Target::Hunk(hunk) => Some(hunk),
            _ => None,
        }
    }
}

/// The row at the top of the view before the rows move, and where its top
/// was.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TopRow {
    row: usize,
    top: Points,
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
        self.end_nav();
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
            // What the annotations measured was at the width before.
            st.widths_changed();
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

    /// Annotation `id` laid out `height` tall: the rows below it move, once
    /// every annotation of the layout pass has said how tall it is (each
    /// would place the rows again, all of them). The view stays where it
    /// was: on the target it scrolled to, else on the row at its top.
    pub(crate) fn annotation_laid_out(&self, id: &SharedString, height: Points) {
        // While the view aims, a card laid out empty is one whose content
        // is not there yet.
        let aims = self.nav.get().is_some_and(|nav| nav.aim);
        if self.st.borrow_mut().annotation_height(id, height, aims) {
            self.place_reported_after_render();
        }
    }

    /// The aim at the target ends once the view has been on it for
    /// [`AIM_QUIET`] with no card changing the rows (the app makes the
    /// cards of the rows the scroll brought after it, and renders their
    /// content later still): what comes after (a card the app changes, a
    /// scroll nobody told this view of) moves the rows, never the view.
    /// Called when the view reaches its target and when a card moved the
    /// rows: each starts the time again (the one before is of no use).
    pub(crate) fn aim_waits_for_quiet(&self) {
        let generation = self.aim_quiet.get().wrapping_add(1);
        self.aim_quiet.set(generation);
        if !self.nav.get().is_some_and(|nav| nav.aim && nav.reached) {
            return;
        }
        let dv = self.clone();
        self.spawn(async move {
            timer(AIM_QUIET).await;
            if dv.aim_quiet.get() != generation {
                return;
            }
            if dv.nav.get().is_some_and(|nav| nav.reached) {
                dv.end_aim();
            }
        });
    }

    /// The view got on its target: with no annotations there is no card to
    /// wait for, and the aim ends at once.
    fn target_reached(&self) {
        if self.nav.get().is_some_and(|nav| nav.aim && nav.reached)
            && self.st.borrow().annotations.is_empty()
        {
            self.end_aim();
        } else {
            self.aim_waits_for_quiet();
        }
    }

    /// The aim ends, the navigation stays (the selected change, the place
    /// the view is at): the empty wrappers held are the heights of their
    /// cards now.
    pub(crate) fn end_aim(&self) {
        let Some(mut nav) = self.nav.get().filter(|nav| nav.aim) else {
            return;
        };
        nav.aim = false;
        self.nav.set(Some(nav));
        self.release_empties();
    }

    /// The navigation ends, however it does: what the aim held is released.
    pub(crate) fn end_nav(&self) {
        self.nav.set(None);
        self.release_empties();
    }

    fn release_empties(&self) {
        if self.st.borrow_mut().empties_released() {
            self.place_reported_after_render();
        }
    }

    /// Whether a change from `row` down moves what the aim aims at: the
    /// rows at or above the target line and the top row of the view. A card
    /// fully below them moves neither.
    fn moves_aim(&self, row: usize, top_row: Option<TopRow>) -> bool {
        let Some(nav) = self.nav.get().filter(|nav| nav.aim) else {
            return false;
        };
        let st = self.st.borrow();
        let target = match nav.target {
            Target::Hunk(index) => layout::hunk_row(&st.rows, index),
            Target::File(index) => files::file_row(&st.rows, index),
            Target::End => Some(usize::MAX),
            Target::Line { side, line, .. } => st.row_of(side, line),
        };
        let last = target
            .unwrap_or(usize::MAX)
            .max(top_row.map_or(0, |top| top.row));
        row <= last
    }

    fn place_reported_after_render(&self) {
        let dv = self.clone();
        nsh_core::element::after_render(move || {
            // The view can be taken down in the same update.
            if dv.geo.try_get().is_none() {
                return;
            }
            let top_row = dv.top_row();
            let placed = dv.st.borrow_mut().place_reported();
            if placed {
                let from = dv.st.borrow_mut().moved_from.take();
                dv.geo.update(|g| *g += 1);
                dv.rows_moved(top_row);
                // Only a change that moves the target or the top row starts
                // the 500 ms again (a target the end of the range clamps
                // anew, because a card below it changed, does not).
                if from.is_some_and(|row| dv.moves_aim(row, top_row)) {
                    dv.aim_waits_for_quiet();
                }
            }
        });
    }

    /// The row at the top of the view (none while the view is at the very
    /// top, which no row moving above it changes).
    pub(crate) fn top_row(&self) -> Option<TopRow> {
        let y = self.row_scroll_y();
        if y <= Points::ZERO {
            return None;
        }
        let st = self.st.borrow();
        let row = st.geometry.row_at(y);
        Some(TopRow {
            row,
            top: st.geometry.top(row),
        })
    }

    /// The rows moved (annotations showed with another height than the
    /// rows took for them, or went): the row that was at the top of the view
    /// stays there, and the view aims at its target again.
    ///
    /// The row stays through a relative scroll, which keeps what is going
    /// on: the user's drag or glide goes on, and an animation on its way
    /// lands where the content is now (a scroll to an offset would end them).
    /// The aim comes after it, as an animation if the navigation is one: the
    /// platform starts it from the offset the rows were kept at.
    pub(crate) fn rows_moved(&self, top_row: Option<TopRow>) {
        let moved = top_row.map_or(Points::ZERO, |top_row| {
            self.st.borrow().geometry.top(top_row.row) - top_row.top
        });
        let mut nav = self.nav.get();
        if moved.abs() >= px(0.5) {
            // The rows in view follow now; the scroll view reports the
            // offset back.
            self.content_scroll_y
                .set(self.content_scroll_y.get_untracked() + moved);
            self.vscroll.scroll_by(point(px(0.0), moved));
            if let Some(on) = nav.as_mut() {
                on.y += moved;
                on.seen += moved;
                self.nav.set(Some(*on));
            }
        }
        // The aim ended: the rows moved, the view stays with its content.
        let Some(on) = nav.filter(|on| on.aim) else {
            return;
        };
        let target = (on.inset_top == self.content_inset_untracked().top)
            .then(|| self.target_offset(on.target))
            .flatten();
        match target {
            // The target is not where the view aims: aim again, from where
            // the rows are. An animation on its way aims at the new place as
            // one: an instant scroll would cut it short.
            Some(offset) if (offset - on.y).abs() >= px(0.5) => {
                self.aim_at(on.target, offset, on.animated && !on.reached);
            }
            Some(_) => {}
            // A target that is gone (its change collapsed, an inset
            // that changed) aims at nothing.
            None => self.end_nav(),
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

    /// Where the view scrolls to for `target`, in content coordinates:
    /// its top at the top of the view, as far as the content goes. `None`
    /// when the rows have no such place.
    fn target_offset(&self, target: Target) -> Option<Points> {
        let y = {
            let st = self.st.borrow();
            match target {
                Target::Hunk(index) => st.geometry.top(layout::hunk_row(&st.rows, index)?),
                Target::File(index) => st.geometry.top(files::file_row(&st.rows, index)?),
                Target::End => return Some(self.scroll_range_end()),
                Target::Line { side, line, above } => {
                    st.geometry.top(st.row_of(side, line)?) - above
                }
            }
        };
        let top = self.content_inset_untracked().top;
        Some((y + top).clamp(Points::ZERO, self.scroll_range_end()))
    }

    /// Scrolls to `target`, with an animation or at once. The view goes
    /// on from a change it went to, and aims at the target again while the
    /// rows move (`rows_moved`), until the user scrolls away.
    ///
    /// A new target: the navigation before it ends first, and releases the
    /// heights it held.
    pub(crate) fn scroll_to_target(&self, target: Target, animated: bool) -> Option<Points> {
        let offset = self.target_offset(target)?;
        self.end_nav();
        self.aim_at(target, offset, animated);
        Some(offset)
    }

    /// The view aims at `target` (at `offset`): the navigation going on
    /// keeps what it holds (the same target, its rows moved). The 500 ms
    /// start when the view gets on it; a change that moves the rows starts
    /// them again itself (`place_reported_after_render`).
    fn aim_at(&self, target: Target, offset: Points, animated: bool) {
        let was_reached = self.nav.get().is_some_and(|nav| nav.reached);
        let at = self.content_scroll_y.get_untracked();
        // A target the view was on stays reached when only its place under
        // the end of the range moved: the 500 ms go on (a report of the
        // clamped offset is not an arrival).
        let reached = was_reached || (at - offset).abs() < px(1.0);
        self.nav.set(Some(Nav {
            target,
            y: offset,
            inset_top: self.content_inset_untracked().top,
            reached,
            animated,
            aim: true,
            seen: at,
        }));
        // Without an animation the rows in view follow now; the scroll view
        // reports the offset back.
        if !animated {
            self.content_scroll_y.set(offset);
        }
        self.vscroll.scroll_to(point(px(0.0), offset), animated);
        if reached && !was_reached {
            self.target_reached();
        }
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
        // Insets scroll with the rows, while the controls they reserve stay over the viewport.
        let inset = self.content_inset_untracked();
        let view = self.viewport.get_untracked().height - inset.top - inset.bottom;
        if view <= Points::ZERO {
            return;
        }
        let scrolled = self.content_scroll_y.get_untracked();
        if let Some(y) = reveal_y(top, height, scrolled, view, vertical) {
            // The line is a target, as a change is: the view aims at it again
            // while the annotations above it show.
            let target = Target::Line {
                side,
                line,
                above: top - y + inset.top,
            };
            if let Some(offset) = self.scroll_to_target(target, animated)
                && !animated
            {
                // As `set_scroll_offset`: the rows in view follow now, and a
                // reveal right after this one places from here.
                self.content_scroll_y.set(offset);
            }
        }
    }

    /// The user scrolls the view (a drag, a touchpad, the wheel): the
    /// navigation aims no more, it would pull against the hand. It ends when
    /// the view reports another offset (`scrolled_to`): a wheel that moves
    /// nothing (at the end of the rows) keeps the selected change.
    pub(crate) fn user_scrolled(&self) {
        self.end_aim();
    }

    /// The view scrolled to `y`: whether it is on the target of the
    /// navigation (an animation on its way is not).
    pub(crate) fn scrolled_to(&self, y: Points) {
        let Some(mut nav) = self.nav.get() else {
            return;
        };
        if nav.inset_top != self.content_inset_untracked().top {
            self.end_nav();
            return;
        }
        let reached = (nav.y - y).abs() < px(1.0);
        let moved = (nav.seen - y).abs() >= px(0.5);
        nav.seen = y;
        // The view left the target it reached (a key, a bar, a report of
        // the platform), the aim running or not: the navigation is over, and
        // the next change counts from the view where it is.
        if !reached && nav.reached {
            self.end_nav();
            return;
        }
        if nav.aim {
            // A report farther than the view is tall from a target the view
            // did not reach: the view went elsewhere, unless the navigation's
            // own animation is on its way (its first report is the offset it
            // starts from, wherever the target is).
            if !reached
                && !nav.reached
                && !nav.animated
                && (nav.y - y).abs() > self.viewport.get_untracked().height.max(px(1.0))
            {
                self.end_nav();
                return;
            }
        } else if moved {
            // The aim is over (the user's hand): the navigation is over when
            // the view moved, and only then, wherever the target is.
            self.end_nav();
            return;
        }
        let was_reached = nav.reached;
        nav.reached = reached;
        self.nav.set(Some(nav));
        if reached && !was_reached {
            self.target_reached();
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
        let end = self.scroll_range_end();
        let reached =
            (self.content_scroll_y.get_untracked() - y.clamp(Points::ZERO, end)).abs() < px(1.0);
        // As far as the rows go: the end moves while annotations that did
        // not show take the height they lay out, and the view follows it.
        let to_end = end > Points::ZERO && y >= end;
        let y = y.clamp(Points::ZERO, end);
        if to_end {
            self.end_nav();
            self.nav.set(Some(Nav {
                target: Target::End,
                y,
                inset_top: self.content_inset_untracked().top,
                reached,
                animated: false,
                aim: true,
                seen: y,
            }));
        } else if self.nav.get().is_some() {
            self.end_nav();
        }
        // The rows in view follow now; the scroll view reports `y` back.
        self.content_scroll_y.set(y);
        self.vscroll.scroll_to(point(px(0.0), y), false);
        if to_end {
            self.target_reached();
        }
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
            self.end_nav();
            return None;
        }
        let at = spans
            .iter()
            .position(|(hunk, ..)| Some(*hunk) == nav.hunk())?;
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
