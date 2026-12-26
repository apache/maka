//! The editor's view: a vertical scroll view of a row of the gutter and
//! the text area (a horizontal scroll view without soft wrap), whose box
//! of rows holds, from back to front, the line backgrounds, indent guides,
//! search matches, selections, the rows of text, diagnostics' marks, the
//! carets and the sink. Only the rows in view (and a few around them) are
//! made, each a text whose spans are highlighted tokens (and, at the
//! primary caret, what an input method is composing). The app's blocks in
//! view lie over the rows' box in the scroll view, beside it rather than in
//! it, holding what `renderBlock` renders.
//!
//! The gutter and the rows' box are each two trees in the scroll views: one
//! that takes the pointer (`Layer::Hit`) and, over it, one that shows
//! (`Layer::Paint`). Both are the scroll views' content, so the platforms
//! move the text, its backgrounds and the blocks together in the frame they
//! scroll.

use std::sync::Arc;

use nsh_core::{
    element::{ContextMenuEvent, Cursor, EventKind, EventPayload, Style},
    prelude::*,
};

use super::{
    EditorBlock, EditorDecoration, EditorDiagnosticSeverity, EditorLineNumbers, EditorPart,
    EditorProps,
    controller::Ed,
    line_numbers::LineNumbers,
    state::{
        GutterMark, GutterPlace, RowContent, RulerMark, ShownBlock, SpanFont, SpanLabel, SpanTags,
    },
};
use crate::{
    input,
    text_view::{merge_styles, state_part_style},
    theme,
};

/// The width of a caret.
pub(crate) const CARET_WIDTH: f32 = 2.0;
/// The thickness of a diagnostic's underline, as GPUI Kit draws it.
const MARK_HEIGHT: f32 = 1.0;

/// Search matches' background (amber), and the current match's.
const MATCH: AdaptiveColor = AdaptiveColor::rgb(0xfbbf24, 0xd97706);
/// A warning's mark (amber).
const WARNING: AdaptiveColor = AdaptiveColor::rgb(0xd97706, 0xfbbf24);
/// An information's mark (blue).
const INFO: AdaptiveColor = AdaptiveColor::rgb(0x2563eb, 0x60a5fa);

/// `el` with part `part`'s classes and style, which follow the props.
pub(crate) fn part<E: Element>(el: E, props: EditorProps, part: EditorPart) -> E {
    el.app_class(move || props.classes.with(|c| c.get(part).cloned()))
        .inline_style(move || {
            props
                .styles
                .with(|s| s.get(part).cloned().unwrap_or_default())
        })
}

/// `el` with the classes and styles of `parts`, in order (later parts
/// win).
pub(crate) fn parts<E: Element>(el: E, props: EditorProps, list: &'static [EditorPart]) -> E {
    el.app_class(move || {
        props.classes.with(|c| {
            let joined: Vec<&str> = list
                .iter()
                .filter_map(|p| c.get(*p).map(|s| s.as_str()))
                .collect();
            (!joined.is_empty()).then(|| SharedString::from(joined.join(" ")))
        })
    })
    .inline_style(move || {
        props
            .styles
            .with(|s| merge_styles(list.iter().filter_map(|p| s.get(*p))))
    })
}

/// The editor.
pub(crate) fn render(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    let vscroll_ed = ed.clone();
    let layout_ed = ed.clone();
    let place_ed = ed.clone();
    let grow_ed = ed.clone();
    let content_ed = ed.clone();
    let pointer = GutterPointer {
        hover: signal(None),
        pressed: signal(None),
    };
    view()
        .element_ref(&ed.hooks.outer)
        .on_layout(move |b: &Bounds<Points>| {
            place_ed.box_height.set(b.size.height);
            place_ed.measure_place();
        })
        .relative()
        .overflow_hidden()
        .h(move || match grow_height(&grow_ed) {
            Some(height) => Length::from(height),
            None => Length::Auto,
        })
        .text_color(move || theme().foreground)
        // The app's own font: the core grows it by the user's text size, as
        // the controller's `drawn_font` measures it.
        .font_family(move || super::controller::font_family(props.font_family.get()))
        .text_size(move || Length::from(props.font_size.get()))
        .line_height(move || {
            nsh_core::LineHeight::from(crate::terminal::row_height(props.line_height.get()))
        })
        .child(
            scroll()
                .element_ref(&ed.vscroll)
                .absolute()
                .inset_0()
                // The editor's own taps keep its keyboard, as `RichEditor`'s:
                // its caret sink is a 1 px input under no tap, so Android's
                // scroll views took a tap on the text, to place the caret or
                // to focus the editor from another field, as one outside the
                // input that only dismisses the keyboard.
                .keyboard_taps(KeyboardTaps::Always)
                .scrollbar_inset(move || super::layout::bar_inset(props.scrollbar_inset.get()))
                .on_scroll(move |e: &ScrollEvent| {
                    vscroll_ed.on_scroll(e.offset.y);
                    vscroll_ed.viewport.set(e.size);
                    // Lines scrolled into view far past the parse are guessed.
                    vscroll_ed.schedule_highlight();
                })
                .on_layout(move |b: &Bounds<Points>| {
                    layout_ed.viewport.set(b.size);
                    layout_ed.reveal_pending();
                })
                .child(
                    view()
                        .flex_row()
                        .items_stretch()
                        .on_layout(move |b: &Bounds<Points>| {
                            content_ed.content_height.set(b.size.height);
                            // A line owed at the top is clamped to it.
                            content_ed.reveal_pending();
                        })
                        .child(gutter(ed.clone(), pointer))
                        .child(text_area(ed.clone())),
                ),
        )
        .child(overview_ruler(ed.clone()))
        .child(super::completion::menu(ed.clone()))
        .child(sink(ed))
}

/// Which of the editor's two trees a part is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    /// In the scroll views: the active-line backgrounds and what the
    /// pointer, wheel, scroll bars and touches reach (the platforms scroll it).
    Hit,
    /// Over the hit tree in the scroll views, receiving no pointer: what
    /// shows. Its views keep their handlers for the tests that press them
    /// by what they show.
    Paint,
}

/// The fold marker the pointer is over and the one pressed (display rows):
/// the hit tree's markers take the pointer, the painted ones show it.
#[derive(Clone, Copy)]
struct GutterPointer {
    hover: Signal<Option<usize>>,
    pressed: Signal<Option<usize>>,
}

/// The gutter: line numbers and fold markers of the rows in view.
fn gutter(ed: Ed, pointer: GutterPointer) -> impl IntoElement {
    let props = ed.props;
    // The strip of decorations' marks, before the line numbers.
    let strip_width = {
        let ed = ed.clone();
        let width = computed(move || {
            ed.marks_rev.get();
            if ed.st.borrow().has_gutter_marks() {
                props.gutter_decorations_width.get()
            } else {
                px(0.0)
            }
        });
        move || width.get()
    };
    // Memos: every row reads them, and an edit would measure the digit
    // again for each.
    let numbers = LineNumbers::new(&ed);
    let number_width = move || numbers.width.get();
    let shown = move || number_width() > px(0.0) || props.folding.get() || strip_width() > px(0.0);
    let fold_width = {
        let ed = ed.clone();
        let width = computed(move || {
            if !props.folding.get() {
                return px(0.0);
            }
            ed.text_rev.get();
            ed.st.borrow().line_height()
        });
        move || width.get()
    };
    // The rows move sideways as the gutter's width changes.
    let place_ed = ed.clone();
    effect(move || {
        let _ = (strip_width(), numbers.width.get(), fold_width());
        place_ed.measure_place();
    });
    let height = {
        let ed = ed.clone();
        move || rows_height(&ed)
    };
    let rows = visible_rows(ed.clone());
    let top = ed.rows_top;
    when(shown, move || {
        let height = height.clone();
        let row_ed = ed.clone();
        let paint_ed = ed.clone();
        let press_ed = ed.clone();
        // What shows, over the markers that take the pointer.
        let painted = view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::None)
            .child(each(
                rows,
                |slot: &(usize, usize)| slot.0,
                move |slot, _| {
                    gutter_row(
                        paint_ed.clone(),
                        slot,
                        strip_width,
                        numbers,
                        fold_width,
                        pointer,
                    )
                },
            ));
        // A press on a number reports its line; the markers take presses
        // of their own. The pointer's only: Tab goes into the text.
        let inner = view()
            .relative()
            .mt(move || Length::from(top.get()))
            .w(move || Length::from(strip_width() + number_width() + fold_width()))
            .h(move || Length::from(height()))
            .focusable(false)
            .on(EventKind::Press, move |p: &EventPayload| {
                let EventPayload::Press(e) = p else { return };
                let x = e.position.x - strip_width();
                if x < px(0.0) || x >= numbers.width.get_untracked() {
                    return;
                }
                let row = {
                    let st = press_ed.st.borrow();
                    let row = st.display.row_at_y(e.position.y);
                    // Beside a block the gutter is empty.
                    let text = e.position.y < st.display.rows_height()
                        && !st.display.in_block_room(e.position.y);
                    text.then_some(row)
                };
                if let Some(row) = row {
                    press_ed.line_number_press(row);
                }
            })
            .child(each(
                rows,
                |slot: &(usize, usize)| slot.0,
                move |slot, _| {
                    fold_hit(
                        row_ed.clone(),
                        slot,
                        strip_width,
                        number_width,
                        fold_width,
                        pointer,
                    )
                },
            ))
            .child(painted);
        part(
            view().flex_none().pl(px(12.0)).pr(px(4.0)),
            props,
            EditorPart::Gutter,
        )
        .child(inner)
    })
}

/// The decorations' marks in the strip of display row `slot`'s gutter.
fn gutter_marks(
    ed: Ed,
    slot: ReadSignal<(usize, usize)>,
    strip_width: impl Fn() -> Points + Clone + 'static,
) -> impl IntoElement {
    let marks = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            ed.marks_rev.get();
            let row = slot.get().1;
            ed.st.borrow().gutter_marks(row)
        })
    };
    each(
        marks,
        |m: &GutterMark| (m.item, m.place),
        move |m, _| {
            let mark = m.get_untracked();
            let strip_width = strip_width.clone();
            let el = view()
                .absolute()
                .left_0()
                .w(move || Length::from(strip_width()))
                .bg(move || theme().foreground)
                .pointer_events(PointerEvents::None);
            // A boundary is a line across the strip, astride the rows'
            // edge.
            let el = match mark.place {
                GutterPlace::Row => el.top_0().bottom_0(),
                GutterPlace::Top => el.top(px(-1.0)).h(px(2.0)),
                GutterPlace::Bottom => el.bottom(px(-1.0)).h(px(2.0)),
            };
            decoration_mark(el, ed.clone(), mark.item, |d| {
                d.gutter
                    .as_ref()
                    .map(|g| (g.class.clone(), g.style.clone()))
            })
        },
    )
}

/// The class and style the app gave a decoration's mark.
type MarkLook = (Option<SharedString>, Option<Style>);

/// `el` with the class and style the app gave decoration `item`'s mark
/// (`mark` picks which).
fn decoration_mark<E: Element>(
    el: E,
    ed: Ed,
    item: usize,
    mark: fn(&super::EditorDecoration) -> Option<MarkLook>,
) -> E {
    let style_ed = ed.clone();
    el.app_class(move || {
        ed.marks_rev.get();
        let st = ed.st.borrow();
        st.decoration_items
            .get(item)
            .and_then(mark)
            .and_then(|m| m.0)
    })
    .inline_style(move || {
        style_ed.marks_rev.get();
        let st = style_ed.st.borrow();
        st.decoration_items
            .get(item)
            .and_then(mark)
            .and_then(|m| m.1)
            .unwrap_or_default()
    })
}

/// The overview ruler's width, a scroll bar's (Monaco's).
const RULER_WIDTH: f32 = 14.0;

/// The overview ruler: along the editor's right edge (within its
/// `scrollbarInset`, as the vertical bar), over the text, the
/// decorations' marks at their rows' places in the whole text.
fn overview_ruler(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    let shown = {
        let ed = ed.clone();
        computed(move || {
            ed.marks_rev.get();
            ed.st.borrow().has_overview_ruler_marks()
        })
    };
    when(
        move || shown.get(),
        move || {
            // Their rows change only with the decorations, the text, the
            // folds and the wrapping, not with scrolling.
            let marks = {
                let ed = ed.clone();
                computed(move || {
                    ed.text_rev.get();
                    ed.marks_rev.get();
                    ed.st.borrow().overview_ruler_marks()
                })
            };
            let ed = ed.clone();
            // The vertical scroll bar's track: within the editor's
            // `scrollbarInset`, as the bar is.
            let inset = move || super::layout::bar_inset(props.scrollbar_inset.get());
            part(
                view()
                    .absolute()
                    .top(move || Length::from(inset().top))
                    .bottom(move || Length::from(inset().bottom))
                    .right(move || Length::from(inset().right))
                    // A scroll bar's width, the part's to change: the
                    // lanes are shares of it.
                    .w(px(RULER_WIDTH))
                    .pointer_events(PointerEvents::None),
                props,
                EditorPart::OverviewRuler,
            )
            .child(each(
                marks,
                |m: &RulerMark| m.item,
                move |m, _| {
                    let item = m.get_untracked().item;
                    let place = {
                        let ed = ed.clone();
                        computed(move || ruler_place(&ed, &m.get()))
                    };
                    let lane = {
                        let ed = ed.clone();
                        computed(move || {
                            ed.marks_rev.get();
                            let st = ed.st.borrow();
                            let lane = st
                                .decoration_items
                                .get(item)
                                .and_then(|d| d.overview_ruler.as_ref())
                                .map(|r| r.lane)
                                .unwrap_or_default();
                            super::layout::ruler_lane(lane)
                        })
                    };
                    let el = view()
                        .absolute()
                        .left(move || Length::from(relative(lane.get().0)))
                        .w(move || Length::from(relative(lane.get().1)))
                        .top(move || Length::from(place.get().0))
                        .h(move || Length::from(place.get().1))
                        .bg(move || theme().foreground);
                    decoration_mark(el, ed.clone(), item, |d| {
                        d.overview_ruler
                            .as_ref()
                            .map(|r| (r.class.clone(), r.style.clone()))
                    })
                },
            ))
        },
    )
}

/// Where a mark is down the overview ruler: its top and height.
fn ruler_place(ed: &Ed, mark: &RulerMark) -> (Points, Points) {
    let inset = super::layout::bar_inset(ed.props.scrollbar_inset.get());
    let track = (ed.viewport.get().height - inset.top - inset.bottom).max(px(0.0));
    let (top, bottom) = {
        ed.text_rev.get();
        let st = ed.st.borrow();
        (
            st.display.row_top(mark.rows.start),
            st.display.row_top(mark.rows.end),
        )
    };
    super::layout::ruler_place(top, bottom - top, rows_height(ed), track)
}

/// The top and height of display row `row` in the rows' box, with the
/// text's layout.
fn row_box(ed: &Ed, row: usize) -> (Points, Points) {
    ed.text_rev.get();
    let st = ed.st.borrow();
    (st.display.row_top(row), st.display.row_height(row))
}

/// What takes the pointer for the fold marker of the display row in
/// `slot`, when it has one: a clear box over the painted marker.
fn fold_hit(
    ed: Ed,
    slot: ReadSignal<(usize, usize)>,
    strip_width: impl Fn() -> Points + Clone + 'static,
    number_width: impl Fn() -> Points + Clone + 'static,
    fold_width: impl Fn() -> Points + Clone + 'static,
    pointer: GutterPointer,
) -> impl IntoElement {
    let props = ed.props;
    let folds = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            let row = slot.get().1;
            props.folding.get() && ed.st.borrow().row_has_fold(row)
        })
    };
    let row = move || slot.get_untracked().1;
    when(
        move || folds.get(),
        move || {
            let ed = ed.clone();
            let (strip_width, number_width, fold_width) = (
                strip_width.clone(),
                number_width.clone(),
                fold_width.clone(),
            );
            let place = {
                let ed = ed.clone();
                computed(move || row_box(&ed, slot.get().1))
            };
            view()
                .absolute()
                .left(move || Length::from(strip_width() + number_width()))
                .top(move || Length::from(place.get().0))
                .w(move || Length::from(fold_width()))
                .h(move || Length::from(place.get().1))
                .on_mouse_enter(move |_: &MouseEvent| pointer.hover.set(Some(row())))
                .on_mouse_leave(move |_: &MouseEvent| {
                    if pointer.hover.get_untracked() == Some(row()) {
                        pointer.hover.set(None);
                    }
                })
                .on(EventKind::PressDown, move |_: &EventPayload| {
                    pointer.pressed.set(Some(row()))
                })
                .on(EventKind::PressUp, move |_: &EventPayload| {
                    pointer.pressed.set(None)
                })
                .on_press(move || {
                    let line = ed.st.borrow().display.row(row()).line;
                    ed.fold(line, None);
                })
                // The gutter's buttons are the pointer's: the keyboard folds
                // with the editor's own keys, and Tab goes into the text.
                .focusable(false)
        },
    )
}

/// The gutter of the display row in `slot`.
fn gutter_row(
    ed: Ed,
    slot: ReadSignal<(usize, usize)>,
    strip_width: impl Fn() -> Points + Clone + 'static,
    numbers: LineNumbers,
    fold_width: impl Fn() -> Points + Clone + 'static,
    pointer: GutterPointer,
) -> impl IntoElement {
    let props = ed.props;
    let info = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            ed.sel_rev.get();
            ed.marks_rev.get();
            let row = slot.get().1;
            ed.st.borrow().gutter_row(row)
        })
    };
    let row = move || slot.get_untracked().1;
    let place = {
        let ed = ed.clone();
        computed(move || row_box(&ed, slot.get().1))
    };
    let press_ed = ed.clone();
    let fold_ed = ed.clone();
    let marks_ed = ed.clone();
    let pad = strip_width.clone();
    view()
        .absolute()
        .left_0()
        .right_0()
        .top(move || Length::from(place.get().0))
        .h(move || Length::from(place.get().1))
        .flex_row()
        .items_center()
        .pl(move || Length::from(pad()))
        .child(gutter_marks(marks_ed, slot, strip_width))
        .child(when(
            move || props.line_numbers.with(EditorLineNumbers::shown),
            move || {
                let number = move || {
                    let number = info.get().number;
                    number.map(|n| numbers.text(n)).unwrap_or_default()
                };
                let ed = press_ed.clone();
                // The row's number changes with each edit above it: the
                // text follows it, the element is made again only for
                // another part.
                let active = computed(move || info.get().active);
                dynamic(move || {
                    let active = active.get();
                    let el = text(number)
                        .w(move || Length::from(numbers.width.get()))
                        .text_right()
                        .text_color(move || {
                            if active {
                                theme().foreground
                            } else {
                                theme().muted_foreground
                            }
                        })
                        .on_press({
                            let ed = ed.clone();
                            move || ed.line_number_press(row())
                        })
                        .focusable(false);
                    if active {
                        parts(
                            el,
                            props,
                            &[EditorPart::LineNumber, EditorPart::ActiveLineNumber],
                        )
                    } else {
                        part(el, props, EditorPart::LineNumber)
                    }
                })
            },
        ))
        .child(when(
            move || props.folding.get(),
            move || {
                let ed = fold_ed.clone();
                let width = fold_width.clone();
                let fold = computed(move || info.get().fold);
                dynamic(move || {
                    let fold = fold.get();
                    let ed = ed.clone();
                    let size = width();
                    let el = view()
                        .w(Length::from(size))
                        .h(Length::from(size))
                        .items_center()
                        .justify_center()
                        .when_some(fold, |v, folded| {
                            let hovered = theme().foreground.opacity(0.08);
                            let pressed = theme().foreground.opacity(0.14);
                            // A ghost button smaller than the line, so
                            // markers on lines next to each other stay apart.
                            let button = (size * 0.7).round();
                            v.child(
                                view()
                                    .w(Length::from(button))
                                    .h(Length::from(button))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(3.0))
                                    .bg(move || {
                                        let row = slot.get().1;
                                        if pointer.pressed.get() == Some(row) {
                                            pressed
                                        } else if pointer.hover.get() == Some(row) {
                                            hovered
                                        } else {
                                            AdaptiveColor::TRANSPARENT
                                        }
                                    })
                                    .on_press(move || {
                                        let line = ed.st.borrow().display.row(row()).line;
                                        ed.fold(line, None);
                                    })
                                    .focusable(false)
                                    .child(chevron(size, folded)),
                            )
                        });
                    part(el, props, EditorPart::FoldMarker)
                })
            },
        ))
}

/// A fold marker's chevron, `size` the marker's: two sides of a square
/// turned to point down (open) or right (folded), drawn rather than a
/// glyph so it sits in the middle of the line in every font.
fn chevron(size: Points, folded: bool) -> impl IntoElement {
    let side = (size * 0.3).round();
    // The turned square's corner points one way: half its diagonal is
    // empty on the other side, so it moves back to look centered.
    let shift = px(-(side.0 * std::f32::consts::SQRT_2 / 4.0).round());
    let el = view()
        .w(Length::from(side))
        .h(Length::from(side))
        .border_r(px(1.5))
        .border_b(px(1.5))
        .border_color(move || theme().muted_foreground);
    if folded {
        el.rotate(Radians(-std::f32::consts::FRAC_PI_4))
            .translate_x(shift)
    } else {
        el.rotate(Radians(std::f32::consts::FRAC_PI_4))
            .translate_y(shift)
    }
}

/// The display rows to make, each with its slot, as a list `each` keeps
/// rows of by slot. The rows made move by a screen or more at a time
/// (`RowWindow`): keyed by row, each move would make the views of the rows
/// coming in and delete those of the rows gone, hundreds in one frame.
/// Keyed by slot, a row coming in takes over the slot (the elements) of a
/// row gone, and only its text and place change.
///
/// Rows staying keep their slots, so in slot order they keep their order.
/// Slots no row takes keep the row they had, out of view, rather than go:
/// the window shrinks near the text's ends and grows again past them.
fn visible_rows(ed: Ed) -> Memo<Vec<(usize, usize)>> {
    let last = std::cell::RefCell::new(Vec::<(usize, usize)>::new());
    computed(move || {
        ed.text_rev.get();
        let rows = ed.visible_rows();
        let count = ed.st.borrow().display.row_count();
        let mut last = last.borrow_mut();
        let mut free: Vec<(usize, usize)> = Vec::new();
        let mut kept = std::collections::HashMap::with_capacity(last.len());
        for &(slot, row) in last.iter() {
            if rows.contains(&row) {
                kept.insert(row, slot);
            } else {
                free.push((slot, row));
            }
        }
        // Freed slots in order, the lowest taken first.
        free.sort_unstable_by(|a, b| b.cmp(a));
        let mut next = last.iter().map(|s| s.0 + 1).max().unwrap_or(0);
        let mut slots: Vec<(usize, usize)> = rows
            .map(|row| {
                let slot = kept.get(&row).copied().or_else(|| free.pop().map(|f| f.0));
                let slot = slot.unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
                (slot, row)
            })
            .collect();
        // Spare slots: their rows, while the text still has them.
        slots.extend(free.into_iter().filter(|&(_, row)| row < count));
        slots.sort_unstable();
        last.clone_from(&slots);
        slots
    })
}

/// The rows' height read by [`rows_height`]: reads `display.rows_height()`
/// directly so vertical sizing never triggers a `widest_row()` scan.
pub(crate) fn rows_content_height(st: &super::state::State) -> Points {
    st.display.rows_height()
}

/// The height of the rows' box: every row, and a screen more past the end
/// when the text scrolls beyond its last line. An editor growing with its
/// text has no room past it, but its box holds `minRows` rows before the
/// text fills them: the rows' box covers them, so that a press there,
/// under the last row, reaches the rows and focuses the editor.
fn rows_height(ed: &Ed) -> Points {
    ed.text_rev.get();
    let (min, max) = (ed.props.min_rows.get(), ed.props.max_rows.get());
    let (content, lh, least) = {
        let st = ed.st.borrow();
        // The rows of an empty text, within the bounds: `minRows` of them.
        let least = super::layout::grow_height(0, min, max, |rows| st.display.slot_top(rows));
        (rows_content_height(&st), st.line_height(), least)
    };
    let content = content.max(lh);
    if let Some(least) = least {
        return content.max(least);
    }
    let beyond = ed.props.scroll_beyond_last_line.get();
    content + beyond.room(ed.viewport.get().height, lh)
}

/// The height of an editor growing with its text (`minRows` /
/// `maxRows`): its rows within their bounds, and the room its parts'
/// padding and its own border take around them; `None` when the app sizes
/// it.
fn grow_height(ed: &Ed) -> Option<Points> {
    let (min, max) = (ed.props.min_rows.get(), ed.props.max_rows.get());
    if min.is_none() && max.is_none() {
        return None;
    }
    ed.text_rev.get();
    let rows_h = {
        let st = ed.st.borrow();
        super::layout::grow_height(st.display.row_count(), min, max, |rows| {
            st.display.slot_top(rows)
        })?
    };
    // What the content holds besides the rows (the parts' padding), and
    // what the box holds besides the vertical scroll view (its border), as
    // last laid out: without the border, rows that fill the box would
    // scroll by its width.
    let padding = (ed.content_height.get() - rows_height(ed)).max(px(0.0));
    let frame = (ed.box_height.get() - ed.viewport.get().height).max(px(0.0));
    Some(rows_h + padding + frame)
}

/// The text area: the rows' box, in a horizontal scroll view unless lines
/// wrap.
fn text_area(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    let wrap = move || props.soft_wrap.get();
    let a = ed.clone();
    let b = ed.clone();
    when(wrap, move || {
        let ed = a.clone();
        part(view().flex_1().pl(px(4.0)), props, EditorPart::Content)
            .child(rows_box(ed, Layer::Hit))
    })
    .otherwise(move || {
        let ed = b.clone();
        let scroll_ed = ed.clone();
        let layout_ed = ed.clone();
        let content_ed = ed.clone();
        // Where the text area starts in the editor (past the gutter): the
        // editor's `scrollbarInset` counts from the editor's left. A memo,
        // so that a layout that leaves the bar's inset as it was sends
        // nothing.
        let left = signal(px(0.0));
        let inset = computed(move || {
            super::layout::text_bar_inset(props.scrollbar_inset.get(), left.get())
        });
        scroll()
            .horizontal()
            .flex_1()
            .element_ref(&ed.hscroll)
            .keyboard_taps(KeyboardTaps::Always)
            .scrollbar_inset(move || inset.get())
            .on_scroll(move |e: &ScrollEvent| scroll_ed.scroll_x.set(e.offset.x))
            .on_layout(move |bounds: &Bounds<Points>| {
                left.set(bounds.origin.x);
                layout_ed.text_width.set(bounds.size.width);
            })
            .child(
                part(
                    view()
                        .min_w(relative(1.0))
                        .pl(px(4.0))
                        // How far the text scrolls sideways (`onScroll`).
                        .on_layout(move |bounds: &Bounds<Points>| {
                            content_ed.text_content_width.set(bounds.size.width)
                        }),
                    props,
                    EditorPart::Content,
                )
                .child(rows_box(ed, Layer::Hit)),
            )
            .into_element()
    })
}

/// The box of the rows and everything drawn over and under them.
fn rows_box(ed: Ed, layer: Layer) -> impl IntoElement {
    let props = ed.props;
    let width = {
        let ed = ed.clone();
        move || {
            ed.text_rev.get();
            if props.soft_wrap.get() {
                return None;
            }
            let rows = ed.visible_rows();
            let st = ed.st.borrow();
            st.display.measure_rows(rows);
            Some(st.content_size().width)
        }
    };
    let height = {
        let ed = ed.clone();
        move || rows_height(&ed)
    };
    let desktop = is_desktop();
    let down = ed.clone();
    let tap = ed.clone();
    let long = ed.clone();
    let mov = ed.clone();
    let up = ed.clone();
    let end = ed.clone();
    let menu = ed.clone();
    let layout = ed.clone();
    let (hover, hover_end) = (ed.clone(), ed.clone());
    // A block with content owns its room, lying over the rows' box: a press
    // or a drag reaching the rows there (a platform passing an unhandled
    // touch on) leaves the caret alone. Blank blocks take no pointer, so a
    // press over one reaches the rows and lands on the row of text whose
    // slot holds it (`State::offset_at`), as on GPUI Kit's spacers.
    let room = {
        let ed = ed.clone();
        move |y: Points| {
            props.render_block.with_untracked(|r| r.is_some())
                && ed.st.borrow().display.in_block_room(y)
        }
    };
    let el = view().relative().h(move || Length::from(height()));
    let el = match layer {
        Layer::Hit => el
            .element_ref(&ed.hooks.rows)
            .cursor(Cursor::Text)
            // A read-only editor without the keyboard's focus reads as part
            // of the view around it: the pointer keeps the default look.
            .style_when(
                {
                    let read_only = props.read_only;
                    let focused = ed.focused;
                    move || read_only.get() && !focused.get()
                },
                |s| s.cursor(Cursor::Default),
            )
            // A hand over the definition link (the pointer leaving it hides
            // it).
            .style_when(
                {
                    let link = ed.definition.link;
                    move || link.get().is_some()
                },
                |s| s.cursor(Cursor::Pointer),
            ),
        Layer::Paint => el,
    };
    // The rows take the pointer's presses; the keyboard's focus is the
    // editor's text input, so the rows are no Tab stop of their own.
    let mut el = el
        .focusable(false)
        .on(EventKind::PressDown, {
            let room = room.clone();
            move |p: &EventPayload| {
                if let (true, EventPayload::Press(e)) = (desktop, p) {
                    if room(e.position.y) {
                        return;
                    }
                    let (at, page) = (e.position, e.page_position);
                    let (modifiers, clicks) = (e.modifiers, e.clicks);
                    down.after_composition(move |ed| {
                        // A Mod-click on the definition link keeps the caret
                        // where it is.
                        if ed.on_definition_link(at, modifiers, clicks) {
                            ed.focus();
                        } else {
                            ed.press(at, page, modifiers, clicks);
                        }
                        ed.text_press(at, page, modifiers, clicks);
                        ed.definition_press(at, modifiers, clicks);
                    });
                }
            }
        })
        .on(EventKind::Press, {
            let room = room.clone();
            move |p: &EventPayload| {
                if desktop {
                    return;
                }
                let EventPayload::Press(e) = p else { return };
                if room(e.position.y) {
                    return;
                }
                let (at, page, clicks) = (e.position, e.page_position, e.clicks);
                tap.after_composition(move |ed| {
                    ed.tap(at, page, clicks);
                    ed.text_press(at, page, Default::default(), clicks.max(1));
                });
            }
        })
        // A long press selects the word under the finger (touch screens;
        // the mouse drags instead).
        .when(!desktop, |v| {
            let room = room.clone();
            v.on(EventKind::LongPress, move |p: &EventPayload| {
                if let EventPayload::Press(e) = p
                    && !room(e.position.y)
                {
                    let (at, page) = (e.position, e.page_position);
                    long.after_composition(move |ed| ed.long_press(at, page));
                }
            })
        })
        .on_mouse_move(move |e: &MouseEvent| hover.hover_move(e))
        .on_mouse_leave(move |_: &MouseEvent| hover_end.hover_out())
        // The mouse selects as it drags (a finger scrolls): the rows take
        // its touches, which the scroll views around them keep off.
        .claim_touches(TouchClaim::on_start().ask({
            let room = room.clone();
            move |request: &ClaimRequest| {
                if desktop && !room(request.event.location.y) {
                    request.claim();
                }
            }
        }))
        .keep_touches(desktop)
        .on_responder_move(move |e: &ResponderEvent| mov.drag_to(e.page))
        .on_responder_release(move |_: &ResponderEvent| up.release())
        .on_responder_terminate(move |_: &ResponderEvent| end.release())
        .on_context_menu(move |e: &ContextMenuEvent| {
            if !room(e.position.y) {
                menu.context_menu(e.position, e.page_position)
            }
        });
    el = el.w(move || match width() {
        Some(w) => Length::from(w),
        None => Length::Auto,
    });
    let el = el.min_w(relative(1.0));
    if layer == Layer::Hit {
        // Backgrounds belong to the scroll content, below its native
        // indicators. The paint overlay above it holds the foreground.
        // The selection's handles take touches of their own.
        let rows = el
            .child(active_lines(ed.clone()))
            .child(super::touch::handles(ed.clone()));
        // The rows' box and the blocks over it, in a box of its size: where
        // it is in the scroll view's content is this box's place.
        return view()
            .relative()
            .on_layout(move |b: &Bounds<Points>| {
                layout.rows_top.set(b.origin.y);
                layout.rows_left.set(b.origin.x);
                if props.soft_wrap.get_untracked() {
                    layout.text_width.set(b.size.width);
                }
                layout.measure_place();
                layout.rows_laid_out();
            })
            .child(rows)
            .child(blocks(ed.clone()))
            .child(
                view()
                    .absolute()
                    .inset_0()
                    .pointer_events(PointerEvents::None)
                    .child(rows_box(ed, Layer::Paint)),
            )
            .into_element();
    }
    el.child(rulers(ed.clone()))
        .child(indent_guides(ed.clone()))
        .child(match_rects(ed.clone()))
        .child(selection_rects(ed.clone()))
        .child(bracket_rects(ed.clone()))
        .child(rows(ed.clone()))
        .child(whitespace_marks(ed.clone()))
        .child(diagnostic_marks(ed.clone()))
        .child(super::definition::link_marks(ed.clone()))
        .child(placeholder(ed.clone()))
        .child(carets(ed.clone()))
        .child(super::completion::marks(ed))
        .into_element()
}

/// The app's blocks beside the rows in view (`blocks`), each holding what
/// `renderBlock` renders for it (nothing without it: blank room). In the
/// scroll view, so a wheel or a finger over a block scrolls the text, and
/// over the rows' box but not in it: a block with content takes the
/// presses, drags and pointer over it, never the rows (the caret stays
/// where it is); blank room takes none, so they reach the rows. The layer
/// itself takes no pointer.
fn blocks(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    let shown = computed(move || {
        ed.text_rev.get();
        let rows = ed.visible_rows();
        ed.st.borrow().shown_blocks(rows)
    });
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(each(
            shown,
            |b: &ShownBlock| b.block.id.clone(),
            move |b, _| {
                let id = b.with_untracked(|b| b.block.id.clone());
                // Rendered again only when the app changes the block, not
                // as it moves: its line left out (text typed above it).
                let content = computed(move || {
                    b.with(|b| EditorBlock {
                        line: 0,
                        ..b.block.clone()
                    })
                });
                view()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(move || Length::from(b.with(|b| b.top)))
                    .h(move || Length::from(b.with(|b| b.height)))
                    .overflow_hidden()
                    // Blank room passes the pointer to the rows below it.
                    .pointer_events(move || {
                        if props.render_block.with(|r| r.is_some()) {
                            PointerEvents::Auto
                        } else {
                            PointerEvents::None
                        }
                    })
                    .cursor(Cursor::Default)
                    .child(dynamic(move || {
                        content.with(|_| ());
                        let render = props.render_block.get()?;
                        let block = b.with_untracked(|b| b.block.clone());
                        Some(render.render(id.clone(), block).absolute().inset_0())
                    }))
            },
        ))
}

/// A rectangle of the rows' box, absolutely placed.
fn rect(b: Bounds<Points>) -> View {
    view()
        .absolute()
        .left(Length::from(b.origin.x))
        .top(Length::from(b.origin.y))
        .w(Length::from(b.size.width))
        .h(Length::from(b.size.height))
        .pointer_events(PointerEvents::None)
}

/// The backgrounds of the active lines' rows.
fn active_lines(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        if !props.active_line.get() {
            return Vec::new();
        }
        ed.text_rev.get();
        ed.sel_rev.get();
        let rows = ed.visible_rows();
        let active: Vec<(Points, Points)> = {
            let st = ed.st.borrow();
            st.active_rows(rows)
                .into_iter()
                .map(|row| (st.display.row_top(row), st.display.row_height(row)))
                .collect()
        };
        active
            .into_iter()
            .map(|(top, height)| {
                part(
                    view()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(Length::from(top))
                        .h(Length::from(height))
                        .pointer_events(PointerEvents::None)
                        .bg(move || theme().muted.opacity(0.6)),
                    props,
                    EditorPart::ActiveLine,
                )
            })
            .collect::<Vec<_>>()
    })
}

/// The indent guides of the rows in view.
fn indent_guides(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        if !props.indent_guides.get() {
            return Vec::new();
        }
        ed.text_rev.get();
        let rows = ed.visible_rows();
        let guides: Vec<(Points, Points, Points)> = {
            let st = ed.st.borrow();
            st.indent_guides(rows)
                .into_iter()
                .map(|(x, rows)| {
                    let top = st.display.row_top(rows.start);
                    let last = rows.end - 1;
                    let bottom = st.display.row_top(last) + st.display.row_height(last);
                    (x, top, bottom - top)
                })
                .collect()
        };
        guides
            .into_iter()
            .map(|(x, top, height)| {
                part(
                    rect(Bounds::new(Point::new(x, top), Size::new(px(1.0), height)))
                        .bg(move || theme().border),
                    props,
                    EditorPart::IndentGuide,
                )
            })
            .collect::<Vec<_>>()
    })
}

/// The search's matches in view.
fn match_rects(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        ed.text_rev.get();
        ed.marks_rev.get();
        ed.current_match_rev.get();
        ed.sel_rev.get();
        ed.composing.with(|_| ());
        let rows = ed.visible_rows();
        let rects = ed.st.borrow().match_rects(rows);
        rects
            .into_iter()
            .map(|(b, current)| {
                let el = rect(b).bg(move || MATCH.opacity(if current { 0.55 } else { 0.25 }));
                if current {
                    parts(
                        el,
                        props,
                        &[EditorPart::SearchMatch, EditorPart::CurrentSearchMatch],
                    )
                } else {
                    part(el, props, EditorPart::SearchMatch)
                }
            })
            .collect::<Vec<_>>()
    })
}

/// The selections in view.
fn selection_rects(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        ed.text_rev.get();
        ed.sel_rev.get();
        ed.composing.with(|_| ());
        let rows = ed.visible_rows();
        let rects = ed.st.borrow().selection_rects(rows);
        rects
            .into_iter()
            .map(|b| {
                part(
                    rect(b).bg(move || theme().selection()),
                    props,
                    EditorPart::Selection,
                )
            })
            .collect::<Vec<_>>()
    })
}

/// The bracket at the caret and its partner.
fn bracket_rects(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        ed.text_rev.get();
        ed.sel_rev.get();
        ed.composing.with(|_| ());
        if !ed.focused.get() {
            return Vec::new();
        }
        let rows = ed.visible_rows();
        let rects = ed.st.borrow().bracket_rects(rows);
        rects
            .into_iter()
            .map(|b| {
                part(
                    rect(b)
                        .border_1()
                        .border_color(move || theme().muted_foreground.opacity(0.6)),
                    props,
                    EditorPart::MatchingBracket,
                )
            })
            .collect::<Vec<_>>()
    })
}

/// The rows of text in view.
fn rows(ed: Ed) -> impl IntoElement {
    let list = visible_rows(ed.clone());
    each(
        list,
        |slot: &(usize, usize)| slot.0,
        move |slot, _| row_view(ed.clone(), slot),
    )
}

/// The display row in `slot`.
fn row_view(ed: Ed, slot: ReadSignal<(usize, usize)>) -> impl IntoElement {
    let props = ed.props;
    let row = move || slot.get().1;
    // What an input method composes in this row: only the row it shows in
    // (and the one it leaves) changes with it.
    let composing = {
        let composing = ed.composing;
        computed(move || {
            let row = row();
            composing.with(|c| c.as_ref().filter(|c| c.row == row).cloned())
        })
    };
    let content = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            ed.hl_rev.get();
            ed.marks_rev.get();
            composing.with(|c| ed.st.borrow().row_content(row(), c.as_ref()))
        })
    };
    let indent = {
        let ed = ed.clone();
        move || {
            ed.text_rev.get();
            let row = row();
            let st = ed.st.borrow();
            if row < st.display.row_count() {
                st.display.row(row).indent
            } else {
                px(0.0)
            }
        }
    };
    let place = {
        let ed = ed.clone();
        computed(move || row_box(&ed, row()))
    };
    let line_ed = ed.clone();
    let line = part(
        view()
            .absolute()
            .left_0()
            .right_0()
            .top(move || Length::from(place.get().0))
            .h(move || Length::from(place.get().1))
            .pointer_events(PointerEvents::None),
        props,
        EditorPart::Line,
    );
    // The line backgrounds of the decorations over the row.
    let line = line.app_class(move || {
        let st = line_ed.st.borrow();
        let classes: Vec<String> = content
            .with(|c| c.line_decorations.clone())
            .into_iter()
            .filter_map(|i| {
                st.decoration_items
                    .get(i)
                    .and_then(|d| d.line_class.clone())
            })
            .map(|c| c.to_string())
            .collect();
        (!classes.is_empty()).then(|| SharedString::from(classes.join(" ")))
    });
    // A row shows the lines of other rows as the view scrolls and the
    // decorations move: their typed `lineStyle`s follow it there.
    let typed = props.decorations.with_untracked(|ds| {
        ds.iter()
            .any(|d| d.line_style.as_ref().is_some_and(Style::is_typed))
    });
    let line = state_part_style(line, typed, {
        let ed = ed.clone();
        move || {
            let st = ed.st.borrow();
            let styles: Vec<Style> = content
                .with(|c| c.line_decorations.clone())
                .into_iter()
                .filter_map(|i| {
                    st.decoration_items
                        .get(i)
                        .and_then(|d| d.line_style.clone())
                })
                .collect();
            let style = merge_styles(&styles);
            // A row with larger text is taller, and so is its text's
            // line (the others take the root's): in the binding the row
            // has, no style of its own for the rows that need none.
            match content.with(|c| c.line_height) {
                Some(height) => style.with(
                    nsh_core::StyleKey::LineHeight,
                    nsh_core::PropertyValue::LineHeight(nsh_core::LineHeight::from(height)),
                ),
                None => style,
            }
        }
    });
    let span_ed = ed.clone();
    line.child(
        text("")
            .absolute()
            .top_0()
            .left(move || Length::from(indent()))
            // A row is one line: a text the platform draws a little wider
            // than measured is cut where the content ends, never wrapped
            // over the next row.
            .number_of_lines(1u32)
            .text_overflow(nsh_core::EllipsizeMode::Clip)
            // Only a folded row's text takes presses (its placeholder
            // unfolds): over the hit tree, any other row's glyphs would keep
            // presses and drags on them from the rows' box below.
            .pointer_events(move || {
                if content.with(|c| c.folded) {
                    PointerEvents::Auto
                } else {
                    PointerEvents::None
                }
            })
            .child(dynamic(move || spans(span_ed.clone(), slot, content.get()))),
    )
}

/// The spans of the content of the row in `slot`.
fn spans(ed: Ed, slot: ReadSignal<(usize, usize)>, content: RowContent) -> Vec<AnyElement> {
    let props = ed.props;
    let mut out: Vec<AnyElement> = Vec::with_capacity(content.spans.len() + 1);
    {
        let st = ed.st.borrow();
        for span in content.spans {
            if let Some(label) = span.label {
                if let Some(d) = st.decoration_items.get(label.item) {
                    out.push(label_box(&ed, label, d, span.font, span.text).into_element());
                }
                continue;
            }
            let mut el = text(span.text);
            if let Some(token) = span.token {
                *el.style() = token.style();
            }
            // A decoration's font, as the display map measures the span.
            if let Some(font) = span.font {
                el = el
                    .font_family(font.family)
                    .text_size(Length::from(font.size));
                if font.weight != FontWeight::NORMAL {
                    el = el.font_weight(font.weight);
                }
            }
            let tags = span.tags;
            if span.composition {
                el = el.underline();
            }
            if tags.unnecessary {
                el = el.text_color(move || theme().muted_foreground);
            }
            if tags.deprecated {
                el = el.line_through();
            }
            if let Some(severity) = tags.severity {
                let (color, _) = severity_look(severity);
                // `line_through` and `underline` are one decoration: both
                // lines, in the mark's color.
                el = if tags.deprecated {
                    el.underline().line_through()
                } else {
                    el.underline()
                }
                .text_decoration_wavy()
                .text_decoration_color(color)
                .text_decoration_thickness(px(MARK_HEIGHT));
            }
            let classes: Vec<String> = span
                .decorations
                .iter()
                .filter_map(|i| st.decoration_items.get(*i).and_then(|d| d.class.clone()))
                .map(|c| c.to_string())
                .collect();
            let styles: Vec<Style> = span
                .decorations
                .iter()
                .filter_map(|i| st.decoration_items.get(*i).and_then(|d| d.style.clone()))
                .collect();
            if tags.is_empty() && !span.composition {
                if !classes.is_empty() {
                    el = el.app_class(Some(SharedString::from(classes.join(" "))));
                }
                if !styles.is_empty() {
                    el = el.inline_style(merge_styles(&styles));
                }
            } else {
                el = tagged(el, props, tags, span.composition, classes, styles);
            }
            out.push(el.into_element());
        }
    }
    if content.cut {
        let mark = text(super::display::CUT_MARK);
        out.push(
            mark.text_color(move || theme().muted_foreground)
                .into_element(),
        );
    }
    if content.folded {
        let ed = ed.clone();
        let placeholder = text(" ⋯ ")
            .text_color(move || theme().muted_foreground)
            .on_press(move || {
                let line = ed.st.borrow().display.row(slot.get_untracked().1).line;
                ed.fold(line, Some(false));
            })
            .focusable(false);
        out.push(part(placeholder, props, EditorPart::FoldPlaceholder).into_element());
    }
    out
}

/// The label of replacing decoration `d` (`label`) in its row, in place of
/// `source` (the range's text): a box of the decoration's `labelClass` and
/// `labelStyle` holding its label in `font` (the decorations' font around
/// it, else the editor's), centered on the row's text, its lines as tall as
/// the font (so padding keeps it within the row unless the app sets
/// another `leading-*`). The box reports the width it was laid out at
/// (its margins included, as the outer box's) for the caret and presses
/// after this decoration's range; copies and screen readers take the
/// range's text, and presses pass to the rows below, as on the text.
///
/// The box is keyed by its decoration, look and font. A row made again
/// keeps a box only for the same label: a kept box's listener hears the
/// frame it was last laid out at, before the new content is, which for
/// another label's box would be that label's width reported as this one's.
fn label_box(
    ed: &Ed,
    label: SpanLabel,
    d: &EditorDecoration,
    font: Option<SpanFont>,
    source: String,
) -> View {
    let SpanLabel { item, key } = label;
    let width_ed = ed.clone();
    let mut outer = view().key(format!("label:{item}:{:x}:{:x}", key.0, key.1));
    if let Some(font) = font {
        // Inherited, so the box's classes can still set another.
        outer = outer
            .font_family(font.family)
            .text_size(Length::from(font.size));
        if font.weight != FontWeight::NORMAL {
            outer = outer.font_weight(font.weight);
        }
    }
    outer = outer
        .align_middle()
        .line_height(nsh_core::LineHeight::Multiple(1.0))
        .pointer_events(PointerEvents::None)
        .copy_text(SharedString::from(source.clone()));
    // Empty-range labels (inline hints) carry no source text and emit no
    // accessible node, so screen readers skip them (matching Monaco).
    if !source.is_empty() {
        outer = outer.accessible(true).label(SharedString::from(source));
    }
    outer
        .on_layout(move |b: &Bounds<Points>| width_ed.set_label_width(item, key, b.size.width))
        .child(
            view()
                .app_class(d.label_class.clone())
                .inline_style(d.label_style.clone().unwrap_or_default())
                .child(text(d.label.clone().unwrap_or_default()).number_of_lines(1u32)),
        )
}

/// Span `el` under tagged diagnostics or composed by an input method
/// (`composition`): the classes and styles of the tags' parts and of the
/// composition's, then its decorations' (`classes`, `styles`), which are
/// about this range alone.
fn tagged(
    el: Text,
    props: EditorProps,
    tags: SpanTags,
    composition: bool,
    classes: Vec<String>,
    styles: Vec<Style>,
) -> Text {
    let list: Vec<EditorPart> = tags
        .severity
        .map(|s| severity_look(s).1)
        .into_iter()
        .chain(tags.unnecessary.then_some(EditorPart::UnnecessaryText))
        .chain(tags.deprecated.then_some(EditorPart::DeprecatedText))
        .chain(composition.then_some(EditorPart::Composition))
        .collect();
    let style_list = list.clone();
    let classes = classes.join(" ");
    el.app_class(move || {
        props.classes.with(|c| {
            let joined: Vec<&str> = list
                .iter()
                .filter_map(|p| c.get(*p).map(|s| s.as_str()))
                .chain((!classes.is_empty()).then_some(classes.as_str()))
                .collect();
            (!joined.is_empty()).then(|| SharedString::from(joined.join(" ")))
        })
    })
    .inline_style(move || {
        props.styles.with(|s| {
            merge_styles(
                style_list
                    .iter()
                    .filter_map(|p| s.get(*p))
                    .chain(styles.iter()),
            )
        })
    })
}

/// A severity's color and part.
fn severity_look(severity: EditorDiagnosticSeverity) -> (fn() -> AdaptiveColor, EditorPart) {
    match severity {
        EditorDiagnosticSeverity::Error => (|| theme().destructive, EditorPart::DiagnosticError),
        EditorDiagnosticSeverity::Warning => (|| WARNING, EditorPart::DiagnosticWarning),
        EditorDiagnosticSeverity::Info => (|| INFO, EditorPart::DiagnosticInfo),
        EditorDiagnosticSeverity::Hint => (|| theme().muted_foreground, EditorPart::DiagnosticHint),
    }
}

/// The marks in view of the diagnostics on empty lines (the others
/// underline their text).
fn diagnostic_marks(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        ed.text_rev.get();
        ed.marks_rev.get();
        ed.composing.with(|_| ());
        let rows = ed.visible_rows();
        let marks = ed.st.borrow().diagnostic_rects(rows);
        marks
            .into_iter()
            .map(|(b, severity)| {
                let bar = Bounds::new(
                    Point::new(b.origin.x, b.origin.y + b.size.height - px(MARK_HEIGHT)),
                    Size::new(b.size.width, px(MARK_HEIGHT)),
                );
                let (color, which) = severity_look(severity);
                part(rect(bar).bg(color), props, which)
            })
            .collect::<Vec<_>>()
    })
}

/// The placeholder, while the text is empty and no input method composes
/// (the composition shows where it would).
fn placeholder(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        ed.text_rev.get();
        let empty = ed.st.borrow().buffer.is_empty() && ed.composing.with(|c| c.is_none());
        let text_ = props.placeholder.get()?;
        if !empty {
            return None;
        }
        Some(part(
            text(text_.to_string())
                .absolute()
                .top_0()
                .left_0()
                .pointer_events(PointerEvents::None)
                .text_color(move || theme().muted_foreground),
            props,
            EditorPart::Placeholder,
        ))
    })
}

/// The carets in view, blinking while the editor has the focus.
fn carets(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    let blink = ed.blink;
    let focused = ed.focused;
    dynamic(move || {
        ed.text_rev.get();
        ed.sel_rev.get();
        // A terminal's caret is the terminal's cursor, at the sink the
        // editor keeps at the caret (`nsh-platform-tui`'s
        // `Keyboard::cursor`): a 2-point bar has no Cells.
        if crate::terminal::is_terminal() {
            return Vec::new();
        }
        let rows = ed.visible_rows();
        let (points, composing) = {
            let st = ed.st.borrow();
            (st.caret_points(rows), st.composition.is_some())
        };
        if composing {
            return Vec::new();
        }
        points
            .into_iter()
            .map(|(p, height)| {
                part(
                    rect(Bounds::new(
                        Point::new(p.x - px(CARET_WIDTH / 2.0), p.y),
                        Size::new(px(CARET_WIDTH), height),
                    ))
                    .bg(move || theme().foreground)
                    .opacity(move || {
                        if focused.get() && blink.get() {
                            1.0_f32
                        } else {
                            0.0
                        }
                    }),
                    props,
                    EditorPart::Caret,
                )
            })
            .collect::<Vec<_>>()
    })
}

/// The native input that takes typed text and input methods, kept at the
/// primary caret (where the input method's candidates open), invisible.
/// It lies over the scroll views, not in them, and inside the editor's box:
/// the platforms scroll a focused field into view, which the editor does
/// itself for its caret, and would scroll the text from under it.
fn sink(ed: Ed) -> impl IntoElement {
    // The sink in the viewport, its height and its origin in the rows' box.
    let at = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            ed.sel_rev.get();
            let (caret, height) = {
                let st = ed.st.borrow();
                st.caret_box(st.primary_head())
            };
            let anchor = ed.in_editor(caret);
            let size = ed.viewport.get();
            let at = Point::new(
                anchor.x.min(size.width - px(1.0)).max(px(0.0)),
                anchor.y.min(size.height - height).max(px(0.0)),
            );
            (at, height, caret + (at - anchor))
        })
    };
    let document_text = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            Arc::<str>::from(ed.text())
        })
    };
    // The rows in view, so selection changes rebuild rects for the
    // viewport only, not for the whole document.
    let accessible_rows = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            let st = ed.st.borrow();
            super::hooks::rows_in_view(
                &st,
                ed.scroll_y.get(),
                ed.rows_top.get(),
                ed.viewport.get().height,
            )
        })
    };
    // While the sink follows the caret, scrolling within a row leaves
    // their relative positions unchanged. Only clamping shifts the origin.
    let sink_origin = computed(move || at.get().2);
    let selection_accessibility = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            ed.sel_rev.get();
            let rows = accessible_rows.get();
            let origin = sink_origin.get();
            let st = ed.st.borrow();
            (
                super::hooks::selection_utf16(&st),
                accessible_selection_rects(&st, rows, origin),
            )
        })
    };
    let props = ed.props;
    let scope = ed.cx;
    let (change, composition, key, paste, focus, blur) = (
        ed.clone(),
        ed.clone(),
        ed.clone(),
        ed.clone(),
        ed.clone(),
        ed.clone(),
    );
    let value = ed.sink_value;
    let moved = ed.clone();
    input()
        .element_ref(&ed.input)
        // A stop of Tab even when read-only (a read-only input is none by
        // default): its text is still there to select and copy.
        .focusable(true)
        .absolute()
        .left(move || Length::from(at.get().0.x))
        .top(move || Length::from(at.get().0.y))
        .w(px(1.0))
        .h(move || Length::from(at.get().1))
        // Presses at the caret are the rows' (a click there places it).
        .pointer_events(PointerEvents::None)
        .p_0()
        .border(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(AdaptiveColor::TRANSPARENT)
        // UIKit draws what an input method composes whatever the text's
        // color (a highlight, the caret's knobs). Not 0: UIKit would take
        // the input out of accessibility. A terminal has no translucency;
        // keep its sink visible to keyboard focus traversal.
        .opacity(if crate::terminal::is_terminal() {
            1.0
        } else {
            0.02
        })
        .caret(false)
        .multiline(true)
        // The app's scroll bars belong to the text area, not the caret sink.
        .scrollbar(false)
        // A read-only editor's sink is a read-only input, so the platforms
        // keep the focus and the selection but raise no soft keyboard
        // (nsh#5492); the editor's keys are its own bindings, not the
        // sink's typing.
        .readonly(props.read_only)
        .auto_focus(props.auto_focus)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .paste_behavior(PasteBehavior::Report)
        .value(move || value.get())
        // The native field is only a keyboard sink; its semantic value is
        // the document, including off-screen rows and external updates.
        .accessibility_value(move || {
            let (text_selection, text_selection_rects) = selection_accessibility.get();
            Some(nsh_core::AccessibilityValue {
                text: Some(document_text.get()),
                text_selection: Some(text_selection),
                text_selection_rects,
                ..Default::default()
            })
        })
        .label(move || props.accessibility_label.get().unwrap_or_default())
        .on_change(move |text: &str| change.sink_changed(text))
        .on_selection_change(move |selection: &nsh_core::element::Selection| {
            moved.sink_selection(selection)
        })
        .on(EventKind::CompositionChange, move |p: &EventPayload| {
            if let Some((composing, text, start)) = crate::sink_text::sink_composition(p) {
                composition.composition(composing, text, start);
            }
        })
        .on_key_press(move |k: &str| key.sink_key(k))
        .__on_paste_forward(scope, move |p, emit| paste.paste_event(p, emit))
        .on_focus(move || focus.focus_changed(true))
        .on_blur(move || blur.focus_changed(false))
}

/// Selection boxes relative to the keyboard sink, one per visible row,
/// or a zero-width caret for an empty selection.
fn accessible_selection_rects(
    st: &super::state::State,
    rows: std::ops::Range<usize>,
    origin: Point<Points>,
) -> Arc<[Bounds<Points>]> {
    let selection = st.selections.primary();
    if selection.is_empty() {
        let (caret, height) = st.caret_box(st.primary_head());
        return Arc::from([Bounds::new(caret - origin, Size::new(px(0.0), height))]);
    }
    let mut rects = st.range_rects(selection.range(), rows, true);
    for rect in &mut rects {
        rect.origin -= origin;
    }
    Arc::from(rects)
}

/// The lines of `rulers`, the rows' box's height.
fn rulers(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    // Down the rows' box, stopping at the blocks in view (the rulers are
    // the text's): each piece's top and bottom (none: the box's). A memo,
    // so that scrolling remakes the rulers only when the blocks in view
    // change.
    let pieces = {
        let ed = ed.clone();
        computed(move || {
            ed.text_rev.get();
            if !ed.st.borrow().display.has_blocks() {
                return vec![(px(0.0), None)];
            }
            let rows = ed.visible_rows();
            let mut pieces: Vec<(Points, Option<Points>)> = Vec::new();
            let mut from = px(0.0);
            for b in ed.st.borrow().display.blocks_in(rows) {
                if b.top > from {
                    pieces.push((from, Some(b.top)));
                }
                from = from.max(b.top + b.height);
            }
            pieces.push((from, None));
            pieces
        })
    };
    dynamic(move || {
        let columns = props.rulers.get();
        if columns.is_empty() {
            return Vec::new();
        }
        ed.text_rev.get();
        let xs = ed.st.borrow().ruler_xs(&columns);
        let pieces = pieces.get();
        xs.into_iter()
            .flat_map(|x| {
                pieces.iter().map(move |&(top, bottom)| {
                    let el = view()
                        .absolute()
                        .top(Length::from(top))
                        .left(Length::from(x))
                        .w(px(1.0))
                        .pointer_events(PointerEvents::None)
                        .bg(move || theme().border);
                    let el = match bottom {
                        Some(bottom) => el.h(Length::from(bottom - top)),
                        None => el.bottom_0(),
                    };
                    part(el, props, EditorPart::Ruler)
                })
            })
            .collect::<Vec<_>>()
    })
}

/// The marks of the spaces and tabs in view, while `showWhitespaces` is
/// set.
fn whitespace_marks(ed: Ed) -> impl IntoElement {
    let props = ed.props;
    dynamic(move || {
        if !props.show_whitespaces.get() {
            return Vec::new();
        }
        ed.text_rev.get();
        ed.composing.with(|_| ());
        let rows = ed.visible_rows();
        let marks = ed.st.borrow().whitespace_marks(rows);
        marks
            .into_iter()
            .map(|(b, mark)| {
                part(
                    text(mark)
                        .absolute()
                        .left(Length::from(b.origin.x))
                        .top(Length::from(b.origin.y))
                        .w(Length::from(b.size.width))
                        .h(Length::from(b.size.height))
                        .number_of_lines(1)
                        .overflow_hidden()
                        .pointer_events(PointerEvents::None)
                        .text_color(move || theme().muted_foreground.opacity(0.6)),
                    props,
                    EditorPart::Whitespace,
                )
            })
            .collect::<Vec<_>>()
    })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use nsh_core::prelude::*;

    use super::accessible_selection_rects;
    use crate::editor::{
        commands::EditOptions,
        hooks::rows_in_view,
        language,
        state::{Font, State},
        types::{Selection, Selections},
    };

    fn state(text: &str) -> State {
        let font = Font {
            family: "monospace".into(),
            size: px(13.0),
            weight: FontWeight::NORMAL,
            line_height: px(20.0),
        };
        let measure: Rc<dyn Fn(&str) -> Points> =
            Rc::new(|text: &str| px(10.0 * text.chars().count() as f32));
        State::new(
            text,
            language::language("rust"),
            EditOptions::default(),
            font,
            measure,
        )
    }

    #[test]
    fn accessible_selection_rects_cover_only_visible_rows() {
        let text = (0..5_000)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut st = state(&text);
        let rows = rows_in_view(&st, px(0.0), px(0.0), px(400.0));
        assert_eq!(rows, 0..20);

        st.selections = Selections::single(Selection::new(0, st.buffer.len()));
        let sink = Point::new(px(0.0), px(380.0));
        let rects = accessible_selection_rects(&st, rows.clone(), sink);
        assert_eq!(rects.len(), 20);
        assert_eq!(rects[0].origin.y, -sink.y);
        assert_eq!(rects[19].origin.y, px(0.0));

        // A collapsed caret is always one rect.
        st.selections = Selections::single(Selection::caret(st.buffer.line_start(10)));
        let caret = accessible_selection_rects(&st, rows.clone(), sink);
        assert_eq!(caret.len(), 1);
        assert_eq!(caret[0].origin.y, px(-180.0));

        // A selection outside the rows in view has no rects.
        let start = st.buffer.line_start(4_000);
        let end = st.buffer.line_end(4_000);
        st.selections = Selections::single(Selection::new(start, end));
        assert!(accessible_selection_rects(&st, rows, Point::default()).is_empty());

        // Before layout (no viewport height), clipping still bounds the work.
        let rows = rows_in_view(&st, px(0.0), px(0.0), px(0.0));
        assert_eq!(rows, 0..1);
        st.selections = Selections::single(Selection::new(0, st.buffer.len()));
        assert_eq!(
            accessible_selection_rects(&st, rows, Point::default()).len(),
            1
        );
    }
}
