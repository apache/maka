//! The view's elements: a scroll view of the content box, which holds,
//! from back to front, the selection's boxes, the blocks, the placeholder,
//! the caret and the composition; and the sink, the invisible native input
//! that takes keys, text and input methods, at the caret.
//!
//! Each block is a view keyed by its id ([`super::controller::Tree`]), so
//! a change renders again only the blocks it changed: a container's
//! children in a view of their own, a textblock's content as a text whose
//! spans are its texts with their marks' parts (atoms and widgets are
//! attachments in it), a node view's element where the app renders nodes
//! of a type itself.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use nsh_core::{
    AccessibilityValue, PropertyValue, StyleDecl, StyleKey, TextLineBreak,
    element::{EventKind, EventPayload, Style},
    keymap::Modifiers,
    platform::Idiom,
    prelude::*,
};
use serde_json::Value;

use super::{
    controller::{BlockItem, Rv},
    geometry::{BlockRoom, COMPOSITION_SIDE, DOC, Geometry, InlineMap, Run, UpperSpacer, slot_id},
    node_view::{DecorationViewCx, MarkView, NodeView, NodeViewCx},
    parts::{self, Part, RichEditorStyles},
    table,
};
use crate::{
    input,
    link_hint::{HintAt, link_hint},
    rich_editor::{
        model::{DomOutputSpec, Mark, Node, utf16_len},
        state::{Affinity, Decoration, DecorationKind, DecorationView},
        tables::{TableRole, table_role},
    },
    syntax::Token,
    text_view::{highlight::Tokens, merge_styles, state_part_style},
    theme,
};

/// The caret's width.
const CARET_WIDTH: f32 = 1.5;
/// The height of the sink, the native input that takes typed text.
const SINK_HEIGHT: f32 = 16.0;

/// The gap cursor's width (prosemirror-gapcursor's).
const GAP_WIDTH: f32 = 20.0;

/// `el` with part `part`'s classes and style.
pub(crate) fn part<E: Element>(el: E, rv: &Rv, part: Part) -> E {
    let props = rv.props;
    el.app_class(move || props.classes.with(|c| c.part(part).cloned()))
        .inline_style(move || {
            props
                .styles
                .with(|s| s.part(part).cloned().unwrap_or_default())
        })
}

/// `el`, the box the document's blocks stand in, with the gap the app gave
/// the content part: that part's box holds this one, not the blocks.
fn block_gap<E: Element>(el: E, rv: &Rv) -> E {
    let props = rv.props;
    el.app_class(move || {
        props.classes.with(|c| {
            let gaps: Vec<&str> = c
                .part(Part::Content)?
                .split_whitespace()
                .filter(|class| is_gap_class(class))
                .collect();
            (!gaps.is_empty()).then(|| SharedString::from(gaps.join(" ")))
        })
    })
    .inline_style(move || {
        props.styles.with(|s| {
            Style::from_decls(
                s.part(Part::Content)
                    .into_iter()
                    .flat_map(|style| style.decls())
                    .filter(|decl| {
                        matches!(decl, StyleDecl::Set(StyleKey::Gap | StyleKey::RowGap, _))
                    })
                    .cloned(),
            )
        })
    })
}

/// Whether `class` sets the gap between rows, under any variants (`md:gap-4`).
fn is_gap_class(class: &str) -> bool {
    let utility = class.rsplit(':').next().unwrap_or(class);
    let utility = utility.trim_start_matches('!');
    utility
        .strip_prefix("gap-")
        .is_some_and(|value| !value.starts_with("x-"))
}

/// Whether `class` sets a width (`w-full`, `size-10`), under any variants.
fn is_width_class(class: &str) -> bool {
    let utility = class.rsplit(':').next().unwrap_or(class);
    let utility = utility.trim_start_matches('!');
    (utility.starts_with("w-") && utility != "w-auto") || utility.starts_with("size-")
}

/// `el` with the classes and styles of each part of `list`, in order.
pub(crate) fn parts<E: Element>(el: E, rv: &Rv, list: &'static [Part]) -> E {
    let props = rv.props;
    el.app_class(move || {
        props.classes.with(|c| {
            let joined: Vec<&str> = list
                .iter()
                .filter_map(|p| c.part(*p).map(|s| s.as_str()))
                .collect();
            (!joined.is_empty()).then(|| SharedString::from(joined.join(" ")))
        })
    })
    .inline_style(move || {
        props
            .styles
            .with(|s| merge_styles(list.iter().filter_map(|p| s.part(*p))))
    })
}

/// A box of the content, absolutely placed.
fn rect(b: Bounds<Points>) -> View {
    view()
        .absolute()
        .left(Length::from(b.origin.x))
        .top(Length::from(b.origin.y))
        .w(Length::from(b.size.width))
        .h(Length::from(b.size.height))
        .pointer_events(PointerEvents::None)
}

/// `b` as the absolute placement of a box in the content.
fn bounds_style(b: Bounds<Points>) -> Style {
    let at = |key: StyleKey, value: Points| {
        let value = key.number_value(value.0);
        (key, value.unwrap_or(PropertyValue::Default))
    };
    Style::from_decls(
        [
            at(StyleKey::Left, b.origin.x),
            at(StyleKey::Top, b.origin.y),
            at(StyleKey::Width, b.size.width),
            at(StyleKey::Height, b.size.height),
        ]
        .map(|(key, value)| StyleDecl::Set(key, value)),
    )
}

/// The editor.
pub(crate) fn render(rv: Rv) -> impl IntoElement {
    let (scroll_rv, layout_rv) = (rv.clone(), rv.clone());
    let (drag_rv, rest_rv) = (rv.clone(), rv.clone());
    let scroll_ref = rv.scroll;
    watch_scroll(
        move || scroll_ref.node(),
        move |e| scroll_rv.scroll_reported(e),
    );
    let desktop = is_desktop();
    // On a touch screen the selection's handles hang their knobs past the
    // text, above the first line and below the last: the root does not
    // clip them (the viewport inside it clips the text), as iOS's and
    // Android's text views let their handles out of their bounds.
    let root = part(
        view()
            .relative()
            .when(desktop, |v| v.overflow_hidden())
            .text_color(move || theme().foreground),
        &rv,
        Part::Root,
    );
    // An unpadded box around the scroll view and the sink, so padding on
    // the root insets both together and the sink stays in the viewport's
    // coordinates. Both use `flex_auto` so an editor without a height is as
    // tall as its document, and past its `max-height` it scrolls.
    let viewport = view()
        .relative()
        .flex_auto()
        .overflow_hidden()
        // On a touch screen the root does not clip: the viewport clips to
        // its rounded corners instead.
        .when(!desktop, |v| v.parent_corners())
        .child(
            scroll()
                .element_ref(&rv.scroll)
                .flex_auto()
                // The editor's own taps keep its keyboard (Android's scroll
                // views dismiss it on a tap otherwise).
                .keyboard_taps(KeyboardTaps::Always)
                .on_scroll_drag_start(move |_: &Point<Points>| drag_rv.position_scroll_taken())
                .on_scroll_end(move |offset: &Point<Points>| rest_rv.scroll_rested(offset.y))
                .on_layout(move |b: &Bounds<Points>| {
                    layout_rv.viewport.set(b.size);
                    // The viewport moving moves the content on the page
                    // with no layout of the content's own.
                    layout_rv.place();
                })
                .child(content(rv.clone())),
        )
        .child(sink(rv.clone()));
    if desktop {
        return root.child(viewport);
    }
    // On a touch screen, the viewport and the handles' layer over it in a
    // box that does not clip (its corners, the root's inside its borders
    // and padding, pass on to the viewport). The root, which no longer
    // clips, stays a box of its own when the app styles none of its layout:
    // laid out through, the box would fill the editor's parent rather than
    // the editor (an editor without a height in a `flex: 1` column).
    root.own_box().child(
        view()
            .relative()
            .flex_auto()
            .parent_corners()
            .child(viewport)
            .child(handle_layer(rv)),
    )
}

/// The layer the touch selection's handles are in: over the viewport, in
/// the root rather than in the scroll view, so neither the scroll view nor
/// the box around it cuts the knobs hanging above the first line and below
/// the last. The handles follow the scrolling themselves
/// ([`super::touch::handles`]).
fn handle_layer(rv: Rv) -> impl IntoElement {
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        // The touch selection's handles take touches of their own.
        .child(super::touch::handles(rv.clone()))
        .child(super::touch::caret_handles(rv))
}

/// Where a mouse drag on a backend that reports the mouse as a finger
/// (Mac Catalyst) began, in the root, and the modifiers held.
type DragFrom = (Point<Points>, Modifiers);

/// The content box: what presses and drags select in.
fn content(rv: Rv) -> impl IntoElement {
    let desktop = is_desktop();
    // Mac Catalyst runs the iOS backend, which reports the mouse (or the
    // trackpad) as a finger: there a drag selects as the mouse's does on
    // macOS, from where the button went down (#4414). Its presses stay a
    // finger's taps (a click places the caret, a Shift+click extends).
    // UIKit's Mac idiom is Catalyst's alone.
    let mouse_drags = !desktop && (is_catalyst() || idiom() == Idiom::Mac);
    // Where such a drag began and with which modifiers, from the moment it
    // is claimed to its grant; and whether the responder is that drag
    // (rather than a long press's sweep).
    let drag_from: Rc<Cell<Option<DragFrom>>> = Rc::default();
    let mouse_drag = Rc::new(Cell::new(false));
    let (from_down, from_claim, from_grant) = (drag_from.clone(), drag_from.clone(), drag_from);
    let (grant_mouse, move_mouse, up_mouse, end_mouse) = (
        mouse_drag.clone(),
        mouse_drag.clone(),
        mouse_drag.clone(),
        mouse_drag,
    );
    let move_claim = rv.clone();
    let (down, tap, mov, up, end) = (rv.clone(), rv.clone(), rv.clone(), rv.clone(), rv.clone());
    let (long, lift, armed, sweep) = (rv.clone(), rv.clone(), rv.clone(), rv.clone());
    let over = rv.clone();
    let secondary = rv.clone();
    let hovered = rv.hovered_table_cell;
    let dropped = rv.clone();
    let claim = rv.clone();
    let placed = rv.clone();
    let height = rv.content_height;
    part(
        view()
            .element_ref(&rv.content)
            .focusable(false)
            .on_layout(move |b: &Bounds<Points>| {
                height.set(b.size.height);
                placed.place();
            })
            .relative()
            .min_h(relative(1.0))
            .cursor(Cursor::Text)
            // The presses below are the pointer's: a press focuses the
            // sink, which takes the keys and is the editor's one stop of
            // Tab, not this box.
            .focusable(false)
            // Nor is the box an element for screen readers, which have the
            // sink as the editor's text box: the platforms make a view that
            // takes presses a button, named by the text drawn in it, which
            // the text box reads too. What else it holds is reached on its
            // own: the controls the editor draws (a task's checkbox, a
            // `details` marker, a block image's description), the app's
            // block node views and its `content_layer`.
            .accessible(false),
        &rv,
        Part::Content,
    )
    .on(EventKind::PressDown, move |p: &EventPayload| {
        match (desktop, p) {
            // A checkbox's press is its own: the caret stays where it is.
            (true, EventPayload::Press(e)) if !down.on_checkbox(e.position) => {
                down.press(e.position, e.page_position, e.modifiers, e.clicks.max(1))
            }
            (false, _) => {
                from_down.set(None);
                down.touch_down()
            }
            _ => {}
        }
    })
    // Text dragged in from another app or view goes in where it is let go
    // (backends that deliver text drops: iOS).
    .on(EventKind::TextDrop, move |p: &EventPayload| {
        if let EventPayload::TextDrop(drop) = p {
            dropped.drop_text(&drop.text, &drop.html, drop.page_position);
        }
    })
    // Where the pointer is, for drags the app starts from a page point.
    .on(EventKind::MouseMove, move |p: &EventPayload| {
        if let EventPayload::Mouse(e) = p {
            over.note_pointer(e.position, e.page_position);
            over.clear_table_hover_outside(e.position);
        }
    })
    .on_mouse_leave(move |_: &MouseEvent| {
        if hovered.get_untracked().is_some() {
            hovered.set(None);
        }
    })
    // A right click opens the edit menu at the pointer (the desktops).
    // An app's own menu around the editor (a `ContextMenu`, an
    // `onContextMenu`) takes it first.
    .when(desktop, |v| {
        v.__context_menu_fallback(true)
            .on_context_menu(move |e: &ContextMenuEvent| {
                secondary.secondary_press(e.position, e.page_position)
            })
    })
    .on(EventKind::Press, move |p: &EventPayload| {
        if desktop {
            return;
        }
        if let EventPayload::Press(e) = p {
            tap.tap(e.position, e.page_position, e.modifiers, e.clicks.max(1));
        }
    })
    // A long press selects the word under the finger (touch screens; the
    // mouse drags instead).
    .when(!desktop, |v| {
        v.on(EventKind::LongPress, move |p: &EventPayload| {
            if let EventPayload::Press(e) = p {
                long.long_press(e.position, e.page_position);
            }
        })
        .on(EventKind::PressUp, move |_: &EventPayload| lift.touch_up())
    })
    // The mouse selects as it drags; a finger scrolls, unless a long press
    // armed its sweep, which selects by words.
    // Not from a task's checkbox: a responder granted after the pointer
    // moved takes the press from the view under it, and a hand moves as it
    // clicks, so the checkbox would miss presses.
    .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
        let page = request.event.page;
        let on_checkbox = claim
            .page_shift()
            .is_some_and(|shift| claim.on_checkbox(Point::new(page.x + shift.x, page.y + shift.y)));
        if desktop && !on_checkbox {
            request.claim();
        }
    }))
    .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
        if desktop {
            return;
        }
        if armed.sweep_armed() {
            from_claim.set(None);
            return request.claim();
        }
        // Catalyst's mouse, once it moved past a press's slop, as iOS's
        // press fails then (a click that wobbles stays a click); not from a
        // task's checkbox (as the desktop's claim on start).
        let delta = request.event.gesture.delta;
        if !mouse_drags || delta.x.0.hypot(delta.y.0) <= nsh_core::input::PRESS_SLOP.0 {
            return;
        }
        let origin = request.event.gesture.origin;
        let on_checkbox = move_claim.page_shift().is_some_and(|shift| {
            move_claim.on_checkbox(Point::new(origin.x + shift.x, origin.y + shift.y))
        });
        if !on_checkbox {
            from_claim.set(Some((origin, request.event.modifiers)));
            request.claim();
        }
    }))
    .keep_touches(true)
    .on_responder_grant(move |_: &ResponderEvent| {
        if desktop {
            return;
        }
        // A claim refused leaves its origin behind: a long press's sweep
        // still wins.
        match from_grant.take().filter(|_| !sweep.sweep_armed()) {
            // The mouse presses where its button went down, then drags.
            Some((origin, modifiers)) => {
                grant_mouse.set(true);
                sweep.pointer_press(origin, modifiers);
            }
            None => {
                grant_mouse.set(false);
                sweep.begin_sweep();
            }
        }
    })
    .on_responder_move(
        move |e: &ResponderEvent| match desktop || move_mouse.get() {
            true => mov.drag_to(e.page),
            false => mov.sweep_to(e.page),
        },
    )
    .on_responder_release(
        move |_: &ResponderEvent| match desktop || up_mouse.replace(false) {
            true => up.release(),
            false => up.end_sweep(),
        },
    )
    .on_responder_terminate(
        move |_: &ResponderEvent| match desktop || end_mouse.replace(false) {
            true => {
                end.held_press.forget();
                end.cancel_table_press();
                end.release()
            }
            false => end.end_sweep(),
        },
    )
    // Keep the intrinsic extent separate from the content box, whose
    // min-height fills the viewport. In particular, a parent must be able
    // to shrink an overestimated height and discover offscreen blocks
    // without progressively enlarging the editor.
    .child(
        block_gap(view(), &rv)
            .flex_shrink_0()
            .on_layout({
                let extent = rv.clone();
                move |bounds: &Bounds<Points>| {
                    // Root blocks are now relative to this wrapper, including
                    // padding on Part::Content, rather than directly to content.
                    extent.set_inset(DOC, bounds.origin);
                    if extent.document_size.get_untracked() != bounds.size {
                        extent.document_size.set(bounds.size);
                    }
                }
            })
            .children(doc_blocks(rv.clone())),
    )
    .child(table::controls(rv.clone()))
    .child(table::drop_line(rv.clone()))
    .child(gap_cursor(rv.clone()))
    .child(drop_cursor(rv.clone()))
    .child(reveal_target(rv.clone()))
    .child(caret(rv.clone()))
    .child(content_layer(rv.clone()))
    .child(bubble_menu(rv))
}

/// The app's layer over the document (`contentLayer`): a box over the
/// whole content box, after everything the editor draws, so it scrolls
/// with the text. The box takes no press; what the app puts in it does.
fn content_layer(rv: Rv) -> impl IntoElement {
    let props = rv.props;
    when(
        move || props.content_layer.get().is_some(),
        move || {
            view()
                .absolute()
                .inset(px(0.0))
                .pointer_events(PointerEvents::BoxNone)
                .child(props.content_layer.place(|slot| slot))
        },
    )
}

/// The app's bubble menu: an overlay against an empty box over the
/// selection, which scrolls with the text, so the menu follows it.
fn bubble_menu(rv: Rv) -> impl IntoElement {
    let props = rv.props;
    when(
        move || props.bubble_menu.get().is_some(),
        move || {
            let rv = rv.clone();
            let anchor = element_ref();
            let place = move || {
                rv.sel_rev.get();
                rv.layout_rev.get();
                rv.doc_rev.get();
                bounds_style(rv.selection_box().unwrap_or_default())
            };
            let box_ = view()
                .element_ref(&anchor)
                .absolute()
                .pointer_events(PointerEvents::None)
                .inline_style(place);
            let menu = overlay()
                .anchor_content(&anchor)
                .placement(props.bubble_menu_placement)
                .align(Align::Center)
                .offset(props.bubble_menu_offset)
                .child(props.bubble_menu.place(|slot| slot));
            [box_.into_element(), menu.into_element()]
        },
    )
}

/// The blocks of container `parent`, by id.
fn blocks(rv: Rv, parent: u64) -> AnyElement {
    let list_rv = rv.clone();
    let list = computed(move || {
        list_rv.doc_rev.get();
        list_rv
            .tree
            .borrow()
            .children
            .get(&parent)
            .cloned()
            .unwrap_or_default()
    });
    each(
        list,
        |b: &BlockItem| b.id,
        move |item, _| block(rv.clone(), item),
    )
}

/// A `details` block: its marker and its summary line (edited in place),
/// then its content while it is open. The marker opens and closes it: the
/// fold is the view's, so it is not an edit (no undo step) and a read-only
/// editor folds too.
fn details_block(rv: Rv, item: ReadSignal<BlockItem>, id: u64) -> impl IntoElement {
    let open = rv.details_open(id, move || {
        crate::rich_editor::details::is_open(item.get().node.attrs())
    });
    let label = move || details_label(&item.get().node);
    let press_rv = rv.clone();
    let press_open = open;
    let state_open = open;
    let mark_open = open;
    let content_rv = rv.clone();
    // The summary line and the content sit in views of this block's own
    // (the marker's row, then the content), so their frames do not tell
    // where the block's box starts: the card's padding and borders are
    // noted here (`Geometry::insets`), or the caret, a selection's boxes
    // and hit testing inside a padded card sit its padding off.
    let inset_rv = rv.clone();
    view()
        .flex_col()
        .on_layout(move |b: &Bounds<Points>| inset_rv.set_inset(id, b.origin))
        .child(
            view()
                .flex_row()
                .items_start()
                .gap(px(4.0))
                .child(
                    view()
                        .flex_none()
                        .role(AccessibilityRole::Button)
                        .label(label)
                        .accessibility_state(move || AccessibilityState {
                            expanded: Some(state_open.get()),
                            ..AccessibilityState::default()
                        })
                        .on(EventKind::Press, move |_: &EventPayload| {
                            press_open.set(!press_open.get());
                            press_rv.caret_out_of_hidden();
                        })
                        .child(dynamic(move || {
                            let marker = if mark_open.get() {
                                "\u{25be}"
                            } else {
                                "\u{25b8}"
                            };
                            text(marker.to_owned())
                                .text_color(move || theme().muted_foreground)
                                .into_element()
                        })),
                )
                .child(details_child(
                    rv.clone(),
                    id,
                    crate::rich_editor::details::SUMMARY,
                )),
        )
        .child(dynamic(move || {
            open.get().then(|| {
                details_child(content_rv.clone(), id, crate::rich_editor::details::CONTENT)
            })
        }))
}

/// The children of `parent` of node type `name`, drawn as blocks: a
/// `details` draws its summary and its content in places of its own.
fn details_child(rv: Rv, parent: u64, name: &'static str) -> AnyElement {
    let list_rv = rv.clone();
    let list = computed(move || {
        list_rv.doc_rev.get();
        list_rv
            .tree
            .borrow()
            .children
            .get(&parent)
            .map(|children| {
                children
                    .iter()
                    .filter(|b| b.node.ty().name() == name)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let summary = name == crate::rich_editor::details::SUMMARY;
    each(
        list,
        |b: &BlockItem| b.id,
        move |item, _| {
            if !summary {
                return block(rv.clone(), item);
            }
            // The summary fills the row beside the marker, in a holder of its
            // own: its frame is measured there, so the holder's place in the
            // row is part of its origin (`Geometry::holders`), or its caret,
            // selection and hit testing would sit a marker's width to the left.
            let sid = item.get_untracked().id;
            let (layout_rv, geo) = (rv.clone(), rv.geo.clone());
            cleanup(move || {
                geo.borrow_mut().holders.remove(&sid);
            });
            view()
                .flex_1()
                .min_w(px(0.0))
                .on_layout(move |b: &Bounds<Points>| layout_rv.set_holder(sid, b.origin))
                .child(block(rv.clone(), item))
                .into_element()
        },
    )
}

/// A `details` block's summary text, as its marker's accessible name; a
/// block whose summary is empty says what it is instead.
fn details_label(node: &Node) -> String {
    let summary = node
        .content()
        .iter()
        .find(|child| child.ty().name() == crate::rich_editor::details::SUMMARY)
        .map(|summary| summary.text_content())
        .unwrap_or_default();
    match summary.trim().is_empty() {
        true => "Details".to_owned(),
        false => summary,
    }
}

/// Documents with more top-level blocks than this mount only those near
/// the viewport (the code `Editor` and `List` do the same); shorter ones
/// mount every block.
pub(super) const WINDOWED_BLOCKS: usize = 300;

/// The viewport heights mounted above and below the visible part.
const OVERSCAN: f32 = 1.5;

/// Top-level blocks are mounted in steps of this many, so scrolling within
/// a step changes nothing.
const WINDOW_STEP: usize = 16;

/// The top-level blocks' window: the blocks mounted, and the heights of
/// the spacers standing for those before and after them.
#[derive(Clone, PartialEq, Default)]
struct Window {
    start: usize,
    end: usize,
    above: f32,
    below: f32,
}

/// The room each top-level block takes, by the last layout's frames: the
/// average of the others for a block never laid out.
fn block_rooms(rv: &Rv, geo: &Geometry, items: &[BlockItem]) -> Vec<BlockRoom> {
    let (start, end) = rv.mounted_window.get();
    let mounted = items.get(start..end.min(items.len())).unwrap_or_default();
    geo.measure_blocks(
        mounted,
        start == 0,
        WINDOW_STEP,
        nsh_core::element::pixel_ratio(),
    );
    // Each block's room, looked up once.
    let rooms = geo.block_rooms.borrow();
    let known: Vec<Option<BlockRoom>> = items
        .iter()
        .map(|item| rooms.get(&item.id).copied())
        .collect();
    let (mut height, mut pitch, mut count) = (0.0f32, 0.0f32, 0usize);
    for room in known.iter().flatten() {
        height += room.height;
        pitch += room.pitch;
        count += 1;
    }
    let average = match count {
        0 => BlockRoom::guess(24.0, 24.0),
        n => BlockRoom::guess(height / n as f32, pitch / n as f32),
    };
    known
        .into_iter()
        .map(|room| room.unwrap_or(average))
        .collect()
}

/// The height of the spacer above block `start`, which puts it where it is
/// in the whole document: `top` below the document's top. The space above
/// the block is not the spacer's to hold, it stands there already.
fn upper_spacer(items: &[BlockItem], rooms: &[BlockRoom], start: usize, top: f32) -> f32 {
    if start == 0 {
        return 0.0;
    }
    let lead = rooms[start].lead.unwrap_or_else(|| {
        // Never the first one mounted: as another block of its kind, whose
        // styles are the same, and at most the space there is. The next
        // layout tells.
        let node = &items[start].node;
        let alike = |same_attrs: bool| {
            items.iter().zip(rooms).find_map(|(item, room)| {
                room.lead.filter(|_| {
                    item.node.ty().name() == node.ty().name()
                        && (!same_attrs || item.node.attrs() == node.attrs())
                })
            })
        };
        let alike = alike(true).or_else(|| alike(false));
        let before = rooms[start - 1];
        match (alike, before.space_below()) {
            (Some(lead), Some(space)) => lead.min(space),
            (Some(lead), None) => lead,
            (None, space) => space.unwrap_or(before.pitch - before.height),
        }
    });
    (top - lead).max(0.0)
}

fn block_index_at(
    tree: &super::controller::Tree,
    items: &[BlockItem],
    pos: usize,
    affinity: Affinity,
) -> Option<usize> {
    let contains = |i: usize| {
        let item = &items[i];
        tree.pos(item.id)
            .is_some_and(|p| p <= pos && pos <= p + item.node.node_size())
    };
    let next = items.partition_point(|it| {
        tree.pos(it.id)
            .is_some_and(|p| p < pos || (p == pos && affinity == Affinity::Downstream))
    });
    next.checked_sub(1)
        .filter(|&i| contains(i))
        .or_else(|| (next < items.len() && contains(next)).then_some(next))
}

fn doc_window(rv: &Rv, items: &[BlockItem]) -> Window {
    let n = items.len();
    if n <= WINDOWED_BLOCKS {
        rv.mounted_window.set((0, n));
        return Window {
            start: 0,
            end: n,
            above: 0.0,
            below: 0.0,
        };
    }
    let (rooms, pitches, inset, top_lead) = {
        let geo = rv.geo.borrow();
        let rooms = block_rooms(rv, &geo, items);
        let pitches: Vec<f32> = rooms.iter().map(|room| room.pitch).collect();
        let inset = geo.insets.get(&DOC).copied().unwrap_or_default();
        (rooms, pitches, inset, geo.top_lead.get())
    };
    let size = rv.viewport.get();
    let resizing = rv.window_resizing(size);
    let viewport = if size.height.0 > 0.0 {
        size.height.0
    } else {
        1000.0
    };
    let scroll_y = (rv.scroll_y.get() - inset.y).0;
    let top = scroll_y - viewport * OVERSCAN;
    let bottom = scroll_y + viewport * (1.0 + OVERSCAN);
    let (mut y, mut start, mut end) = (top_lead, n, n);
    for (i, &h) in pitches.iter().enumerate() {
        if start == n && y + h >= top {
            start = i;
        }
        if y > bottom {
            end = i;
            break;
        }
        y += h;
    }
    let mut start = start.min(n.saturating_sub(1)) / WINDOW_STEP * WINDOW_STEP;
    let mut end = (end.div_ceil(WINDOW_STEP) * WINDOW_STEP).min(n);
    // While the viewport is being resized, the window does not grow: a
    // zoom to full screen would otherwise mount twice the blocks in its
    // first steps and re-wrap them all at every step after. It keeps the
    // blocks mounted that the new one also wants, as long as they still
    // cover the visible part; the resize's end takes the new one.
    if resizing {
        let (was_start, was_end) = rv.mounted_window.get();
        let (kept_start, kept_end) = (start.max(was_start), end.min(was_end));
        if kept_start < kept_end {
            let kept_top = top_lead + pitches[..kept_start].iter().sum::<f32>();
            let kept_bottom: f32 = kept_top + pitches[kept_start..kept_end].iter().sum::<f32>();
            if (kept_start == 0 || kept_top <= scroll_y)
                && (kept_end == n || kept_bottom >= scroll_y + viewport)
            {
                (start, end) = (kept_start, kept_end);
            }
        }
    }
    // The selection's blocks stay mounted: the caret, the keys and the
    // input method need their text. A selection far from the viewport
    // widens the window to it only when it is near; otherwise scrolling to
    // the caret (which every edit does) brings it in.
    let selection = rv.st.borrow().selection().clone();
    let tree = rv.tree.borrow();
    for pos in [selection.from(), selection.to()] {
        if let Some(i) = block_index_at(&tree, items, pos, Affinity::Upstream)
            && i + WINDOW_STEP * 4 >= start
            && i <= end + WINDOW_STEP * 4
        {
            start = start.min(i / WINDOW_STEP * WINDOW_STEP);
            end = end.max((i + 1).div_ceil(WINDOW_STEP) * WINDOW_STEP);
        }
    }
    let end = end.min(n);
    rv.mounted_window.set((start, end));
    let top = top_lead + pitches[..start].iter().sum::<f32>();
    let above = upper_spacer(items, &rooms, start, top);
    let geo = rv.geo.borrow();
    geo.upper_spacer.set(UpperSpacer {
        first: items[start].id,
        asked: above,
        ..geo.upper_spacer.get()
    });
    let below = pitches[end..].iter().sum();
    Window {
        start,
        end,
        above,
        below,
    }
}

/// Index of the top-level block containing `pos`.
pub(super) fn block_index(rv: &Rv, pos: usize, affinity: Affinity) -> Option<usize> {
    let tree = rv.tree.borrow();
    block_index_at(&tree, tree.children.get(&DOC)?, pos, affinity)
}

/// Index of the top-level block containing `pos` when it is outside the window.
/// Cached frames of such blocks can supply heights but their origins are stale.
pub(super) fn unmounted_block_index(rv: &Rv, pos: usize, affinity: Affinity) -> Option<usize> {
    let tree = rv.tree.borrow();
    let items = tree.children.get(&DOC)?;
    if items.len() <= WINDOWED_BLOCKS {
        return None;
    }
    let idx = block_index_at(&tree, items, pos, affinity)?;
    let (start, end) = rv.mounted_window.get();
    (!(start..end).contains(&idx)).then_some(idx)
}

/// Estimated bounds of an unmounted top-level block, in the content box.
/// The space between blocks counts toward the origin but not the height.
pub(super) fn estimate_block_rect(rv: &Rv, index: usize) -> Bounds<Points> {
    let tree = rv.tree.borrow();
    let items = &tree.children[&DOC];
    let geo = rv.geo.borrow();
    let rooms = block_rooms(rv, &geo, items);
    let inset = geo.insets.get(&DOC).copied().unwrap_or_default();
    let y = geo.top_lead.get() + rooms[..index].iter().map(|room| room.pitch).sum::<f32>();
    Bounds::new(
        Point::new(inset.x, inset.y + px(y)),
        Size::new(
            rv.document_size.get_untracked().width,
            px(rooms[index].height),
        ),
    )
}

/// The document's blocks: every one, or, in a long document, those near
/// the viewport between two spacers ([`doc_window`]).
fn doc_blocks(rv: Rv) -> Vec<AnyElement> {
    let window_rv = rv.clone();
    let window = computed(move || {
        window_rv.doc_rev.get();
        window_rv.doc_frames_rev.get();
        window_rv.sel_rev.get();
        window_rv.window_settled.get();
        let tree = window_rv.tree.borrow();
        let items = tree
            .children
            .get(&DOC)
            .map(Vec::as_slice)
            .unwrap_or_default();
        doc_window(&window_rv, items)
    });
    let list_rv = rv.clone();
    let list = computed(move || {
        list_rv.doc_rev.get();
        let w = window.get();
        let tree = list_rv.tree.borrow();
        let items = tree
            .children
            .get(&DOC)
            .map(Vec::as_slice)
            .unwrap_or_default();
        items[w.start.min(items.len())..w.end.min(items.len())].to_vec()
    });
    // A spacer is there only while it stands for blocks, so a short
    // document's box has its blocks alone, as before.
    let spacer_rv = rv.clone();
    let spacer = move |above: bool| {
        let height = move || {
            let w = window.get();
            if above { w.above } else { w.below }
        };
        let shown = computed(move || height() > 0.0);
        let rv = spacer_rv.clone();
        dynamic(move || {
            let rv = rv.clone();
            shown.get().then(|| {
                view()
                    .on_layout(move |b: &Bounds<Points>| {
                        if above {
                            let geo = rv.geo.borrow();
                            geo.upper_spacer.set(UpperSpacer {
                                laid_out: b.size.height.0,
                                ..geo.upper_spacer.get()
                            });
                        }
                    })
                    // Keep the spacer in layout without treating it as a reading anchor.
                    .invisible()
                    .flex_shrink_0()
                    .h(move || Length::from(px(height())))
                    .into_element()
            })
        })
    };
    vec![
        spacer(true),
        each(
            list,
            |b: &BlockItem| b.id,
            move |item, _| block(rv.clone(), item),
        ),
        spacer(false),
    ]
}

/// What the block's view is.
enum Kind {
    View(Arc<dyn NodeView>),
    Text,
    Image,
    Atom,
    Container,
    /// A `details` block: its marker and summary line, then its content
    /// while open.
    Details,
}

/// A block: its node's part, and its content.
fn block(rv: Rv, item: ReadSignal<BlockItem>) -> AnyElement {
    let first = item.get_untracked();
    let (id, parent) = (first.id, first.parent);
    let kind = match rv.node_view(first.node.ty().name()) {
        Some(v) => Kind::View(v),
        None if first.node.is_textblock() => Kind::Text,
        None if render_kind(&first.node) == Some("details") => Kind::Details,
        None if (first.node.is_leaf() || first.node.is_atom())
            && render_kind(&first.node) == Some("image") =>
        {
            Kind::Image
        }
        None if first.node.is_leaf() || first.node.is_atom() => Kind::Atom,
        None => Kind::Container,
    };
    let props = rv.props;
    let terminal = crate::terminal::is_terminal();
    // A terminal's rule is a row of `─` across the editor: the app's
    // hairline (`h-px`) has no row there, so its look stays out.
    if terminal && matches!(kind, Kind::Atom) && dom_tag(&first.node) == Some("hr") {
        return view()
            .on_layout(move |b: &Bounds<Points>| rv.set_frame(id, Some(parent), *b))
            .child(crate::terminal::rule_line())
            .into_element();
    }
    let (class_rv, style_rv, layout_rv) = (rv.clone(), rv.clone(), rv.clone());
    let look = Rc::new(RefCell::new(NodeLook::default()));
    let class_look = look.clone();
    let active = rv.watch_block(id);
    // A node view's slot is framed in its block (`slot`): the block's ref
    // measures it there, and its size, which changes when the view's own
    // parts around the slot do, has it measured again.
    let slotted = match &kind {
        Kind::View(v) if v.editable_content_slot() => {
            Some((element_ref(), signal(Size::default())))
        }
        _ => None,
    };
    let scroll_table =
        table_role(first.node.ty()) == Some(TableRole::Table) && !matches!(kind, Kind::View(_));
    let scroll_frame = scroll_table.then(|| {
        signal((
            Bounds::<Points>::default(),
            Bounds::<Points>::default(),
            px(0.),
        ))
    });
    let wrapper = match slotted {
        Some((block_ref, _)) => view().element_ref(&block_ref),
        None => view(),
    };
    let wrapper = wrapper.on_layout(move |b: &Bounds<Points>| {
        if let Some(frame) = scroll_frame {
            frame.update(|parts| parts.1 = *b);
            update_scrolled_table(&layout_rv, id, parent, frame);
        } else {
            layout_rv.set_frame(id, Some(parent), *b);
        }
        if let Some((_, size)) = slotted
            && size.get_untracked() != b.size
        {
            size.set(b.size);
        }
    });
    // A list's item carries its marker, placed in the indent before it;
    // a terminal's goes in flow before the content instead, as TextView
    // sets its markers, since its Cells round the indent down.
    let marked = list_marker(&rv, &first).is_some();
    let wrapper = match marked {
        true if terminal => wrapper.flex_row().child(marker(rv.clone(), item, true)),
        true => wrapper.relative().child(marker(rv.clone(), item, false)),
        false => wrapper,
    };
    // A table's data (map, widths, cell rects and placements) is memoized
    // per table block id for its cells, grid tracks and controls to share.
    if table_role(first.node.ty()) == Some(TableRole::Table) {
        match &kind {
            Kind::View(v) if !v.editable_content_slot() => {}
            _ => rv.track_table(id, item),
        }
    }
    // Tables are grids of their cells (`table.rs`).
    let wrapper = match (table_role(first.node.ty()), &kind) {
        (_, Kind::View(_)) => wrapper,
        (Some(TableRole::Table), _) => table::grid(wrapper, &rv, item),
        (Some(TableRole::Cell | TableRole::HeaderCell), _) => table::cell(wrapper, &rv, item),
        _ => wrapper,
    };
    // The parts' classes and styles after the block's own styles: a table's
    // theme colors are bound, and an app's typed part style bound before
    // them would be covered by them.
    let wrapper = wrapper.app_class(move || {
        let it = item.get();
        let (selected, focused) = active.get();
        let mut look = class_look.borrow_mut();
        look.read(&class_rv, &it);
        props.classes.with(|c| {
            let mut list = parts::node_classes(c, &it.node);
            list.extend(look.classes.iter().cloned());
            if selected && let Some(s) = c.part(Part::SelectedNode) {
                list.push(s.to_string());
            }
            if focused && let Some(s) = c.part(Part::FocusedNode) {
                list.push(s.to_string());
            }
            parts::join(list)
        })
    });
    let typed = props.styles.with_untracked(RichEditorStyles::blocks_typed);
    let wrapper = state_part_style(wrapper, typed, move || {
        let it = item.get();
        let (selected, focused) = active.get();
        let mut look = look.borrow_mut();
        look.read(&style_rv, &it);
        props.styles.with(|s| {
            let mut list = parts::node_styles(s, &it.node);
            list.extend(look.styles.iter().cloned());
            if selected && let Some(style) = s.part(Part::SelectedNode) {
                list.push(style.clone());
            }
            if focused && let Some(style) = s.part(Part::FocusedNode) {
                list.push(style.clone());
            }
            merge_styles(&list)
        })
    });
    let task = render_kind(&first.node) == Some("task");
    let content = match kind {
        Kind::View(view) => {
            let slot_in = slotted.map(|(block_ref, size)| (block_ref, size.read_only()));
            Some(node_view_block(rv.clone(), item, view, slot_in, active).into_element())
        }
        Kind::Text => Some(text_block(rv.clone(), item, id).into_element()),
        Kind::Image => Some(dynamic(move || image_of(&item.get().node).0).into_element()),
        Kind::Atom => None,
        // A terminal's quote has a bar of `│` down its left side, as a
        // Markdown source's `>`: the app's one-sided border has no Cell.
        Kind::Container if terminal && dom_tag(&first.node) == Some("blockquote") => {
            Some(crate::terminal::quoted(blocks(rv.clone(), id)).into_element())
        }
        Kind::Container => Some(blocks(rv.clone(), id).into_element()),
        Kind::Details => Some(details_block(rv.clone(), item, id).into_element()),
    };
    // A task item is a row: its checkbox, then its content (Tiptap's
    // `<label><input></label><div>`), so the checkbox is inside the item
    // and takes presses.
    // The content's holder is not the item's origin: the blocks in it are
    // framed in the holder, so its offset is noted (`Geometry::insets`).
    let inset_rv = rv.clone();
    let holder = move |content: Option<AnyElement>| {
        view()
            .flex_1()
            .min_w(px(0.0))
            .on_layout(move |b: &Bounds<Points>| inset_rv.set_inset(id, b.origin))
            .children(content)
    };
    if task {
        return wrapper
            .flex_row()
            .child(task_checkbox(rv, item))
            .child(holder(content))
            .into_element();
    }
    if marked && terminal {
        return wrapper.child(holder(content)).into_element();
    }
    let block = wrapper.children(content);
    if let Some(frame) = scroll_frame {
        let layout_rv = rv.clone();
        let geo = rv.geo.clone();
        let handle = element_ref();
        geo.borrow_mut().table_scroll_handles.insert(id, handle);
        cleanup(move || {
            let mut geo = geo.borrow_mut();
            geo.table_scroll.remove(&id);
            geo.table_scroll_handles.remove(&id);
        });
        return scroll()
            .element_ref(&handle)
            .horizontal()
            .w_full()
            .flex_shrink_0()
            .keyboard_taps(KeyboardTaps::Always)
            .test_id("rich-editor-table-scroll")
            .on_layout(move |b: &Bounds<Points>| {
                frame.update(|parts| parts.0 = *b);
                update_scrolled_table(&layout_rv, id, parent, frame);
            })
            .on_scroll(move |e: &ScrollEvent| {
                if frame.with_untracked(|parts| parts.2 == e.offset.x) {
                    return;
                }
                frame.update(|parts| parts.2 = e.offset.x);
                update_scrolled_table(&rv, id, parent, frame);
                rv.cx.emit(super::RichEditorEvent::TableScroll);
            })
            .child(block)
            .into_element();
    }
    block.into_element()
}

fn update_scrolled_table(
    rv: &Rv,
    id: u64,
    parent: u64,
    frame: Signal<(Bounds<Points>, Bounds<Points>, Points)>,
) {
    let (viewport, grid, offset) = frame.get_untracked();
    let visible = (offset, viewport.size.width);
    if rv.geo.borrow_mut().table_scroll.insert(id, visible) != Some(visible) {
        rv.table_moved(id, Some(parent));
    }
    let origin = Point::new(
        viewport.origin.x + grid.origin.x - offset,
        viewport.origin.y + grid.origin.y,
    );
    rv.set_frame(id, Some(parent), Bounds::new(origin, grid.size));
}

/// The tag of the element the node's spec renders as (`to_dom`), when it
/// is a fixed one: `blockquote`, `hr`.
fn dom_tag(node: &Node) -> Option<&str> {
    match node.ty().spec().to_dom.as_ref()? {
        DomOutputSpec::Element { tag, .. } => Some(tag),
        _ => None,
    }
}

/// How the view renders a node without a node view: its spec's
/// `extra.render` (`"image"`: an `Image` of its `src`; `"task"`: a task
/// item with a checkbox of its `checked`).
pub(super) fn render_kind(node: &Node) -> Option<&str> {
    node.ty().spec().extra.get("render")?.as_str()
}

/// An image node's `Image`: its `src` (a URL, a file path or `file:` URL,
/// a `data:` URI, as `Image` takes them), `alt` (what screen readers say)
/// and its `width` and `height` in points. A side it leaves out follows
/// the image's natural size once known ([`image_box`]). With it, the aspect
/// ratio it shows at, once its size is known.
fn image_of(node: &Node) -> (View, impl Fn() -> Option<f32> + Copy + 'static) {
    let attrs = node.attrs();
    let src = attrs
        .get("src")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let number = |key: &str| {
        attrs.get(key).and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                .map(|n| n as f32)
        })
    };
    let (width, height) = (number("width"), number("height"));
    // Its natural size, for the sides it leaves out (an image has no size
    // of its own in layout: one without both sides showed nothing).
    let natural = signal(None::<(f32, f32)>);
    if (width.is_none() || height.is_none()) && !src.is_empty() {
        let src = src.clone();
        spawn(async move {
            if let Ok(size) = image_size(src).await {
                natural.set(Some((size.width.0 as f32, size.height.0 as f32)));
            }
        });
    }
    let mut el = image(src);
    if let Some(alt) = attrs.get("alt").and_then(Value::as_str) {
        el = el.label(alt.to_owned());
    }
    let size = move || image_box(width, height, natural.get());
    let known = move || match size() {
        (w, h) if w > 0.0 && h > 0.0 => Some(w / h),
        _ => None,
    };
    // Until then the image takes no height, as `size` says.
    let aspect = move || known().unwrap_or(1e6);
    // The app's classes are on the node's box, which may be smaller than the
    // image. A box between them takes the image's size, within the node's
    // width, and shrinks to its height. The image is placed over that box
    // once it is laid out: a share of its height in the flow means nothing
    // while the height comes from the content.
    let fitted = view()
        .relative()
        .w(move || px(size().0))
        .max_w_full()
        .min_h(px(0.0))
        .flex_shrink_1()
        .child(
            view()
                .w_full()
                .aspect_ratio(aspect)
                .min_h(px(0.0))
                .flex_shrink_1(),
        )
        .child(
            el.absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w_full()
                .aspect_ratio(aspect)
                .max_h_full(),
        );
    (fitted, known)
}

/// The size an image node shows at, in points: the `width` and `height`
/// it asks for; a side it leaves out from the other and the aspect ratio
/// of its `natural` size; its natural size (a pixel a point, as a browser
/// takes it) when it asks for neither. A side that cannot be known yet is
/// 0.
fn image_box(width: Option<f32>, height: Option<f32>, natural: Option<(f32, f32)>) -> (f32, f32) {
    let natural = natural.filter(|(w, h)| *w > 0.0 && *h > 0.0);
    let aspect = natural.map(|(w, h)| w / h);
    match (width, height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, aspect.map_or(0.0, |a| w / a)),
        (None, Some(h)) => (aspect.map_or(0.0, |a| h * a), h),
        (None, None) => natural.unwrap_or_default(),
    }
}

/// A task item's checkbox, before the item's content: unstyled
/// (`taskCheckbox` part); an app that styles the `taskCheckmark` part gets
/// a `✓` in it while the item is done, as a text view's task marker has
/// (without that part, nothing is drawn, as before it was added); a press sets
/// the item's `checked` (an `AttrStep`), disabled while the document cannot
/// be edited.
fn task_checkbox(rv: Rv, item: ReadSignal<BlockItem>) -> impl IntoElement {
    let props = rv.props;
    let checked = move || {
        item.get()
            .node
            .attrs()
            .get("checked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let press_rv = rv.clone();
    let mark_rv = rv.clone();
    // The part is the checkbox's box; the checkbox fills it. The box
    // follows the item's state, so the app's `checked:` classes show it.
    view()
        .project_checked(checked)
        .app_class(move || props.classes.with(|c| c.part(Part::TaskCheckbox).cloned()))
        .inline_style(move || {
            props
                .styles
                .with(|s| s.part(Part::TaskCheckbox).cloned().unwrap_or_default())
        })
        .child(
            crate::checkbox()
                .checked(checked)
                .disabled(move || !props.editable.get())
                .on_change(move |next: &bool| {
                    if let Some(pos) = press_rv.block_pos(item.get_untracked().id) {
                        press_rv.set_checked(pos, *next);
                    }
                })
                .size_full()
                .items_center()
                .justify_center()
                .indicator(when(
                    move || {
                        checked()
                            && (props
                                .classes
                                .with(|c| c.part(Part::TaskCheckmark).is_some())
                                || props.styles.with(|s| s.part(Part::TaskCheckmark).is_some()))
                    },
                    move || {
                        part(
                            text("\u{2713}")
                                // The checkbox says its state; the glyph is no
                                // name of it.
                                .accessibility_elements_hidden(true)
                                .text_size(px(12.0))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(move || theme().foreground),
                            &mark_rv,
                            Part::TaskCheckmark,
                        )
                    },
                )),
        )
}

/// What marks the children of a node whose spec's `extra.listMarker` is
/// `"bullet"` or `"ordered"`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ListMarker {
    Bullet,
    Ordered,
}

/// The marker kind of `it`'s parent, if it marks its children.
fn list_marker(rv: &Rv, it: &BlockItem) -> Option<ListMarker> {
    let pos = rv.block_pos(it.id)?;
    let state = rv.st.borrow();
    let at = state.doc().resolve(pos).ok()?;
    marker_kind(at.parent())
}

fn marker_kind(node: &Node) -> Option<ListMarker> {
    match node.ty().spec().extra.get("listMarker")?.as_str()? {
        "bullet" => Some(ListMarker::Bullet),
        "ordered" => Some(ListMarker::Ordered),
        _ => None,
    }
}

/// The text of `it`'s marker: a bullet by its depth among bulleted lists
/// (disc, circle, square, around again deeper), or its number from
/// the list's start (`extra.listMarkerStart` names that attribute,
/// `order` by default; 1., a., i. by depth). In a terminal the number is
/// right-aligned to the list's widest and a space follows the marker, so
/// the items' content lines up after it.
fn marker_text(rv: &Rv, it: &BlockItem, terminal: bool) -> Option<String> {
    let pos = rv.block_pos(it.id)?;
    let state = rv.st.borrow();
    let at = state.doc().resolve(pos).ok()?;
    let list = at.parent();
    match marker_kind(list)? {
        ListMarker::Ordered => {
            let attr = list
                .ty()
                .spec()
                .extra
                .get("listMarkerStart")
                .and_then(Value::as_str)
                .unwrap_or("start");
            let start = list.attrs().get(attr).and_then(Value::as_i64).unwrap_or(1);
            let n = start + at.index(at.depth) as i64;
            // Nested numbered lists count 1., a., i. in turn, as Google Docs
            // and Notion do, so each level reads apart.
            let depth = (0..at.depth)
                .filter(|&d| marker_kind(at.node(d)) == Some(ListMarker::Ordered))
                .count();
            let label = format!("{}.", ordered_label(depth, n));
            if !terminal {
                return Some(label);
            }
            let widest = (0..list.child_count() as i64)
                .map(|i| ordered_label(depth, start + i).chars().count() + 1)
                .max()
                .unwrap_or(0);
            Some(format!("{label:>widest$} "))
        }
        ListMarker::Bullet => {
            let depth = (0..at.depth)
                .filter(|&d| marker_kind(at.node(d)) == Some(ListMarker::Bullet))
                .count();
            // Disc, circle, square, and around again deeper down.
            let bullet = ["•", "◦", "▪"][depth % 3];
            Some(if terminal {
                format!("{bullet} ")
            } else {
                bullet.to_owned()
            })
        }
    }
}

/// Item `n`'s number in an ordered list `depth` ordered lists deep: 1,
/// then a, then i, and around again.
fn ordered_label(depth: usize, n: i64) -> String {
    match (depth % 3, n) {
        (1, 1..) => alpha(n as u64),
        (2, 1..) => roman(n as u64),
        _ => n.to_string(),
    }
}

/// `n` in lower-case letters: a … z, aa, ab, ….
fn alpha(mut n: u64) -> String {
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(b'a' + (n % 26) as u8);
        n /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `n` in lower-case Roman numerals.
fn roman(mut n: u64) -> String {
    const DIGITS: [(u64, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (value, digits) in DIGITS {
        while n >= value {
            out.push_str(digits);
            n -= value;
        }
    }
    out
}

/// A list item's marker: in the indent before its content, its end
/// against it, as a browser places it (the app's classes give the item
/// its indent); in a `terminal`, in flow before the content, where Cells
/// would round the indent below a number's width. The view draws it; the
/// document has no marker.
fn marker(rv: Rv, item: ReadSignal<BlockItem>, terminal: bool) -> impl IntoElement {
    dynamic(move || {
        rv.doc_rev.get();
        let it = item.get();
        let label = marker_text(&rv, &it, terminal)?;
        let part = match list_marker(&rv, &it)? {
            ListMarker::Bullet => Part::BulletMarker,
            ListMarker::Ordered => Part::OrderedMarker,
        };
        // The first line's typography (and the space above it), so the
        // marker sits on that line's baseline as a browser's does; the
        // marker's part comes after it.
        let first = it.node.first_child().cloned();
        let props = rv.props;
        let typography = move || {
            props.classes.with(|c| {
                let mut list: Vec<String> = first
                    .as_ref()
                    .map(|n| parts::node_classes(c, n))
                    .unwrap_or_default()
                    .iter()
                    .flat_map(|class| class.split_whitespace())
                    .filter(|t| first_line_class(t))
                    .map(str::to_owned)
                    .collect();
                list.extend(c.part(part).cloned().map(|s| s.to_string()));
                parts::join(list)
            })
        };
        let marker = text(label).app_class(typography);
        // A terminal's is in flow before the content, its own spaces
        // aligning it (`marker_text`).
        let marker = match terminal {
            true => marker.flex_none(),
            false => marker
                .absolute()
                .top(px(0.0))
                .right(relative(1.0))
                // A box wide enough for numbers, the marker at its end, as
                // TextView places its markers.
                .w(px(32.0))
                .pe(px(6.0))
                .text_right(),
        };
        Some(
            marker
                .pointer_events(PointerEvents::None)
                // Drawn for the eye, as the items' text is (`text_block`).
                .accessibility_elements_hidden(true)
                .inline_style(move || {
                    props
                        .styles
                        .with(|s| s.part(part).cloned().unwrap_or_default())
                }),
        )
    })
}

/// Whether a class of an item's first block sets how its first line sits:
/// its font, size, line height and the space above it (not its box: a code
/// block's background stays its own).
fn first_line_class(class: &str) -> bool {
    let utility = class.rsplit(':').next().unwrap_or(class);
    [
        "text-",
        "leading-",
        "font-",
        "tracking-",
        "pt-",
        "py-",
        "p-",
        "mt-",
        "my-",
    ]
    .iter()
    .any(|p| utility.starts_with(p))
        && !matches!(
            utility,
            "text-left" | "text-center" | "text-right" | "text-justify" | "text-start" | "text-end"
        )
        || matches!(utility, "italic" | "not-italic")
}

/// What the node decorations over a block give it. Its classes and its style
/// both ask, so it is kept for the revisions it was read at.
#[derive(Default)]
struct NodeLook {
    /// The decorations' revision, the document's and the node's size.
    at: Option<(u64, u64, usize)>,
    classes: Vec<String>,
    /// The decorations' `style` attributes, and what they declare: read
    /// again (and what is wrong in them logged) only when they change.
    css: Vec<String>,
    styles: Vec<Style>,
}

impl NodeLook {
    /// Reads it for `it`, following the decorations and, with any, the
    /// document.
    fn read(&mut self, rv: &Rv, it: &BlockItem) {
        let deco_rev = rv.deco_rev.get();
        let none = rv.decorations.borrow().is_empty();
        let doc_rev = if none { 0 } else { rv.doc_rev.get() };
        let size = it.node.node_size();
        let at = Some((deco_rev, doc_rev, size));
        if self.at == at {
            return;
        }
        self.at = at;
        self.classes.clear();
        let mut css = Vec::new();
        if !none && let Some(pos) = rv.block_pos(it.id) {
            for set in rv.decorations.borrow().iter() {
                for d in set.find(Some(pos), Some(pos)) {
                    if let DecorationKind::Node { attrs } = &d.kind
                        && (d.from, d.to) == (pos, pos + size)
                    {
                        self.classes.extend(attr_of(attrs, "class"));
                        css.extend(attr_of(attrs, "style"));
                    }
                }
            }
        }
        if self.css != css {
            self.styles = css.iter().map(|css| parts::css_style(css)).collect();
            self.css = css;
        }
    }
}

fn attr_of(attrs: &std::collections::BTreeMap<String, Value>, name: &str) -> Option<String> {
    attrs.get(name).and_then(Value::as_str).map(str::to_owned)
}

/// A piece of a textblock's text.
#[derive(Debug, Clone, PartialEq)]
enum Piece {
    /// Text with its marks, its inline decorations' classes and `style`
    /// attributes and, in a highlighted code block, its token.
    Text {
        text: String,
        source_bytes: std::ops::Range<usize>,
        marks: Vec<Mark>,
        classes: Vec<String>,
        styles: Vec<String>,
        token: Option<Token>,
    },
    /// An inline leaf node at `offset` of the content, drawn as `text`
    /// where it has one ([`Rv::leaf_text`]).
    Leaf {
        node: Node,
        offset: usize,
        text: Option<String>,
    },
    /// A view decoration at `offset` of the content, with its `key` and
    /// its box's `class`.
    View {
        view: DecorationView,
        key: Option<Value>,
        class: Option<String>,
        offset: usize,
    },
    /// What an input method is composing at the caret, before the
    /// document holds it: drawn in the line, in its block's typography.
    Composition { text: String },
    /// What keeps an empty textblock a line high.
    Filler,
}

impl Piece {
    /// Whether they draw the same: a view decoration that only moved does.
    fn draws_as(&self, other: &Piece) -> bool {
        match (self, other) {
            (
                Piece::View {
                    view, key, class, ..
                },
                Piece::View {
                    view: other_view,
                    key: other_key,
                    class: other_class,
                    ..
                },
            ) => match (key, other_key) {
                (Some(a), Some(b)) => a == b,
                (None, None) => view == other_view && class == other_class,
                _ => false,
            },
            _ => self == other,
        }
    }
}

/// What an inline decoration gives the text in `from..to` of a textblock's
/// content: its `class` and `style`, and its place among the decorations.
struct InlineLook {
    from: usize,
    to: usize,
    orig: usize,
    class: Option<String>,
    style: Option<String>,
}

/// A textblock's content as pieces, and the map of its positions.
#[derive(Debug, Clone, PartialEq, Default)]
struct Inline {
    pieces: Vec<Piece>,
    map: InlineMap,
}

/// The pieces of textblock `node` whose content starts at `start`, under
/// `decorations`, with `composition` (its position and text) where it is
/// in the block; `leaf_text` is the text an inline leaf is drawn as;
/// `tokens` color a code block's text (offsets in its content).
fn inline_of(
    node: &Node,
    start: usize,
    decorations: &[Decoration],
    composition: Option<(usize, &str)>,
    tokens: &[(usize, usize, Token)],
    leaf_text: impl Fn(&Node) -> Option<String>,
) -> Inline {
    let size = node.content().size();
    let end = start + size;
    // Where inline decorations and tokens start and end, and views sit.
    let mut cuts: Vec<usize> = Vec::with_capacity(tokens.len() * 2 + decorations.len() * 2);
    for (a, b, _) in tokens {
        cuts.extend([*a, *b]);
    }
    let mut inline: Vec<InlineLook> = Vec::new();
    let mut raw_conceals: Vec<(usize, usize)> = Vec::new();
    let mut raw_glyphs: Vec<(usize, char)> = Vec::new();
    // The view decorations and what an input method composes.
    let mut widgets: Vec<(usize, i32, Piece)> = Vec::new();
    for d in decorations {
        match &d.kind {
            DecorationKind::Inline { attrs, .. }
                if d.from < end && d.to > start && d.from < d.to =>
            {
                let (a, b) = (d.from.max(start) - start, d.to.min(end) - start);
                cuts.extend([a, b]);
                let (class, style) = (attr_of(attrs, "class"), attr_of(attrs, "style"));
                if class.is_some() || style.is_some() {
                    let orig = inline.len();
                    inline.push(InlineLook {
                        from: a,
                        to: b,
                        orig,
                        class,
                        style,
                    });
                }
            }
            DecorationKind::Replacement(None) if d.from < end && d.to > start && d.from < d.to => {
                let (a, b) = (d.from.max(start) - start, d.to.min(end) - start);
                raw_conceals.push((a, b));
            }
            DecorationKind::Replacement(Some(glyph))
                if d.from >= start && d.to <= end && d.to.checked_sub(d.from) == Some(1) =>
            {
                raw_glyphs.push((d.from - start, *glyph));
            }
            DecorationKind::View { view, side } if d.from >= start && d.from <= end => {
                let at = d.from - start;
                cuts.push(at);
                widgets.push((
                    at,
                    *side,
                    Piece::View {
                        view: view.clone(),
                        key: d.key().cloned(),
                        class: attr_of(&d.spec, "class"),
                        offset: at,
                    },
                ));
            }
            _ => {}
        }
    }
    // After the caret's position, so the caret's offset (and the input
    // method's candidates at it) stays at the composition's start; the
    // drawn caret goes past it (`Geometry::caret_glyph_rect`).
    if let Some((pos, text)) = composition
        && pos >= start
        && pos <= end
        && !text.is_empty()
    {
        cuts.push(pos - start);
        let text = text.to_owned();
        widgets.push((pos - start, COMPOSITION_SIDE, Piece::Composition { text }));
    }
    crate::sort::sort_by_key(&mut widgets, |(at, side, piece)| {
        let rank = match piece {
            Piece::Composition { .. } => 0,
            _ if *side < 0 => i64::from(*side),
            _ => i64::from(*side) + 1,
        };
        (*at, rank)
    });
    let mut out = Inline::default();
    let mut text_at = 0u32;
    let mut emitted = 0usize;
    let mut emit_widgets = |out: &mut Inline, text_at: &mut u32, upto: usize, inclusive: bool| {
        while emitted < widgets.len()
            && (widgets[emitted].0 < upto || (inclusive && widgets[emitted].0 == upto))
        {
            let (at, side, piece) = widgets[emitted].clone();
            let len = match &piece {
                Piece::Composition { text } => utf16_len(text) as u32,
                _ => 1,
            };
            out.pieces.push(piece);
            out.map.runs.push(Run {
                doc: at,
                doc_len: 0,
                text: *text_at,
                text_len: len,
                side,
            });
            *text_at += len;
            emitted += 1;
        }
    };
    let mut conceals: Vec<(usize, usize)> = Vec::new();
    let mut glyphs: Vec<(usize, char)> = Vec::new();
    if !raw_conceals.is_empty() || !raw_glyphs.is_empty() {
        // Collect mid-surrogate UTF-16 offsets across the entire textblock once
        // so validity depends only on document positions (never on mark splits).
        let mut mid_surrogates: Vec<usize> = Vec::new();
        let mut node_off = 0usize;
        for child in node.content().iter() {
            let child_len = child.node_size();
            if let Some(text) = child.text()
                && text.len() != child_len
            {
                let mut acc = node_off;
                for ch in text.chars() {
                    if ch.len_utf16() == 2 {
                        mid_surrogates.push(acc + 1);
                    }
                    acc += ch.len_utf16();
                }
            }
            node_off += child_len;
        }
        let is_boundary =
            |u: usize| mid_surrogates.is_empty() || mid_surrogates.binary_search(&u).is_err();
        for &(a, b) in &raw_conceals {
            if is_boundary(a) && is_boundary(b) {
                conceals.push((a, b));
                cuts.extend([a, b]);
            }
        }
        for &(pos, ch) in &raw_glyphs {
            if is_boundary(pos) && is_boundary(pos + 1) {
                glyphs.push((pos, ch));
                cuts.extend([pos, pos + 1]);
            }
        }
        conceals.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(conceals.len());
        for (a, b) in conceals {
            if let Some(last) = merged.last_mut()
                && a <= last.1
            {
                last.1 = last.1.max(b);
            } else {
                merged.push((a, b));
            }
        }
        conceals = merged;
        glyphs.sort_by_key(|&(pos, _)| pos);
        glyphs.dedup_by_key(|g| g.0);
    }
    cuts.sort_unstable();
    cuts.dedup();
    if inline.len() > 1 && !inline.windows(2).all(|w| w[0].from <= w[1].from) {
        inline.sort_unstable_by_key(|d| (d.from, d.orig));
    }
    let tokens_disjoint_sorted = tokens
        .windows(2)
        .all(|w| w[0].0 <= w[0].1 && w[0].1 <= w[1].0)
        && tokens.last().is_none_or(|t| t.0 <= t.1);
    let sorted_tokens: Vec<(usize, usize, usize, Token)> = if tokens_disjoint_sorted {
        Vec::new()
    } else {
        let mut v: Vec<_> = tokens
            .iter()
            .enumerate()
            .filter(|(_, (a, b, _))| a < b)
            .map(|(i, &(a, b, t))| (a, b, i, t))
            .collect();
        v.sort_unstable_by_key(|t| (t.0, t.2));
        v
    };
    let mut cut_idx = 0usize;
    let mut conceal_idx = 0usize;
    let mut glyph_idx = 0usize;
    let mut inline_idx = 0usize;
    let mut active_inline: Vec<(usize, usize, usize)> = Vec::new();
    let mut token_idx = 0usize;
    let mut active_tokens: Vec<(usize, usize, Token)> = Vec::new();
    let mut offset = 0usize;
    for child in node.content().iter() {
        let len = child.node_size();
        let child_end = offset + len;
        while cut_idx < cuts.len() && cuts[cut_idx] <= offset {
            cut_idx += 1;
        }
        match child.text() {
            Some(text) => {
                let first_cut = cut_idx;
                while cut_idx < cuts.len() && cuts[cut_idx] < child_end {
                    cut_idx += 1;
                }
                let child_cuts = &cuts[first_cut..cut_idx];
                let ascii = text.len() == len;
                let mut cur_u16 = 0usize;
                let mut cur_byte = 0usize;
                let mut advance_to = |target_u16: usize| -> usize {
                    if ascii {
                        let b = target_u16.min(text.len());
                        cur_u16 = target_u16;
                        cur_byte = b;
                        return b;
                    }
                    while cur_u16 < target_u16 && cur_byte < text.len() {
                        let ch = text[cur_byte..].chars().next().unwrap();
                        let w = ch.len_utf16();
                        if cur_u16 + w > target_u16 {
                            break;
                        }
                        cur_u16 += w;
                        cur_byte += ch.len_utf8();
                    }
                    cur_byte
                };
                let mut from = offset;
                for to in child_cuts.iter().copied().chain([child_end]) {
                    emit_widgets(&mut out, &mut text_at, from, true);
                    while conceal_idx < conceals.len() && conceals[conceal_idx].1 <= from {
                        conceal_idx += 1;
                    }
                    while glyph_idx < glyphs.len() && glyphs[glyph_idx].0 < from {
                        glyph_idx += 1;
                    }
                    let concealed = conceal_idx < conceals.len()
                        && conceals[conceal_idx].0 <= from
                        && conceals[conceal_idx].1 >= to;
                    let glyph = (!concealed
                        && glyph_idx < glyphs.len()
                        && glyphs[glyph_idx].0 == from
                        && to == from + 1)
                        .then(|| glyphs[glyph_idx].1);
                    let (piece, rendered_len, source_bytes) = if concealed {
                        (None, 0, 0..0)
                    } else if let Some(ch) = glyph {
                        let b0 = advance_to(from - offset);
                        let b1 = advance_to(to - offset);
                        (Some(ch.to_string()), ch.len_utf16() as u32, b0..b1)
                    } else if from == offset && to == child_end {
                        (Some(text.to_owned()), len as u32, 0..text.len())
                    } else {
                        let b0 = advance_to(from - offset);
                        let b1 = advance_to(to - offset);
                        (Some(text[b0..b1].to_owned()), (to - from) as u32, b0..b1)
                    };
                    let (classes, styles) = if inline.is_empty() {
                        (Vec::new(), Vec::new())
                    } else {
                        active_inline.retain(|&(b, _, _)| b > from);
                        while inline_idx < inline.len() && inline[inline_idx].from <= from {
                            let InlineLook { to: b, orig, .. } = inline[inline_idx];
                            if b > from {
                                let pos = active_inline.partition_point(|&(_, o, _)| o < orig);
                                active_inline.insert(pos, (b, orig, inline_idx));
                            }
                            inline_idx += 1;
                        }
                        let looks = active_inline.iter().map(|&(_, _, idx)| &inline[idx]);
                        (
                            looks.clone().filter_map(|l| l.class.clone()).collect(),
                            looks.filter_map(|l| l.style.clone()).collect(),
                        )
                    };
                    let token = if tokens.is_empty() {
                        None
                    } else if tokens_disjoint_sorted {
                        while token_idx < tokens.len() && tokens[token_idx].1 <= from {
                            token_idx += 1;
                        }
                        tokens
                            .get(token_idx)
                            .filter(|(a, b, _)| *a <= from && *b >= to)
                            .map(|(_, _, t)| *t)
                    } else {
                        active_tokens.retain(|&(b, _, _)| b > from);
                        while token_idx < sorted_tokens.len() && sorted_tokens[token_idx].0 <= from
                        {
                            let (_, b, orig, tok) = sorted_tokens[token_idx];
                            if b > from {
                                active_tokens.push((b, orig, tok));
                            }
                            token_idx += 1;
                        }
                        active_tokens
                            .iter()
                            .min_by_key(|&&(_, orig, _)| orig)
                            .map(|&(_, _, tok)| tok)
                    };
                    out.map.runs.push(Run {
                        doc: from,
                        doc_len: to - from,
                        text: text_at,
                        text_len: rendered_len,
                        side: 0,
                    });
                    text_at += rendered_len;
                    if let Some(piece) = piece {
                        out.pieces.push(Piece::Text {
                            text: piece,
                            source_bytes,
                            marks: child.marks().to_vec(),
                            classes,
                            styles,
                            token,
                        });
                    }
                    from = to;
                }
            }
            None => {
                emit_widgets(&mut out, &mut text_at, offset, true);
                let text = leaf_text(child);
                let units = text.as_deref().map_or(len, utf16_len) as u32;
                out.map.runs.push(Run {
                    doc: offset,
                    doc_len: len,
                    text: text_at,
                    text_len: units,
                    side: 0,
                });
                text_at += units;
                out.pieces.push(Piece::Leaf {
                    node: child.clone(),
                    offset,
                    text,
                });
            }
        }
        offset += len;
    }
    emit_widgets(&mut out, &mut text_at, size, true);
    // An empty textblock, and one whose text ends in a line break (a hard
    // break, a code block's last newline): the text engine gives the line
    // after a trailing newline no line box with a glyph, so the caret there
    // would be drawn on the line before or too short. A zero-width space
    // gives it one; it maps to the content's end, before which the caret
    // stands. Views at the end (a collaborator's cursor) draw no line
    // break of their own and are looked past.
    let last = out
        .pieces
        .iter()
        .rev()
        .find(|p| !matches!(p, Piece::View { .. }));
    let ends_in_break = match last {
        Some(Piece::Text { text, .. }) => text.ends_with(TextLineBreak::is_mandatory),
        Some(Piece::Leaf { node, text, .. }) => text
            .as_deref()
            .or(node.ty().spec().leaf_text.as_deref())
            .is_some_and(|t| t.ends_with(TextLineBreak::is_mandatory)),
        _ => false,
    };
    if text_at == 0 || ends_in_break {
        out.pieces.push(Piece::Filler);
        out.map.runs.push(Run {
            // An empty (or wholly concealed) textblock's filler anchors the
            // start of the block; a filler after a trailing line break anchors
            // the content's end.
            doc: if text_at == 0 { 0 } else { size },
            doc_len: 0,
            text: text_at,
            text_len: 1,
            side: -1,
        });
        text_at += 1;
    }
    out.map.size = size;
    out.map.len = text_at;
    out
}

/// A textblock's text, its lines and frame reported to the geometry
/// (`owner`: the box its frame is in).
fn text_block(rv: Rv, item: ReadSignal<BlockItem>, owner: u64) -> impl IntoElement {
    let id = item.get_untracked().id;
    let inline_rv = rv.clone();
    // A code block's code and its tokens, once highlighted off the engine
    // thread, and the code being highlighted there.
    let highlighted: Signal<Option<(String, Tokens)>> = signal(None);
    let pending: Rc<RefCell<Option<String>>> = Rc::default();
    let detected: Detected = Rc::default();
    let content = computed(move || {
        inline_rv.deco_rev.get();
        let it = item.get();
        let composition = inline_rv.composition.get().filter(|text| !text.is_empty());
        let has_decos = !inline_rv.decorations.borrow().is_empty();
        let start = if has_decos || composition.is_some() {
            inline_rv.doc_rev.get();
            inline_rv.block_pos(id).unwrap_or(0) + 1
        } else {
            1
        };
        let decorations = if has_decos {
            inline_rv.decorations_in(start, start + it.node.content().size())
        } else {
            Vec::new()
        };
        let head = composition
            .as_ref()
            .map(|_| inline_rv.st.borrow().selection().head());
        let inline = inline_of(
            &it.node,
            start,
            &decorations,
            head.zip(composition.as_deref()),
            &code_tokens(&inline_rv, &it.node, highlighted, &pending, &detected),
            |n| inline_rv.leaf_text(n),
        );
        if let Some(geo) = inline_rv.geo.borrow_mut().texts.get_mut(&id) {
            geo.map = inline.map.clone();
        }
        inline
    });
    let ph_rv = rv.clone();
    let placeholder = computed(move || {
        let it = item.get();
        placeholder_text(&ph_rv, &it)
    });
    let (frame_rv, lines_rv, spans_rv, sel_rv) = (rv.clone(), rv.clone(), rv.clone(), rv);
    // The text's box: its selection boxes, then the text over them.
    let text = text("")
        // The document's text as drawn: the sink's value is that text for
        // screen readers (`DocText`), so it is not read a second time here.
        // The inline images, node views and mark views drawn in it go with
        // it; the value reads them (`read_leaf`: a node's text, an image's
        // `alt`).
        .accessibility_elements_hidden(true)
        // The engine's layout: its lines without the placeholders of
        // spans' padding, so their offsets are the text's, and its own hit
        // testing, caret edges and range boxes.
        .on_text_layout(move |g: &nsh_core::TextGeometry| {
            lines_rv.set_lines(id, g.lines(), g.clone());
        })
        .child({
            // The spans by key: an inline leaf keeps its element while it
            // is the same node at the same place among the block's leaves,
            // so typing before a node view moves it rather than making its
            // box again; unchanged prefix and suffix pieces keep their keys
            // across edits so typing in a large code block updates only the
            // edited spans rather than rebuilding every span in the block.
            let keys = RefCell::new(SpanKeys::default());
            let rows = computed(move || {
                let inline = content.get();
                let mut pieces: Vec<SpanPiece> = inline
                    .pieces
                    .iter()
                    .cloned()
                    .map(SpanPiece::Piece)
                    .collect();
                if inline.pieces == [Piece::Filler]
                    && let Some(label) = placeholder.get()
                {
                    pieces.push(SpanPiece::Placeholder(label));
                }
                keys.borrow_mut().sync(pieces)
            });
            each(
                rows,
                |row: &SpanRow| row.key,
                move |row, _| span(&spans_rv, row, id),
            )
        });
    view()
        .relative()
        .on_layout(move |b: &Bounds<Points>| frame_rv.set_text_frame(id, owner, *b))
        .child(selection_rects(sel_rv, id))
        .child(text)
}

/// A code block's code when it last named no language, and the language
/// the app's `detect_language` gave for it.
type Detected = Rc<RefCell<Option<(String, Option<String>)>>>;

/// The tokens coloring code block `node`'s text, as offsets in its
/// content, when the editor highlights code blocks (`codeBlockHighlight`)
/// and the block has a language (its own, else the extension's
/// `detect_language` or `default_language`): those that cost little now
/// (as `TextView`'s code blocks), the rest set in `highlighted` from off
/// the engine thread.
fn code_tokens(
    rv: &Rv,
    node: &Node,
    highlighted: Signal<Option<(String, Tokens)>>,
    pending: &Rc<RefCell<Option<String>>>,
    detected: &Detected,
) -> Vec<(usize, usize, Token)> {
    use crate::rich_editor::extensions::code_block::{
        code_block_highlight_options, highlights_code_blocks,
    };
    if !node.ty().spec().code
        || !node.content().iter().all(Node::is_text)
        || !highlights_code_blocks(&rv.st.borrow())
    {
        return Vec::new();
    }
    let code = node.text_content();
    let own = node
        .attrs()
        .get("language")
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty());
    let fallback;
    let language = match own {
        Some(language) => language,
        None => {
            let Some(options) = code_block_highlight_options(&rv.st.borrow()) else {
                return Vec::new();
            };
            // The app's guess is asked once per change of the code, not
            // each time the block is drawn again.
            let guess = options.detect_language.as_ref().and_then(|detect| {
                let mut last = detected.borrow_mut();
                match &*last {
                    Some((done, guess)) if *done == code => guess.clone(),
                    _ => {
                        let guess = detect(&code).filter(|l| !l.is_empty());
                        *last = Some((code.clone(), guess.clone()));
                        guess
                    }
                }
            });
            fallback = guess.or_else(|| options.default_language.clone());
            match fallback.as_deref() {
                Some(language) => language,
                None => return Vec::new(),
            }
        }
    };
    let tokens = match crate::text_view::highlight::tokens_now(language, &code) {
        None => return Vec::new(),
        Some(Ok(tokens)) => tokens,
        Some(Err(partial)) => {
            let known = highlighted.with(|h| match h {
                Some((done, tokens)) if *done == code => Some(tokens.clone()),
                _ => None,
            });
            if let Some(tokens) = known {
                tokens
            } else {
                if pending.borrow().as_deref() != Some(code.as_str()) {
                    *pending.borrow_mut() = Some(code.clone());
                    let (language, code, pending) =
                        (language.to_owned(), code.clone(), pending.clone());
                    spawn(async move {
                        let tokens =
                            crate::text_view::highlight::tokens_later(language, code.clone()).await;
                        if pending.borrow().as_deref() == Some(code.as_str()) {
                            *pending.borrow_mut() = None;
                        }
                        if let Some(tokens) = tokens {
                            highlighted.set(Some((code, tokens)));
                        }
                    });
                }
                // Until the new ones come, the last tokens of this block
                // before what changed (typing does not flash it plain).
                let stale = highlighted.with_untracked(|h| {
                    let Some((old, tokens)) = h else {
                        return Tokens::new();
                    };
                    let same = old
                        .bytes()
                        .zip(code.bytes())
                        .take_while(|(a, b)| a == b)
                        .count();
                    tokens
                        .iter()
                        .take_while(|(range, _)| range.end <= same)
                        .cloned()
                        .collect()
                });
                if partial.is_empty() { stale } else { partial }
            }
        }
    };
    utf16_tokens(&code, &tokens)
}

/// `tokens` (byte ranges of `code`) as UTF-16 offsets in its text.
fn utf16_tokens(code: &str, tokens: &Tokens) -> Vec<(usize, usize, Token)> {
    let mut out = Vec::with_capacity(tokens.len());
    if code.is_ascii() {
        let len = code.len();
        for (range, token) in tokens {
            if range.start >= len {
                break;
            }
            let end = range.end.min(len);
            if range.start < end {
                out.push((range.start, end, *token));
            }
        }
        return out;
    }
    let (mut byte, mut unit) = (0usize, 0usize);
    let mut chars = code.char_indices();
    let mut at = |target: usize| -> Option<usize> {
        while byte < target {
            let (i, c) = chars.next()?;
            byte = i + c.len_utf8();
            unit += c.len_utf16();
        }
        (byte == target).then_some(unit)
    };
    for (range, token) in tokens {
        if range.start >= code.len() {
            break;
        }
        let end = range.end.min(code.len());
        let (Some(a), Some(b)) = (at(range.start), at(end)) else {
            continue;
        };
        if a < b {
            out.push((a, b, *token));
        }
    }
    out
}

/// The placeholder of an empty textblock that shows one (Tiptap's
/// placeholder extension: `placeholders` by type, else `placeholder`;
/// while editable, in the anchor's block, at the top level, unless the
/// flags say otherwise). The block an input method composes in shows
/// none: the composition, drawn at the caret before the document holds
/// it, would sit over it (a native input hides its placeholder once it
/// has marked text).
fn placeholder_text(rv: &Rv, it: &BlockItem) -> Option<String> {
    let props = rv.props;
    if !it.node.is_textblock() || it.node.content().size() != 0 {
        return None;
    }
    if props.show_only_when_editable.get() && !props.editable.get() {
        return None;
    }
    let by_type = props
        .placeholders
        .with(|m| m.as_ref().and_then(|m| m.get(it.node.ty().name()).cloned()));
    let general = by_type.is_none();
    let label = by_type.or_else(|| props.placeholder.get().map(|s| s.to_string()))?;
    let include_children = props.include_children.get();
    let only_current = props.show_only_current.get();
    let composing = rv.composition.with(Option::is_some);
    if only_current || composing || !include_children {
        rv.doc_rev.get();
    }
    if only_current || composing {
        rv.sel_rev.get();
    }
    if general {
        rv.doc_rev.get();
    }
    let state = rv.st.borrow();
    // `placeholder` is the empty document's: an empty line in a document
    // with content (text or an inline node) stays blank.
    if general {
        let mut content = false;
        state.doc().descendants(&mut |n, _, _, _| {
            content |= n.is_inline();
            !content
        });
        if content {
            return None;
        }
    }
    let pos = rv.block_pos(it.id)?;
    if !include_children && state.doc().resolve(pos).ok()?.depth != 0 {
        return None;
    }
    let inside = |at: usize| at >= pos && at <= pos + it.node.node_size();
    if only_current && !inside(state.selection().anchor()) {
        return None;
    }
    if composing && inside(state.selection().head()) {
        return None;
    }
    Some(label)
}

/// What a span of a textblock's text is keyed by in its list
/// ([`SpanKeys::sync`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SpanKey {
    /// An inline leaf: its order among the block's leaves and its node.
    Leaf(usize, usize),
    /// Any other piece: a stable id kept while the piece stays unchanged.
    Piece(u64),
}

/// What a span draws: a piece of the text, or the empty block's
/// placeholder.
#[derive(Clone, Debug, PartialEq)]
enum SpanPiece {
    Piece(Piece),
    Placeholder(String),
}

/// A span of a textblock's text and its key.
#[derive(Clone, Debug, PartialEq)]
struct SpanRow {
    key: SpanKey,
    piece: SpanPiece,
}

/// Assigns stable keys to a textblock's spans across edits by keeping keys
/// on the unchanged prefix and suffix and allocating fresh keys only for the
/// changed middle, where a view decoration keeps the key of the one with its
/// `spec.key`. Inline leaves always key by their ordinal and node pointer
/// so their node views survive edits before them.
#[derive(Default)]
struct SpanKeys {
    prev: Vec<SpanRow>,
    next_id: u64,
}

impl SpanKeys {
    fn sync(&mut self, pieces: Vec<SpanPiece>) -> Vec<SpanRow> {
        let mut leaves = 0usize;
        let leaf_keys: Vec<Option<SpanKey>> = pieces
            .iter()
            .map(|p| match p {
                SpanPiece::Piece(Piece::Leaf { node, .. }) => {
                    leaves += 1;
                    Some(SpanKey::Leaf(leaves, node.as_ptr()))
                }
                _ => None,
            })
            .collect();

        let old = &self.prev;
        let (old_len, new_len) = (old.len(), pieces.len());
        let same_item = |old_row: &SpanRow, new_piece: &SpanPiece, new_leaf: Option<SpanKey>| match (
            old_row.key,
            new_leaf,
        ) {
            (SpanKey::Leaf(a, b), Some(SpanKey::Leaf(c, d))) => a == c && b == d,
            (SpanKey::Piece(_), None) => match (&old_row.piece, new_piece) {
                (SpanPiece::Piece(old), SpanPiece::Piece(new)) => old.draws_as(new),
                (old, new) => old == new,
            },
            _ => false,
        };

        let mut prefix = 0usize;
        while prefix < old_len.min(new_len)
            && same_item(&old[prefix], &pieces[prefix], leaf_keys[prefix])
        {
            prefix += 1;
        }

        let mut suffix = 0usize;
        let max_suffix = (old_len - prefix).min(new_len - prefix);
        while suffix < max_suffix
            && same_item(
                &old[old_len - 1 - suffix],
                &pieces[new_len - 1 - suffix],
                leaf_keys[new_len - 1 - suffix],
            )
        {
            suffix += 1;
        }

        let suffix_new_start = new_len - suffix;
        let suffix_old_start = old_len - suffix;
        // The old middle's rows not taken yet, by where the last one was
        // found: views mostly keep their order.
        let mut middle: Vec<Option<&SpanRow>> =
            old[prefix..suffix_old_start].iter().map(Some).collect();
        let mut from = 0usize;
        let mut keyed = |piece: &SpanPiece| {
            let SpanPiece::Piece(piece @ Piece::View { key: Some(_), .. }) = piece else {
                return None;
            };
            let n = middle.len();
            let at = (0..n).map(|i| (from + i) % n).find(|&i| {
                middle[i].is_some_and(
                    |row| matches!(&row.piece, SpanPiece::Piece(old) if old.draws_as(piece)),
                )
            })?;
            from = at + 1;
            middle[at].take().map(|row| row.key)
        };
        let mut rows = Vec::with_capacity(new_len);
        for (i, piece) in pieces.into_iter().enumerate() {
            let key = if let Some(leaf) = leaf_keys[i] {
                leaf
            } else if i < prefix {
                old[i].key
            } else if i >= suffix_new_start {
                old[suffix_old_start + (i - suffix_new_start)].key
            } else if let Some(key) = keyed(&piece) {
                key
            } else {
                self.next_id += 1;
                SpanKey::Piece(self.next_id)
            };
            rows.push(SpanRow { key, piece });
        }
        self.prev = rows.clone();
        rows
    }
}

/// Span `row` of textblock `id`.
fn span(rv: &Rv, row: ReadSignal<SpanRow>, id: u64) -> AnyElement {
    let props = rv.props;
    let first = row.get_untracked();
    let piece = match first.piece {
        SpanPiece::Piece(piece) => piece,
        SpanPiece::Placeholder(label) => {
            return part(
                text(label).text_color(move || theme().muted_foreground),
                rv,
                Part::Placeholder,
            )
            .into_element();
        }
    };
    match piece {
        Piece::Text {
            text: t,
            source_bytes,
            marks,
            classes,
            styles,
            token,
        } => {
            if let Some((mark, view)) = marks
                .iter()
                .find_map(|m| rv.mark_view(m.ty().name()).map(|v| (m, v)))
            {
                return view.create_piece(mark, &t, source_bytes, &classes);
            }
            let mut span = text(t);
            if let Some(token) = token {
                *span.style() = token.style();
            }
            if marks.is_empty() {
                if let Some(class) = parts::join(classes) {
                    span = span.app_class(class);
                }
                if !styles.is_empty() {
                    let list: Vec<Style> = styles.iter().map(|css| parts::css_style(css)).collect();
                    span = span.inline_style(merge_styles(&list));
                }
                span.into_element()
            } else {
                // The built-in link mark's destination, shown while the
                // pointer rests on it, as `TextView`'s links show theirs (a
                // terminal links the text itself). Hover only: the span
                // takes no presses, so the editor's touches still place the
                // caret, select and open the link (`handleClickLink`). An
                // app's `MarkView` of a mark here renders the piece itself,
                // above, and owns its hint.
                // `link({ hint: false })` leaves the hint to the app.
                let hinted = crate::rich_editor::extensions::link::link_options(&rv.st.borrow())
                    .is_none_or(|o| o.hint);
                let hint = (hinted && !crate::terminal::is_terminal())
                    .then(|| link_destination(&marks))
                    .flatten()
                    .map(|(href, title)| {
                        link_hint(
                            move || Some(href.clone()),
                            move || title.clone(),
                            HintAt::Pointer,
                        )
                    });
                let style_marks = marks.clone();
                span.app_class(move || {
                    props.classes.with(|c| {
                        let mut list: Vec<String> = marks
                            .iter()
                            .flat_map(|m| parts::mark_classes(c, m))
                            .collect();
                        list.extend(classes.iter().cloned());
                        parts::join(list)
                    })
                })
                .inline_style(move || {
                    props.styles.with(|s| {
                        let list: Vec<Style> = style_marks
                            .iter()
                            .flat_map(|m| parts::mark_styles(s, m))
                            .chain(styles.iter().map(|css| parts::css_style(css)))
                            .collect();
                        merge_styles(&list)
                    })
                })
                .when_some(hint, |t, hint| t.child(hint))
                .into_element()
            }
        }
        Piece::Leaf { node, text, .. } => {
            let SpanKey::Leaf(ordinal, _) = first.key else {
                unreachable!("a leaf is keyed as one")
            };
            let key = SharedString::from(format!("i{id}.{ordinal}"));
            // Its offset in the block, which an edit before it changes.
            let offset = computed(move || match row.get().piece {
                SpanPiece::Piece(Piece::Leaf { offset, .. }) => offset,
                _ => 0,
            });
            leaf(rv, node, (id, offset), text, key)
        }
        Piece::View { view, class, .. } => {
            let SpanKey::Piece(piece) = first.key else {
                unreachable!("a view decoration is keyed as a piece")
            };
            let key = SharedString::from(format!("d{id}.{piece}"));
            // Read when asked: a line may hold hundreds, and an edit before
            // them moves them all.
            let live = Rc::new(Cell::new(true));
            let get_pos: Rc<dyn Fn() -> Option<usize>> = {
                let (live, rv) = (live.clone(), rv.clone());
                Rc::new(move || {
                    let offset = live.get().then(|| {
                        row.with_untracked(|row| match row.piece {
                            SpanPiece::Piece(Piece::View { offset, .. }) => Some(offset),
                            _ => None,
                        })
                    })??;
                    Some(rv.block_pos(id)? + 1 + offset)
                })
            };
            cleanup(move || live.set(false));
            // The document (its block moving) and its offset in the block,
            // which settles after the document's revision.
            let follow = {
                let doc_rev = rv.doc_rev;
                Rc::new(move || {
                    doc_rev.get();
                    row.with(|_| ());
                })
            };
            let at = (rv.cx.__host(), key);
            let cx = DecorationViewCx::new(rv.session.clone(), get_pos, at, follow);
            // A box of its own, one unit of the text whatever it renders.
            view_box()
                .app_class(class.map(SharedString::from))
                .child(view.render(&cx))
                .into_element()
        }
        Piece::Composition { text: t } => {
            part(text(t).underline(), rv, Part::Composition).into_element()
        }
        Piece::Filler => text("\u{200B}").into_element(),
    }
}

/// The destination and title of the built-in link mark (`link`, Tiptap's
/// `Link`) among `marks`, when it has a destination.
fn link_destination(marks: &[Mark]) -> Option<(SharedString, Option<SharedString>)> {
    let link = marks.iter().find(|m| m.ty().name() == "link")?;
    let attr = |name: &str| {
        link.attrs()
            .get(name)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|s| SharedString::from(s.to_owned()))
    };
    Some((attr("href")?, attr("title")))
}

/// An inline leaf: its one-character text (a line break), its node view,
/// the text it is drawn as (`drawn`, [`Rv::leaf_text`]), else a box of its
/// part. Its position is its textblock's current one plus its offset: an
/// edit in a block before it moves it without drawing it again.
fn leaf(
    rv: &Rv,
    node: Node,
    at: (u64, Memo<usize>),
    drawn: Option<String>,
    key: SharedString,
) -> AnyElement {
    let props = rv.props;
    let classes_node = node.clone();
    let styled = move |el: View| {
        let style_node = classes_node.clone();
        let class_node = classes_node.clone();
        el.app_class(move || {
            props
                .classes
                .with(|c| parts::join(parts::node_classes(c, &class_node)))
        })
        .inline_style(move || {
            props
                .styles
                .with(|s| merge_styles(&parts::node_styles(s, &style_node)))
        })
    };
    if let Some(view) = rv.node_view(node.ty().name()) {
        let (block_id, offset) = at;
        let live = Rc::new(Cell::new(true));
        let get_pos: Rc<dyn Fn() -> Option<usize>> = {
            let live = live.clone();
            let pos_rv = rv.clone();
            Rc::new(move || {
                live.get()
                    .then(|| Some(pos_rv.block_pos(block_id)? + 1 + offset.get_untracked()))?
            })
        };
        let selected = signal(false);
        {
            let rv = rv.clone();
            effect(move || {
                let is_sel = match rv.node_sel_pos.get() {
                    Some(sel_pos) => {
                        rv.doc_rev.get();
                        rv.block_pos(block_id)
                            .is_some_and(|p| p + 1 + offset.get() == sel_pos)
                    }
                    None => false,
                };
                untracked(|| selected.set(is_sel));
            });
        }
        // What its position follows: the document (its block moving) and
        // its offset in the block, which settles after the document's
        // revision when an edit before it in the same block moves it.
        let moved = signal(0u64);
        {
            let rv = rv.clone();
            effect(move || {
                rv.doc_rev.get();
                offset.get();
                untracked(|| moved.update(|m| *m += 1));
            });
        }
        cleanup(move || live.set(false));
        let cx = NodeViewCx::new(
            rv.session.clone(),
            get_pos,
            signal(node.clone()).read_only(),
            selected.read_only(),
            signal(Vec::new()).read_only(),
            None,
        )
        .rendered_at(rv.cx.__host(), key, moved.read_only());
        let el = view.create(&cx, &node);
        cleanup(move || view.destroy());
        return styled(view_box()).child(el).into_element();
    }
    if render_kind(&node) == Some("image") {
        // In a line the node's box is as wide as the image, not as the text:
        // both boxes keep the image's aspect ratio, so capped on one side
        // they narrow on the other. A box the app gives a width keeps that,
        // is as high as the image and places the image in it.
        let class_node = node.clone();
        let sized = computed(move || {
            props.classes.with(|c| {
                parts::node_classes(c, &class_node)
                    .iter()
                    .flat_map(|classes| classes.split_whitespace())
                    .any(is_width_class)
            }) || props.styles.with(|s| {
                parts::node_styles(s, &class_node)
                    .iter()
                    .flat_map(|style| style.decls())
                    .any(|decl| matches!(decl, StyleDecl::Set(StyleKey::Width, _)))
            })
        });
        return dynamic(move || {
            let (image, aspect) = image_of(&node);
            if sized.get() {
                return styled(view_box()).child(image);
            }
            // The node's box has no ratio before the image's size is known:
            // one made up would make it wide under a height of the app's.
            let class_node = node.clone();
            styled(view_box())
                .app_class(move || {
                    let ratio = aspect().map(|ratio| format!("aspect-[{ratio}]"));
                    let classes = props
                        .classes
                        .with(|c| parts::join(parts::node_classes(c, &class_node)));
                    match (ratio, classes) {
                        (Some(ratio), Some(classes)) => Some(format!("{ratio} {classes}").into()),
                        (Some(ratio), None) => Some(ratio.into()),
                        (None, classes) => classes,
                    }
                })
                .child(
                    image
                        .aspect_ratio(move || aspect().unwrap_or(1e6))
                        .self_start(),
                )
        })
        .into_element();
    }
    if let Some(drawn) = drawn {
        let (class_node, style_node) = (node.clone(), node);
        return text(drawn)
            .app_class(move || {
                props
                    .classes
                    .with(|c| parts::join(parts::node_classes(c, &class_node)))
            })
            .inline_style(move || {
                props
                    .styles
                    .with(|s| merge_styles(&parts::node_styles(s, &style_node)))
            })
            .into_element();
    }
    match node.ty().spec().leaf_text.as_deref() {
        Some(t) if utf16_len(t) == 1 => {
            let class_node = node.clone();
            text(t.to_owned())
                .app_class(move || {
                    props
                        .classes
                        .with(|c| parts::join(parts::node_classes(c, &class_node)))
                })
                .into_element()
        }
        _ => styled(view_box()).into_element(),
    }
}

fn view_box() -> View {
    view()
}

/// A node view's element for a block, made again when the view's
/// `update` refuses a new node. `slot_in`: the block's ref and size, for
/// a view with an editable content slot (`slot`). `active`: the block's
/// own [`Rv::watch_block`], which keeps one signal per block, so the view
/// shares it rather than taking the block's place.
fn node_view_block(
    rv: Rv,
    item: ReadSignal<BlockItem>,
    view: Arc<dyn NodeView>,
    slot_in: Option<(ElementRef, ReadSignal<Size<Points>>)>,
    active: ReadSignal<(bool, bool)>,
) -> AnyElement {
    let first = item.get_untracked();
    let id = first.id;
    let node = signal(first.node.clone());
    let selected = signal(active.get_untracked().0);
    let decorations = signal(Vec::<Decoration>::new());
    let generation = signal(0u64);
    let live = Rc::new(Cell::new(true));
    {
        let (rv, view) = (rv.clone(), view.clone());
        effect(move || {
            let it = item.get();
            rv.deco_rev.get();
            let list = if rv.decorations.borrow().is_empty() {
                Vec::new()
            } else {
                rv.doc_rev.get();
                let pos = rv.block_pos(id).unwrap_or(0);
                rv.decorations_in(pos, pos + it.node.node_size())
            };
            let current = node.get_untracked();
            if !it.node.ptr_eq(&current) {
                if !untracked(|| view.update(&it.node, &list)) {
                    generation.update(|g| *g += 1);
                }
                untracked(|| node.set(it.node.clone()));
            }
            untracked(|| decorations.set(list));
        });
    }
    {
        effect(move || {
            let on = active.get().0;
            untracked(|| selected.set(on));
        });
    }
    {
        let live = live.clone();
        cleanup(move || live.set(false));
    }
    dynamic(move || {
        generation.get();
        let rv = rv.clone();
        let view = view.clone();
        let live = live.clone();
        untracked(move || {
            let current = node.get_untracked();
            let content = slot_in
                .map(|(block, resized)| slot(rv.clone(), item, id, &current, block, resized));
            let pos_rv = rv.clone();
            let get_pos: Rc<dyn Fn() -> Option<usize>> =
                Rc::new(move || live.get().then(|| pos_rv.block_pos(id))?);
            let cx = NodeViewCx::new(
                rv.session.clone(),
                get_pos,
                node.read_only(),
                selected.read_only(),
                decorations.read_only(),
                content,
            )
            .rendered_at(
                rv.cx.__host(),
                SharedString::from(format!("b{id}")),
                rv.doc_rev.read_only(),
            );
            let el = view.create(&cx, &current);
            let destroyed = view.clone();
            cleanup(move || destroyed.destroy());
            el
        })
    })
}

/// The editable content of a node view's node, framed in its block (the
/// view's element is the app's, so the slot is measured there, `block`):
/// a block moved by an edit before it carries its slot along, though the
/// slot's frame in its own parent is unchanged and reports nothing. The
/// slot is measured again when its frame in its parent changes and when
/// the block's size does (`resized`); a move inside the block that changes
/// neither is not seen (`NodeView::editable_content_slot`).
fn slot(
    rv: Rv,
    item: ReadSignal<BlockItem>,
    id: u64,
    node: &Node,
    block: ElementRef,
    resized: ReadSignal<Size<Points>>,
) -> AnyElement {
    let sid = slot_id(id);
    let r = element_ref();
    // Once a tick, however many layouts ask (the slot's and the block's
    // report in the same one), under the slot's owner: the effect's would
    // end the task when it runs again and leave `pending` set.
    let measure = {
        let (rv, owner, pending) = (rv.clone(), Owner::current(), Rc::new(Cell::new(false)));
        move || {
            if pending.replace(true) {
                return;
            }
            let guard = rv.begin_slot_measure();
            let (rv, pending) = (rv.clone(), pending.clone());
            owner.run(|| {
                spawn(async move {
                    let _guard = guard;
                    pending.set(false);
                    // Both asked before either is awaited: one commit's layout.
                    let (slot, block) = (r.measure(), block.measure());
                    let (Some(slot), Some(block)) = (slot.await, block.await) else {
                        return;
                    };
                    let origin = Point::new(slot.page.x - block.page.x, slot.page.y - block.page.y);
                    rv.set_frame(sid, Some(id), Bounds::new(origin, slot.frame.size));
                })
            });
        }
    };
    {
        // The slot's own first layout measures it; the block's size counts
        // from its next change.
        let (measure, seen) = (measure.clone(), Cell::new(false));
        effect(move || {
            resized.get();
            if seen.replace(true) {
                measure();
            }
        });
    }
    let inner = if node.is_textblock() {
        text_block(rv, item, sid).into_element()
    } else {
        blocks(rv, id)
    };
    view()
        .element_ref(&r)
        .on_layout(move |_: &Bounds<Points>| measure())
        .child(inner)
        .into_element()
}

/// The selection's boxes in textblock `id`, in its text's box. Drawn in
/// the block, under its text and over its background: a block with a
/// background of its own (a code block) would hide boxes drawn under all
/// the blocks.
fn selection_rects(rv: Rv, id: u64) -> impl IntoElement {
    let rects = rv.watch_selection_rects(id);
    dynamic(move || {
        rects
            .get()
            .into_iter()
            .map(|b| {
                part(
                    rect(b).bg(move || theme().selection()),
                    &rv,
                    Part::Selection,
                )
            })
            .collect::<Vec<_>>()
    })
}

/// The gap cursor: a horizontal caret at the gap, blinking as the caret.
fn gap_cursor(rv: Rv) -> impl IntoElement {
    let (blink, focused) = (rv.blink, rv.focused);
    dynamic(move || {
        rv.sel_rev.get();
        rv.layout_rev.get();
        rv.doc_rev.get();
        let pos = {
            let state = rv.st.borrow();
            let sel = state.selection();
            sel.is_gap_cursor().then(|| sel.head())?
        };
        let line = rv.block_edge_rect(pos)?;
        Some(part(
            rect(Bounds::new(
                Point::new(line.origin.x, line.origin.y - px(CARET_WIDTH / 2.0)),
                Size::new(px(GAP_WIDTH), px(CARET_WIDTH)),
            ))
            .bg(move || theme().foreground)
            .opacity(move || {
                if focused.get() && blink.get() {
                    1.0_f32
                } else {
                    0.0
                }
            }),
            &rv,
            Part::GapCursor,
        ))
    })
}

/// The drop cursor, while a drag moves the selection: a caret where the
/// drop lands in text, else a line between the blocks there.
fn drop_cursor(rv: Rv) -> impl IntoElement {
    dynamic(move || {
        let pos = rv.drop_at.get()?;
        rv.layout_rev.get();
        let in_text = {
            let state = rv.st.borrow();
            state
                .doc()
                .resolve(pos)
                .is_ok_and(|r| r.parent().inline_content())
        };
        let b = if in_text {
            let c = rv.geo.borrow().caret_rect(pos, Default::default())?;
            Bounds::new(
                Point::new(c.origin.x - px(CARET_WIDTH / 2.0), c.origin.y),
                Size::new(px(CARET_WIDTH), c.size.height),
            )
        } else {
            let line = rv.block_edge_rect(pos)?;
            Bounds::new(
                Point::new(line.origin.x, line.origin.y - px(CARET_WIDTH / 2.0)),
                Size::new(line.size.width, px(CARET_WIDTH)),
            )
        };
        // Tests find the line mid-drag by its id (`nsh/test`'s `dragAndHold`).
        Some(part(
            rect(b)
                .test_id("rich-editor-drop-cursor")
                .bg(move || theme().foreground),
            &rv,
            Part::DropCursor,
        ))
    })
}

/// The selection reveal's box in the content, invisible: the core reveals it
/// in the editor's scroll view and the scroll views around the editor, so
/// the caret stays in view inside a scroll view around an auto-height editor
/// (`Rv::scroll_into_view`, which places it).
fn reveal_target(rv: Rv) -> impl IntoElement {
    let (anchor, rect) = (rv.reveal_target, rv.reveal_rect);
    view()
        .element_ref(&anchor)
        .absolute()
        .pointer_events(PointerEvents::None)
        .inline_style(move || bounds_style(rect.get()))
}

/// The caret, blinking while the editor has the focus.
fn caret(rv: Rv) -> impl IntoElement {
    let (blink, focused) = (rv.blink, rv.focused);
    dynamic(move || {
        rv.sel_rev.get();
        rv.layout_rev.get();
        rv.doc_rev.get();
        if !rv.props.editable.get() {
            return None;
        }
        let empty_text = {
            let state = rv.st.borrow();
            state.selection().empty() && state.selection().as_text().is_some()
        };
        if !empty_text {
            return None;
        }
        let visible = move || {
            if focused.get() && blink.get() {
                1.0_f32
            } else {
                0.0
            }
        };
        // A terminal shows its own cursor at the sink, which sits on the
        // caret's Cell (`sink`): nothing of the editor's is drawn there.
        if crate::terminal::is_terminal() {
            return None;
        }
        let b = rv.caret_glyph_rect()?;
        if let Some(table) =
            crate::rich_editor::tables::find_table(rv.st.borrow().selection().resolved_head())
            && let Some(visible) = rv.session.table_viewport(table.pos)
            && (b.origin.x < visible.origin.x || b.origin.x > visible.origin.x + visible.size.width)
        {
            return None;
        }
        // On whole device pixels: a caret between pixels is drawn smeared
        // over two, wider or narrower as it moves (gpui-kit's fix).
        let snap = nsh_core::element::round_to_nearest_pixel;
        let width = snap(px(CARET_WIDTH)).max(px(1.0 / nsh_core::element::pixel_ratio().max(1.0)));
        Some(part(
            rect(Bounds::new(
                Point::new(snap(b.origin.x - width * 0.5), snap(b.origin.y)),
                Size::new(width, snap(b.size.height)),
            ))
            .test_id("rich-editor-caret")
            .bg(move || theme().foreground)
            .opacity(visible),
            &rv,
            Part::Caret,
        ))
    })
}

/// Where the sink is in the content box, before the scroll and the
/// viewport's bounds place it.
fn sink_anchor(rv: &Rv) -> Point<Points> {
    // A selected block atom has no caret: the sink is at its box, or the
    // platform would scroll the page to the editor's top as it focuses the
    // sink.
    let caret = rv
        .caret_rect()
        .or_else(|| rv.node_selection_box())
        .unwrap_or_default();
    // At the bottom of the caret's line: input methods open their
    // candidates under the field's line, which would cover the lower part
    // of a taller line (a heading's). A terminal's line is one row: the
    // sink on the caret's own cell, where the terminal draws its cursor.
    let bottom = match crate::terminal::is_terminal() {
        true => px(0.0),
        false => (caret.size.height - px(SINK_HEIGHT)).max(px(0.0)),
    };
    Point::new(caret.origin.x, caret.origin.y + bottom)
}

/// The native input that takes typed text and input methods, kept at the
/// caret (where the input method's candidates open), invisible. It lies
/// over the scroll view, not in it: the platforms scroll a focused field
/// into view, which the editor does itself for its caret.
fn sink(rv: Rv) -> impl IntoElement {
    let at = {
        let rv = rv.clone();
        computed(move || {
            rv.sel_rev.get();
            rv.layout_rev.get();
            let anchor = sink_anchor(&rv);
            let size = rv.viewport.get();
            let position = Point::new(anchor.x, anchor.y - rv.scroll_y.get());
            let at = Point::new(
                position.x.min(size.width - px(1.0)).max(px(0.0)),
                position.y.min(size.height - px(1.0)).max(px(0.0)),
            );
            (at, anchor + (at - position))
        })
    };
    // The sink's origin in the content box changes on scroll only when
    // clamped. While it follows the caret, reuse the selection rects.
    let sink_origin = computed(move || at.get().1);
    let text_selection_rects = {
        let rv = rv.clone();
        computed(move || {
            rv.sel_rev.get();
            rv.layout_rev.get();
            let origin = sink_origin.get();
            let rects: Vec<Bounds<Points>> = rv
                .accessible_selection_rects()
                .into_iter()
                .map(|mut b| {
                    b.origin -= origin;
                    b
                })
                .collect();
            Arc::<[Bounds<Points>]>::from(rects)
        })
    };
    let props = rv.props;
    // The app's corrections and capitals, but not in a code block, whose
    // text they would rewrite. A memo, so the input's other props are not
    // computed again at every selection; the selection is watched only for
    // an app that asks for either.
    let in_code = {
        let rv = rv.clone();
        computed(move || {
            let asked =
                props.auto_correct.get() || props.auto_capitalize.get() != AutoCapitalize::None;
            if !asked {
                return false;
            }
            rv.sel_rev.get();
            let state = rv.st.borrow();
            state.selection().resolved_from().parent().ty().is_code()
        })
    };
    let input_read_only = {
        let rv = rv.clone();
        computed(move || {
            rv.track_notified();
            rv.props.editable.get();
            !rv.editable()
        })
    };
    let (change, composition, key, paste, focus, blur) = (
        rv.clone(),
        rv.clone(),
        rv.clone(),
        rv.clone(),
        rv.clone(),
        rv.clone(),
    );
    let menu = rv.clone();
    let moved = rv.clone();
    let trackpad = rv.clone();
    let text = rv.clone();
    let value = rv.sink_value;
    let doc_text = Rc::new(RefCell::new(DocText::default()));
    // What screen readers and other accessibility clients read of the
    // text: the sink's own text and selection are the keyboard's context,
    // so the editor gives the platform the selection in the document's
    // text and where it is drawn, in the viewport (the sink's parent),
    // scroll applied (nsh#5292).
    let text_selection = {
        let (rv, doc_text) = (rv.clone(), doc_text.clone());
        computed(move || {
            rv.doc_rev.get();
            rv.sel_rev.get();
            let state = rv.session.state();
            let sel = state.selection();
            let mut text = doc_text.borrow_mut();
            text.of(state.doc());
            Some((text.offset(sel.from()), text.offset(sel.to())))
        })
    };
    input()
        .element_ref(&rv.input)
        .focusable(true)
        .absolute()
        .left(move || Length::from(at.get().0.x))
        .top(move || Length::from(at.get().0.y))
        .w(px(1.0))
        .h(px(SINK_HEIGHT))
        .pointer_events(PointerEvents::None)
        .p_0()
        .border(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .text_color(AdaptiveColor::TRANSPARENT)
        .caret(false)
        .multiline(true)
        .readonly(move || input_read_only.get())
        // The app's scroll bars (`Scrollbar.setTheme`) are for what people
        // see: a thumb here would show at the caret once the text it
        // holds overflows.
        .scrollbar(false)
        .auto_focus(props.auto_focus)
        // The keyboard is the sink's, so what it corrects and capitalizes
        // is the sink's to say: off unless the app turns it on, as before
        // the props, and off in a code block.
        .auto_correct(move || props.auto_correct.get() && !in_code.get())
        .auto_capitalize(move || match props.auto_capitalize.get() {
            mode if !in_code.get() => mode,
            _ => AutoCapitalize::None,
        })
        .paste_behavior(PasteBehavior::Report)
        .paste_max_size(props.paste_max_size)
        .value(move || value.get())
        // The native field is only a keyboard sink; screen readers land on it
        // as the editor's text box, with the document as its value. The
        // visible blocks are the editor's drawing, not a second element.
        .role(AccessibilityRole::Textbox)
        .accessibility_value(move || {
            text.doc_rev.get();
            let doc = text.session.state().doc().clone();
            Some(AccessibilityValue {
                text: Some(doc_text.borrow_mut().of(&doc)),
                text_selection: text_selection.get(),
                text_selection_rects: text_selection_rects.get(),
                ..Default::default()
            })
        })
        // Without a label of the app's, the placeholder names the editor, as
        // a text box's names it on the web: it is drawn in a textblock, and
        // the blocks are hidden from screen readers (`text_block`).
        .label(move || {
            props
                .accessibility_label
                .get()
                .filter(|label| !label.is_empty())
                .or_else(|| props.placeholder.get())
                .unwrap_or_default()
        })
        // The keyboard is the sink's, so the editor's accessory is too;
        // unset, the empty id (as the label's).
        .input_accessory(move || {
            props
                .input_accessory
                .with(|id| id.as_deref().unwrap_or_default().to_owned())
        })
        .on_change(move |text: &str| change.sink_changed(text))
        .on_selection_change(move |selection: &nsh_core::element::Selection| {
            moved.sink_selection(selection)
        })
        .on(EventKind::CompositionChange, move |p: &EventPayload| {
            if let Some((composing, text, start)) = crate::sink_text::sink_composition(p) {
                composition.composition_changed(composing, text, start);
            }
        })
        // With where the edit goes, when the platform says (iOS).
        .on(EventKind::KeyPress, move |p: &EventPayload| {
            key.sink_key_event(p)
        })
        .__forward_paste(rv.cx, move |p| paste.paste_event(p))
        // The touch selection's edit menu, which the sink opens.
        .on(EventKind::EditAction, move |p: &EventPayload| {
            menu.edit_action(p)
        })
        // The keyboard's trackpad moves the editor's caret, not the sink's
        // (iOS).
        .on(EventKind::FloatingCursor, move |p: &EventPayload| {
            trackpad.floating_cursor(p)
        })
        .on_focus(move || focus.focus_changed(true))
        .on_blur(move || blur.focus_changed(false))
}

impl Rv {
    /// The text inline leaf `node` is drawn as: its type's `render_text` (a
    /// mention's `@name`), unless its node view, an image or a
    /// one-character `leaf_text` draws it. It stays one position, however
    /// many characters it shows.
    fn leaf_text(&self, node: &Node) -> Option<String> {
        let spec = node.ty().spec();
        if self.node_view(node.ty().name()).is_some()
            || render_kind(node) == Some("image")
            || spec.leaf_text.as_deref().is_some_and(|t| utf16_len(t) == 1)
        {
            return None;
        }
        spec.render_text
            .as_ref()
            .map(|render| render.text(node))
            .filter(|t| !t.is_empty())
    }

    /// Block (or slot) `id`'s frame in box `parent` (`None`: the content
    /// box).
    pub(crate) fn set_frame(&self, id: u64, parent: Option<u64>, frame: Bounds<Points>) {
        let mut geo = self.geo.borrow_mut();
        if geo.frames.get(&id) == Some(&(parent, frame)) {
            return;
        }
        let was = geo.frames.insert(id, (parent, frame));
        if parent != Some(DOC) {
            geo.block_rooms.get_mut().remove(&id);
        }
        drop(geo);
        if parent == Some(DOC) || was.is_some_and(|(p, _)| p == Some(DOC)) {
            self.document_frames_changed();
        }
        self.table_moved(id, parent);
        self.layout_rev.update(|r| *r += 1);
    }

    /// Where block `id`'s children start in its box (see
    /// `Geometry::insets`).
    fn set_inset(&self, id: u64, origin: Point<Points>) {
        let mut geo = self.geo.borrow_mut();
        if geo.insets.get(&id) == Some(&origin) {
            return;
        }
        geo.insets.insert(id, origin);
        drop(geo);
        if id == DOC {
            self.document_frames_changed();
        }
        self.table_moved(id, None);
        self.layout_rev.update(|r| *r += 1);
    }

    /// Where block `id`'s own holder sits among its parent's children (see
    /// `Geometry::holders`).
    fn set_holder(&self, id: u64, origin: Point<Points>) {
        let mut geo = self.geo.borrow_mut();
        if geo.holders.get(&id) == Some(&origin) {
            return;
        }
        geo.holders.insert(id, origin);
        drop(geo);
        self.table_moved(id, None);
        self.layout_rev.update(|r| *r += 1);
    }

    /// Textblock `id`'s text frame, in box `owner`.
    fn set_text_frame(&self, id: u64, owner: u64, frame: Bounds<Points>) {
        let mut geo = self.geo.borrow_mut();
        let Some(text) = geo.texts.get_mut(&id) else {
            return;
        };
        if text.frame == frame && text.owner == Some(owner) {
            return;
        }
        text.frame = frame;
        text.owner = Some(owner);
        drop(geo);
        self.refresh_block_selection_rects(id);
        self.layout_rev.update(|r| *r += 1);
    }

    /// Moves the caret out of content that is not drawn, when it is in a
    /// `details` block that just closed: it goes to the end of the block's
    /// summary line, which is always drawn.
    pub(crate) fn caret_out_of_hidden(&self) {
        let mut tr = {
            // The session's state, not the one drawn last: a press may have
            // moved the caret already, and the view has not taken it yet.
            let state = self.session.state();
            let selection = state.selection();
            let Some(fixed) =
                self.visible_selection(state.doc(), selection.from(), selection.to(), None)
            else {
                return;
            };
            let mut tr = state.tr();
            tr.set_selection(fixed);
            tr
        };
        tr.set_origin(crate::rich_editor::state::TransactionOrigin::User);
        if !self.dispatch_own(tr) {
            return;
        }
        // The caret moved with no edit: the sink holds the text before it in
        // its new textblock, not the hidden one's (a phone's input methods
        // read it, and it is in the accessibility tree).
        self.empty_sink();
    }

    /// Sets the `checked` attribute of the task item at `pos`.
    fn set_checked(&self, pos: usize, checked: bool) {
        if !self.editable() {
            return;
        }
        let state = self.session.state();
        if state.doc().node_at(pos).is_none() {
            return;
        }
        let mut tr = state.tr();
        if tr
            .set_node_attribute(pos, "checked", Value::Bool(checked))
            .is_ok()
        {
            tr.set_origin(crate::rich_editor::state::TransactionOrigin::User);
            self.dispatch_own(tr);
        }
    }

    /// The mark view of type `name`: a plugin's.
    fn mark_view(&self, name: &str) -> Option<Arc<dyn MarkView>> {
        let state = self.st.borrow();
        for plugin in state.plugins() {
            for (n, factory) in plugin.mark_views() {
                if n == name
                    && let Some(view) = factory.downcast_ref::<Arc<dyn MarkView>>()
                {
                    return Some(view.clone());
                }
            }
        }
        None
    }

    /// Textblock `id`'s final layout and lines (`Text::on_text_layout`).
    fn set_lines(&self, id: u64, lines: Vec<nsh_core::TextLine>, geometry: nsh_core::TextGeometry) {
        {
            let mut geo = self.geo.borrow_mut();
            let Some(text) = geo.texts.get_mut(&id) else {
                return;
            };
            text.lines = lines;
            text.geometry = Some(geometry);
        }
        self.refresh_block_selection_rects(id);
        self.layout_rev.update(|r| *r += 1);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::rich_editor::extensions::starter;

    #[test]
    fn a_shared_block_boundary_uses_the_side_of_the_scroll_target() {
        use super::super::controller::Tree;
        use crate::rich_editor::tables::test_util::p;

        let before = p("before");
        let after = p("after");
        let boundary = before.node_size();
        let end = boundary + after.node_size();
        let mut tree = Tree::default();
        tree.positions.extend([(1, (0, 0)), (2, (boundary, 0))]);
        let items = [
            BlockItem {
                id: 1,
                node: before,
                parent: DOC,
            },
            BlockItem {
                id: 2,
                node: after,
                parent: DOC,
            },
        ];

        // Selection reveal uses the block ending here. A position jump
        // targets the start of the next block.
        assert_eq!(
            block_index_at(&tree, &items, boundary, Affinity::Upstream),
            Some(0)
        );
        assert_eq!(
            block_index_at(&tree, &items, boundary, Affinity::Downstream),
            Some(1)
        );
        for affinity in [Affinity::Upstream, Affinity::Downstream] {
            assert_eq!(block_index_at(&tree, &items, 0, affinity), Some(0));
            assert_eq!(block_index_at(&tree, &items, end, affinity), Some(1));
            assert_eq!(block_index_at(&tree, &items, end + 1, affinity), None);
        }
    }

    /// The starter schema with Tiptap's `mention` (drawn as `@label`).
    fn mention_schema() -> crate::rich_editor::model::Schema {
        use crate::rich_editor::{extensions::suggestion::mention_node, model::Schema};
        let mut spec = starter::schema_spec();
        spec.nodes.push(mention_node("mention", "@"));
        Schema::new(spec).unwrap()
    }

    /// The whole document read at once, what [`DocText`]'s cache keeps up
    /// with.
    fn whole_reading(doc: &Node) -> String {
        doc_reading(doc, 0, doc.content().size()).0
    }

    #[test]
    fn the_documents_text_is_made_again_from_the_changed_blocks() {
        use crate::rich_editor::tables::test_util::{doc, p};
        let mut cache = DocText::default();
        let blocks: Vec<Node> = (0..50).map(|i| p(&format!("block {i} "))).collect();
        let first = doc(blocks.clone());
        let lines: Vec<String> = (0..50).map(|i| format!("block {i} ")).collect();
        assert_eq!(&*cache.of(&first), lines.join("\n"));
        let mut edited = blocks.clone();
        edited[10] = p("typed");
        edited.splice(20..22, [p("one"), p("two"), p("three")]);
        edited.remove(0);
        edited.push(p("last"));
        for d in [doc(edited.clone()), doc(blocks), doc(vec![]), doc(edited)] {
            assert_eq!(&*cache.of(&d), whole_reading(&d));
        }
    }

    #[test]
    fn a_screen_reader_reads_a_mention_as_drawn_and_each_textblock_on_its_line() {
        let schema = mention_schema();
        let rule = json!({"type": "horizontalRule"});
        let para =
            |text: &str| json!({"type": "paragraph", "content": [{"type": "text", "text": text}]});
        let item = |text: &str| json!({"type": "listItem", "content": [para(text)]});
        let d = schema
            .node_from_json(&json!({"type": "doc", "content": [
                rule,
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "hi "},
                    {"type": "mention", "attrs": {"id": "a", "label": "Alice"}},
                    {"type": "text", "text": " see"},
                    {"type": "hardBreak"},
                    {"type": "text", "text": "this"},
                ]},
                {"type": "paragraph"},
                {"type": "bulletList", "content": [item("one"), item("two")]},
                rule,
                para("end"),
            ]}))
            .unwrap();
        // The mention as its `@label`; a line each for the textblocks,
        // the empty one too, the list's included; the rules have no text
        // and take no line, as `text_between` gives them none.
        let text = "hi @Alice see\nthis\n\none\ntwo\nend";
        assert_eq!(whole_reading(&d), text);
        assert_eq!(&*DocText::default().of(&d), text);
    }

    #[test]
    fn a_kept_block_takes_a_break_only_after_a_block_that_takes_a_line() {
        use crate::rich_editor::{
            model::Fragment,
            tables::test_util::{doc, p, schema},
        };
        let rule = schema()
            .node("horizontalRule", None, Fragment::empty(), vec![])
            .unwrap();
        let (start, end) = (p("start"), p("end"));
        let mut cache = DocText::default();
        assert_eq!(
            &*cache.of(&doc(vec![start.clone(), rule.clone(), end.clone()])),
            "start\nend"
        );
        // The rule and `end` are kept (the same nodes): nothing before
        // `end` takes a line any more.
        assert_eq!(
            &*cache.of(&doc(vec![rule.clone(), rule.clone(), end.clone()])),
            "end"
        );
        assert_eq!(
            &*cache.of(&doc(vec![rule.clone(), start, end])),
            "start\nend"
        );
    }

    #[test]
    fn a_position_maps_to_its_utf16_offset_in_the_documents_text() {
        use crate::rich_editor::tables::test_util::{doc, p};
        let mut cache = DocText::default();
        // "ab" at 1..3, "cdé😀" at 5..10 (the emoji two units, one
        // position each per UTF-16 unit).
        let d = doc(vec![p("ab"), p("cdé😀")]);
        assert_eq!(&*cache.of(&d), "ab\ncdé😀");
        let offsets: Vec<u32> = [0, 1, 2, 3, 4, 5, 6, 8, 10, 11, 99]
            .into_iter()
            .map(|pos| cache.offset(pos))
            .collect();
        // Between the blocks (4) before the break, inside the second (5)
        // past it.
        assert_eq!(offsets, [0, 0, 1, 2, 2, 3, 4, 6, 8, 8, 8]);
    }

    #[test]
    fn a_position_past_a_mention_counts_the_text_it_reads_as() {
        let schema = mention_schema();
        // "hi " at 1..4, the mention 4..5, "!" 5..6; "b" at 8..9.
        let d = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "hi "},
                    {"type": "mention", "attrs": {"id": "a", "label": "Alice"}},
                    {"type": "text", "text": "!"},
                ]},
                {"type": "paragraph", "content": [{"type": "text", "text": "b"}]},
            ]}))
            .unwrap();
        let mut cache = DocText::default();
        assert_eq!(&*cache.of(&d), "hi @Alice!\nb");
        let offsets: Vec<u32> = [1, 4, 5, 6, 7, 8, 9, 10]
            .into_iter()
            .map(|pos| cache.offset(pos))
            .collect();
        assert_eq!(offsets, [0, 3, 9, 10, 10, 11, 12, 12]);
    }

    #[test]
    fn an_inline_image_reads_as_its_alt() {
        let schema = starter::inline_image_schema();
        // "Look at " at 1..9, the image 9..10, " here" 10..15; the second
        // paragraph's image, which has no `alt`, at 17..18, "!" 18..19.
        let d = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "Look at "},
                    {"type": "image", "attrs": {"src": "c.png", "alt": "Q3 revenue chart"}},
                    {"type": "text", "text": " here"},
                ]},
                {"type": "paragraph", "content": [
                    {"type": "image", "attrs": {"src": "d.png"}},
                    {"type": "text", "text": "!"},
                ]},
            ]}))
            .unwrap();
        let mut cache = DocText::default();
        // Its description where it stands; one without reads as nothing.
        assert_eq!(&*cache.of(&d), "Look at Q3 revenue chart here\n!");
        // Past it, a position counts the description.
        let offsets: Vec<u32> = [9, 10, 15, 17, 18, 19]
            .into_iter()
            .map(|pos| cache.offset(pos))
            .collect();
        assert_eq!(offsets, [8, 24, 29, 30, 30, 31]);
    }

    #[test]
    fn a_block_image_is_not_read_in_the_text() {
        use crate::rich_editor::model::Schema;
        // An app's image that is a block: an element of its own, which its
        // `alt` names (`image_of`), not drawn in a textblock's text.
        let mut spec = starter::schema_spec();
        let (_, image) = spec
            .nodes
            .iter_mut()
            .find(|(name, _)| name == "image")
            .expect("the starter's image");
        image.inline = false;
        image.group = Some("block".into());
        let schema = Schema::new(spec).unwrap();
        let para =
            |text: &str| json!({"type": "paragraph", "content": [{"type": "text", "text": text}]});
        let d = schema
            .node_from_json(&json!({"type": "doc", "content": [
                para("before"),
                {"type": "image", "attrs": {"src": "c.png", "alt": "Q3 revenue chart"}},
                para("after"),
            ]}))
            .unwrap();
        assert_eq!(&*DocText::default().of(&d), "before\nafter");
    }

    #[test]
    fn an_image_takes_the_sides_it_leaves_out_from_its_natural_size() {
        let natural = Some((400.0, 200.0));
        assert_eq!(image_box(Some(30.0), Some(40.0), natural), (30.0, 40.0));
        assert_eq!(image_box(Some(100.0), None, natural), (100.0, 50.0));
        assert_eq!(image_box(None, Some(100.0), natural), (200.0, 100.0));
        assert_eq!(image_box(None, None, natural), (400.0, 200.0));
        // Unknown yet (or never: it failed): what it asks for, else 0.
        assert_eq!(image_box(Some(100.0), None, None), (100.0, 0.0));
        assert_eq!(image_box(None, None, None), (0.0, 0.0));
        assert_eq!(image_box(None, None, Some((0.0, 10.0))), (0.0, 0.0));
    }

    #[test]
    fn decorations_split_text_and_widgets_take_a_unit() {
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "hello"}]}
            ]}))
            .unwrap();
        let p = doc.child(0).clone();
        let mut attrs = std::collections::BTreeMap::new();
        attrs.insert("class".into(), json!("hl"));
        let decorations = vec![
            Decoration::inline(2, 4, attrs),
            Decoration::view(4, -1, |_| view()),
        ];
        let inline = inline_of(&p, 1, &decorations, None, &[], |_| None);
        let texts: Vec<_> = inline
            .pieces
            .iter()
            .map(|p| match p {
                Piece::Text { text, classes, .. } => format!("{text}{classes:?}"),
                Piece::View { .. } => "W".into(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(texts, ["h[]", "el[\"hl\"]", "W", "lo[]"]);
        // Position 4 (offset 3) is after the widget that sticks before it.
        assert_eq!(inline.map.to_text(3), 4);
        assert_eq!(inline.map.len, 6);
    }

    #[test]
    fn replaced_syntax_keeps_the_click_position_in_source_units() {
        let schema = starter::schema();
        let block = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": "- 👋 **字**啊"}
            ]}))
            .unwrap();
        let inline = inline_of(
            &block,
            1,
            &[
                Decoration::replace_char(1, '•'),
                Decoration::conceal(6, 8),
                Decoration::conceal(9, 11),
            ],
            None,
            &[],
            |_| None,
        );
        let rendered: String = inline
            .pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rendered, "• 👋 字啊");
        assert_eq!(inline.map.len, 7);
        assert_eq!(inline.map.to_doc(1), 1);
        assert_eq!(inline.map.to_text(9), 6);
        assert_eq!(inline.map.to_doc(6), 10);
    }

    #[test]
    fn concealing_all_text_falls_back_to_filler_and_conceal_wins_overlap() {
        let schema = starter::schema();
        let block = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": "abc"}
            ]}))
            .unwrap();
        // Overlap between replace_char and conceal at position 1: conceal wins.
        let inline = inline_of(
            &block,
            1,
            &[Decoration::replace_char(1, '•'), Decoration::conceal(1, 4)],
            None,
            &[],
            |_| None,
        );
        assert_eq!(inline.pieces, [Piece::Filler]);
        assert_eq!(inline.map.len, 1);
        assert_eq!(inline.map.to_doc(0), 0);
        assert_eq!(inline.map.to_doc(1), 3);

        // Replacing a single BMP char with a 2-unit emoji keeps map length synced.
        let emoji = inline_of(
            &block,
            1,
            &[Decoration::replace_char(1, '🔹')],
            None,
            &[],
            |_| None,
        );
        let rendered: String = emoji
            .pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rendered, "🔹bc");
        assert_eq!(emoji.map.len, 4);
        assert_eq!(emoji.map.to_text(0), 0);
        assert_eq!(emoji.map.to_text(1), 2);
        assert_eq!(emoji.map.to_doc(0), 0);
        assert_eq!(emoji.map.to_doc(1), 1);
        assert_eq!(emoji.map.to_doc(2), 1);
        assert_eq!(emoji.map.to_doc(3), 2);
    }

    #[test]
    fn replacements_never_split_utf16_surrogate_pairs_and_keep_following_hits() {
        let schema = starter::schema();
        // "😀ab": '😀' is 0..2, 'a' is 2..3, 'b' is 3..4 (doc positions 1..5).
        let block = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": "😀ab"}
            ]}))
            .unwrap();
        // replace_char at start of a 2-unit emoji must not split the surrogate pair.
        let inline = inline_of(
            &block,
            1,
            &[Decoration::replace_char(1, '•')],
            None,
            &[],
            |_| None,
        );
        let rendered: String = inline
            .pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rendered, "😀ab");
        assert_eq!(inline.map.len, 4);
        assert_eq!(inline.map.to_doc(0), 0);
        assert_eq!(inline.map.to_doc(2), 2);
        assert_eq!(inline.map.to_doc(3), 3);
        assert_eq!(inline.map.to_doc(4), 4);

        // conceal starting inside a surrogate pair (doc 2..4 = rel 1..3) is also ignored.
        let mid_conceal = inline_of(&block, 1, &[Decoration::conceal(2, 4)], None, &[], |_| None);
        let rendered: String = mid_conceal
            .pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rendered, "😀ab");
        assert_eq!(mid_conceal.map.to_doc(2), 2);
        assert_eq!(mid_conceal.map.to_doc(3), 3);

        // Concealing the full 2-unit emoji (doc 1..3 = rel 0..2) hides it cleanly.
        let full_conceal = inline_of(&block, 1, &[Decoration::conceal(1, 3)], None, &[], |_| None);
        let rendered: String = full_conceal
            .pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rendered, "ab");
        assert_eq!(full_conceal.map.len, 2);
        assert_eq!(full_conceal.map.to_doc(0), 2);
        assert_eq!(full_conceal.map.to_doc(1), 3);
        assert_eq!(full_conceal.map.to_doc(2), 4);

        // An invalid conceal starting mid-surrogate must behave identically
        // whether "a" carries a mark (splitting "😀" and "a" into two nodes) or not.
        let marked = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": "😀"},
                {"type": "text", "text": "a", "marks": [{"type": "bold"}]}
            ]}))
            .unwrap();
        let plain_pair = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": "😀a"}
            ]}))
            .unwrap();
        let render_str = |b: &Node| -> String {
            inline_of(b, 1, &[Decoration::conceal(2, 4)], None, &[], |_| None)
                .pieces
                .iter()
                .filter_map(|p| match p {
                    Piece::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(render_str(&plain_pair), "😀a");
        assert_eq!(render_str(&marked), "😀a");

        // Cross-block conceal clips to each textblock independently (like inline
        // decorations): a mid-surrogate endpoint in block 1 ignores block 1's
        // clipped span while block 2 still conceals its valid clipped span.
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "😀"}]},
                {"type": "paragraph", "content": [{"type": "text", "text": "a"}]}
            ]}))
            .unwrap();
        let set =
            crate::rich_editor::state::DecorationSet::create(&doc, vec![Decoration::conceal(2, 6)]);
        // Block 1 occupies 0..4 (content 1..3), block 2 occupies 4..7 (content 5..6).
        let b1 = doc.child(0);
        let b2 = doc.child(1);
        let d1: Vec<Decoration> = set.find(Some(1), Some(3)).into_iter().cloned().collect();
        let d2: Vec<Decoration> = set.find(Some(5), Some(6)).into_iter().cloned().collect();
        let text_of = |inline: &Inline| -> String {
            inline
                .pieces
                .iter()
                .filter_map(|p| match p {
                    Piece::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(text_of(&inline_of(b1, 1, &d1, None, &[], |_| None)), "😀");
        assert_eq!(text_of(&inline_of(b2, 5, &d2, None, &[], |_| None)), "");
    }

    #[test]
    fn dense_replacements_render_linearly_with_aligned_offsets() {
        let schema = starter::schema();
        for count in [256usize, 2048] {
            let text: String = "-a".repeat(count);
            let block = schema
                .node_from_json(&json!({"type": "paragraph", "content": [
                    {"type": "text", "text": text}
                ]}))
                .unwrap();
            let plain = inline_of(&block, 1, &[], None, &[], |_| None);
            assert_eq!(plain.pieces.len(), 1);
            assert_eq!(plain.map.len, (count * 2) as u32);

            let decos: Vec<Decoration> = (0..count)
                .map(|i| Decoration::replace_char(1 + i * 2, '•'))
                .collect();
            let inline = inline_of(&block, 1, &decos, None, &[], |_| None);
            let rendered: String = inline
                .pieces
                .iter()
                .filter_map(|p| match p {
                    Piece::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(rendered, "•a".repeat(count));
            assert_eq!(inline.map.len, (count * 2) as u32);
            assert_eq!(inline.map.to_doc((count * 2 - 1) as u32), count * 2 - 1);
        }
    }

    #[test]
    fn tokens_take_utf16_offsets_and_split_the_text() {
        let code = "é😀 fn";
        // Bytes: é 0..2, 😀 2..6, space 6..7, fn 7..9.
        let tokens = vec![
            (0..1, Token::Title),
            (2..6, Token::String),
            (7..9, Token::Keyword),
        ];
        // 😀 is two UTF-16 units; a range off a character boundary is
        // dropped.
        assert_eq!(
            utf16_tokens(code, &tokens),
            [(1, 3, Token::String), (4, 6, Token::Keyword)]
        );
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "codeBlock", "content": [{"type": "text", "text": code}]}
            ]}))
            .unwrap();
        let inline = inline_of(
            &doc.child(0).clone(),
            1,
            &[],
            None,
            &utf16_tokens(code, &tokens),
            |_| None,
        );
        let pieces: Vec<_> = inline
            .pieces
            .iter()
            .map(|p| match p {
                Piece::Text { text, token, .. } => (text.as_str(), *token),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            pieces,
            [
                ("é", None),
                ("😀", Some(Token::String)),
                (" ", None),
                ("fn", Some(Token::Keyword))
            ]
        );
    }

    #[test]
    fn an_empty_textblock_has_a_filler() {
        let schema = starter::schema();
        let p = schema
            .node("paragraph", None, Default::default(), vec![])
            .unwrap();
        let inline = inline_of(&p, 1, &[], None, &[], |_| None);
        assert_eq!(inline.pieces, [Piece::Filler]);
        assert_eq!(inline.map.to_text(0), 1);
    }

    #[test]
    fn a_textblock_ending_in_a_line_break_has_a_filler_after_it() {
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "ab"},
                    {"type": "hardBreak"}
                ]}
            ]}))
            .unwrap();
        let inline = inline_of(&doc.child(0).clone(), 1, &[], None, &[], |_| None);
        assert!(matches!(inline.pieces.last(), Some(Piece::Filler)));
        // "ab", the break, then the filler: the content's end is after the
        // filler, on the empty line, and the filler maps back to it.
        assert_eq!(inline.map.len, 4);
        assert_eq!(inline.map.to_text(2), 2);
        assert_eq!(inline.map.to_text(3), 4);
        assert_eq!(inline.map.to_doc(3), 3);
        assert_eq!(inline.map.to_doc(4), 3);
    }

    #[test]
    fn a_widget_after_a_trailing_line_break_keeps_the_filler() {
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "ab"},
                    {"type": "hardBreak"}
                ]}
            ]}))
            .unwrap();
        let widget = Decoration::view(4, 1, |_| view());
        let inline = inline_of(&doc.child(0).clone(), 1, &[widget], None, &[], |_| None);
        assert!(matches!(inline.pieces.last(), Some(Piece::Filler)));
        assert_eq!(inline.map.len, 5);
    }

    #[test]
    fn a_line_break_inside_a_textblock_has_no_filler() {
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "ab"},
                    {"type": "hardBreak"},
                    {"type": "text", "text": "c"}
                ]}
            ]}))
            .unwrap();
        let inline = inline_of(&doc.child(0).clone(), 1, &[], None, &[], |_| None);
        assert!(!inline.pieces.contains(&Piece::Filler));
        assert_eq!(inline.map.len, 4);
        assert_eq!(inline.map.to_text(4), 4);
    }

    #[test]
    fn trailing_unicode_breaks_leave_a_caret_line() {
        let schema = starter::schema();
        for separator in [
            "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let doc = schema.node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": format!("a{separator}")}]}
            ]})).unwrap();
            let inline = inline_of(doc.child(0), 1, &[], None, &[], |_| None);
            assert!(
                matches!(inline.pieces.last(), Some(Piece::Filler)),
                "{separator:?}"
            );
            assert_eq!(inline.map.to_text(inline.map.size), inline.map.len);
        }
    }

    #[test]
    fn a_code_block_ending_in_a_newline_has_a_filler_after_it() {
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "codeBlock", "content": [{"type": "text", "text": "a\n"}]}
            ]}))
            .unwrap();
        let inline = inline_of(&doc.child(0).clone(), 1, &[], None, &[], |_| None);
        assert!(matches!(inline.pieces.last(), Some(Piece::Filler)));
        assert_eq!(inline.map.to_text(2), 3);
        assert_eq!(inline.map.to_doc(3), 2);
    }

    #[test]
    #[ignore = "a benchmark"]
    fn bench_inline_of_code_and_decorations() {
        use std::{hint::black_box, time::Instant};

        let schema = starter::schema();
        // 500-line Rust code block (~4,000 tokens).
        let mut code = String::new();
        let mut tokens: Vec<(usize, usize, Token)> = Vec::new();
        for i in 0..500usize {
            let line_start = code.len();
            let line = format!(
                "pub fn compute_{i}(x: usize, y: f64) -> usize {{ let v = x + {i}; v * 2 }}\n"
            );
            code.push_str(&line);
            for (rel, len, tok) in [
                (0, 3, Token::Keyword),
                (4, 2, Token::Keyword),
                (7, 8 + i.to_string().len(), Token::Title),
            ] {
                tokens.push((line_start + rel, line_start + rel + len, tok));
            }
            for (needle, tok) in [
                ("usize", Token::Built),
                ("f64", Token::Built),
                ("let", Token::Keyword),
            ] {
                if let Some(pos) = line.find(needle) {
                    tokens.push((line_start + pos, line_start + pos + needle.len(), tok));
                }
            }
            let num = format!("{i};");
            if let Some(pos) = line.rfind(&num) {
                tokens.push((
                    line_start + pos,
                    line_start + pos + num.len() - 1,
                    Token::Number,
                ));
            }
            let last_two = line.rfind("2 ").unwrap();
            tokens.push((
                line_start + last_two,
                line_start + last_two + 1,
                Token::Number,
            ));
        }
        tokens.sort_by_key(|t| t.0);
        let code_block = schema
            .node_from_json(&json!({"type": "codeBlock", "content": [
                {"type": "text", "text": code}
            ]}))
            .unwrap();

        let rounds = 20u32;
        let t0 = Instant::now();
        for _ in 0..rounds {
            black_box(inline_of(&code_block, 1, &[], None, &tokens, |_| None));
        }
        let code_us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(rounds);

        // 20 KB paragraph with 1,000 inline decorations (e.g. search matches).
        let para_text = "alpha beta gamma delta ".repeat(1000);
        let para = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": para_text}
            ]}))
            .unwrap();
        let mut decos = Vec::with_capacity(1000);
        for (i, _) in para_text.match_indices("beta") {
            let mut attrs = std::collections::BTreeMap::new();
            attrs.insert("class".to_owned(), Value::String("match".to_owned()));
            decos.push(Decoration::inline(1 + i, 1 + i + 4, attrs));
        }
        let t1 = Instant::now();
        for _ in 0..rounds {
            black_box(inline_of(&para, 1, &decos, None, &[], |_| None));
        }
        let deco_us = t1.elapsed().as_secs_f64() * 1e6 / f64::from(rounds);

        eprintln!(
            "inline_of: 500-line code ({} tokens) = {code_us:.1} us | 1000 inline decos = {deco_us:.1} us",
            tokens.len()
        );
    }

    #[test]
    #[ignore = "a benchmark"]
    fn bench_span_keystroke_each() {
        use std::{hint::black_box, time::Instant};

        // Simulate 500 lines of highlighted code (~4,000 text spans) where
        // each keystroke edits one token in the middle.
        let make_pieces = |version: usize| -> Vec<SpanPiece> {
            let mut out = Vec::with_capacity(4000);
            for i in 0..500usize {
                out.push(SpanPiece::Piece(Piece::Text {
                    text: "pub fn ".to_owned(),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: Some(Token::Keyword),
                }));
                let name = if i == 250 {
                    format!("compute_{i}_{version}")
                } else {
                    format!("compute_{i}")
                };
                out.push(SpanPiece::Piece(Piece::Text {
                    text: name,
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: Some(Token::Title),
                }));
                out.push(SpanPiece::Piece(Piece::Text {
                    text: "(x: ".to_owned(),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: None,
                }));
                out.push(SpanPiece::Piece(Piece::Text {
                    text: "usize".to_owned(),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: Some(Token::Built),
                }));
                out.push(SpanPiece::Piece(Piece::Text {
                    text: ") -> ".to_owned(),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: None,
                }));
                out.push(SpanPiece::Piece(Piece::Text {
                    text: "usize".to_owned(),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: Some(Token::Built),
                }));
                out.push(SpanPiece::Piece(Piece::Text {
                    text: " { let v = ".to_owned(),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: Some(Token::Keyword),
                }));
                out.push(SpanPiece::Piece(Piece::Text {
                    text: format!("{i} }}\n"),
                    source_bytes: 0..0,
                    marks: Vec::new(),
                    classes: Vec::new(),
                    styles: Vec::new(),
                    token: Some(Token::Number),
                }));
            }
            out
        };

        let rounds = 30usize;
        // Measure reactive `each()` reconciliation + `Core::commit()` with
        // pass-incrementing keys (old behavior) vs `SpanKeys::sync` + skipping
        // empty reactive bindings (new behavior), including span creation and
        // mount batch item counts per keystroke.
        let run = |stable: bool| -> (f64, usize, usize) {
            thread_local! {
                static STATE: RefCell<Option<(bool, Rc<Cell<usize>>)>> =
                    const { RefCell::new(None) };
                static PENDING: RefCell<Option<Vec<SpanRow>>> = const { RefCell::new(None) };
            }
            #[nsh_core::prelude::component]
            fn BenchHost() -> impl IntoElement {
                let (stable, created_row) = STATE.with(|s| {
                    let s = s.borrow();
                    let (stable, c) = s.as_ref().unwrap();
                    (*stable, c.clone())
                });
                let props_classes = signal(parts::RichEditorClasses::default());
                let props_styles = signal(parts::RichEditorStyles::default());
                let items = signal(Vec::<SpanRow>::new());
                view()
                    .on(EventKind::Press, move |_: &EventPayload| {
                        if let Some(rows) = PENDING.with(|p| p.borrow_mut().take()) {
                            items.set(rows);
                        }
                    })
                    .child(text("").child(each(
                        move || items.get(),
                        |row: &SpanRow| row.key,
                        move |row, _| {
                            created_row.set(created_row.get() + 1);
                            let first = row.get_untracked();
                            let SpanPiece::Piece(Piece::Text {
                                text: t,
                                marks,
                                classes,
                                token,
                                ..
                            }) = first.piece
                            else {
                                return text("").into_element();
                            };
                            let mut span = text(t);
                            if let Some(tok) = token {
                                *span.style() = tok.style();
                            }
                            if !stable || !marks.is_empty() {
                                let style_marks = marks.clone();
                                span = span
                                    .app_class(move || {
                                        props_classes.with(|c| {
                                            let mut list: Vec<String> = marks
                                                .iter()
                                                .flat_map(|m| parts::mark_classes(c, m))
                                                .collect();
                                            list.extend(classes.iter().cloned());
                                            parts::join(list)
                                        })
                                    })
                                    .inline_style(move || {
                                        props_styles.with(|s| {
                                            let list: Vec<Style> = style_marks
                                                .iter()
                                                .flat_map(|m| parts::mark_styles(s, m))
                                                .collect();
                                            merge_styles(&list)
                                        })
                                    });
                            }
                            span.into_element()
                        },
                    )))
            }

            let created = Rc::new(Cell::new(0usize));
            STATE.with(|s| *s.borrow_mut() = Some((stable, created.clone())));
            let mut core =
                nsh_core::Core::new(nsh_core::ApproxTextEngine, Size::new(px(800.0), px(600.0)));
            core.mount_root(&nsh_core::element::Root::new::<BenchHost>(Default::default));
            let batch = core.commit().unwrap();
            let host_id = batch
                .items
                .iter()
                .find_map(|item| match item {
                    nsh_core::MountItem::Create { id, .. }
                        if core.listens(*id, EventKind::Press) =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .unwrap();
            STATE.with(|s| *s.borrow_mut() = None);

            let mut keys = SpanKeys::default();
            let mut pass = 0u64;
            let push = |v: usize,
                        core: &mut nsh_core::Core<nsh_core::ApproxTextEngine>,
                        keys: &mut SpanKeys,
                        pass: &mut u64|
             -> usize {
                let pieces = make_pieces(v);
                let rows = if stable {
                    keys.sync(pieces)
                } else {
                    *pass += 1;
                    let base = (*pass) << 32;
                    pieces
                        .into_iter()
                        .enumerate()
                        .map(|(i, piece)| SpanRow {
                            key: SpanKey::Piece(base + i as u64),
                            piece,
                        })
                        .collect()
                };
                PENDING.with(|p| *p.borrow_mut() = Some(rows));
                core.component_event(host_id, EventKind::Press, &EventPayload::None);
                let batch = core.commit();
                let count = batch.as_ref().map_or(0, |b| b.items.len());
                black_box(batch);
                count
            };
            push(0, &mut core, &mut keys, &mut pass);
            created.set(0);
            let mut mount_items = 0usize;
            let start = Instant::now();
            for r in 1..=rounds {
                mount_items += push(r, &mut core, &mut keys, &mut pass);
            }
            let us = start.elapsed().as_secs_f64() * 1e6 / rounds as f64;
            (us, created.get() / rounds, mount_items / rounds)
        };

        let (old_us, old_created, old_mount) = run(false);
        let (new_us, new_created, new_mount) = run(true);
        eprintln!(
            "code_block keystroke each (4000 spans): old={old_us:.1} us ({old_created} spans created, {old_mount} mount items/key) | new={new_us:.1} us ({new_created} spans created, {new_mount} mount items/key)"
        );
    }

    #[test]
    fn inline_of_overlapping_decorations_and_unsorted_tokens_preserve_order() {
        let schema = starter::schema();
        let block = schema
            .node_from_json(&json!({"type": "paragraph", "content": [
                {"type": "text", "text": "abcdefghij"}
            ]}))
            .unwrap();
        let attr = |c: &str| {
            let mut m = std::collections::BTreeMap::new();
            m.insert("class".to_owned(), Value::String(c.to_owned()));
            m
        };
        // Unsorted and overlapping decorations: output classes must follow
        // decoration input order ("outer", "inner", "late").
        let decos = vec![
            Decoration::inline(1, 10, attr("outer")),
            Decoration::inline(4, 8, attr("inner")),
            Decoration::inline(2, 6, attr("late")),
        ];
        // Unsorted and overlapping tokens: first covering token wins.
        let tokens = vec![(5, 9, Token::Keyword), (1, 7, Token::String)];
        let inline = inline_of(&block, 1, &decos, None, &tokens, |_| None);
        let got: Vec<(&str, Vec<&str>, Option<Token>)> = inline
            .pieces
            .iter()
            .map(|p| match p {
                Piece::Text {
                    text,
                    classes,
                    token,
                    ..
                } => (
                    text.as_str(),
                    classes.iter().map(String::as_str).collect(),
                    *token,
                ),
                other => panic!("unexpected piece: {other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("a", vec!["outer"], None),
                ("bc", vec!["outer", "late"], Some(Token::String)),
                ("de", vec!["outer", "inner", "late"], Some(Token::String)),
                ("fg", vec!["outer", "inner"], Some(Token::Keyword)),
                ("hi", vec!["outer"], Some(Token::Keyword)),
                ("j", vec![], None),
            ]
        );
    }

    /// A view decoration keeps its key by its `spec.key` when the text on
    /// both sides of it changes, or it moves among them; one without is new.
    #[test]
    fn span_keys_follow_a_view_decorations_key() {
        let txt = |s: &str| {
            SpanPiece::Piece(Piece::Text {
                text: s.to_owned(),
                source_bytes: 0..s.len(),
                marks: Vec::new(),
                classes: Vec::new(),
                styles: Vec::new(),
                token: None,
            })
        };
        let chip = |key: Option<Value>| {
            let d = Decoration::view(1, 1, |_| view());
            let DecorationKind::View { view, .. } = d.kind else {
                unreachable!()
            };
            SpanPiece::Piece(Piece::View {
                view,
                key,
                class: None,
                offset: 0,
            })
        };
        let (a, b) = (Some(json!("a")), Some(json!(2)));
        let mut keys = SpanKeys::default();
        let first = keys.sync(vec![
            txt("ab"),
            chip(a.clone()),
            txt("cd"),
            chip(b.clone()),
            chip(None),
        ]);
        let second = keys.sync(vec![
            txt("x"),
            chip(b),
            txt("y"),
            chip(a.clone()),
            chip(a),
            chip(None),
        ]);
        assert_eq!(second[1].key, first[3].key);
        assert_eq!(second[3].key, first[1].key);
        let mut seen: Vec<_> = first.iter().map(|r| r.key).collect();
        for i in [0, 2, 4, 5] {
            assert!(!seen.contains(&second[i].key), "row {i} is new");
            seen.push(second[i].key);
        }
    }

    /// What an input method composes is drawn where its text will be:
    /// before a view that comes after content inserted there.
    #[test]
    fn a_composition_is_drawn_before_a_view_that_follows_it() {
        let schema = starter::schema();
        let doc = schema
            .node_from_json(&json!({"type": "doc", "content": [
                {"type": "paragraph", "content": [{"type": "text", "text": "Plan"}]}
            ]}))
            .unwrap();
        let decorations = [
            Decoration::view(5, 1, |_| view()),
            Decoration::view(5, 0, |_| view()),
            Decoration::view(5, -1, |_| view()),
        ];
        let inline = inline_of(
            &doc.child(0).clone(),
            1,
            &decorations,
            Some((5, "ni")),
            &[],
            |_| None,
        );
        let drawn: Vec<_> = inline
            .pieces
            .iter()
            .map(|p| match p {
                Piece::Text { text, .. } | Piece::Composition { text } => text.as_str(),
                Piece::View { .. } => "V",
                other => panic!("unexpected piece: {other:?}"),
            })
            .collect();
        assert_eq!(drawn, ["Plan", "V", "ni", "V", "V"]);
        // The caret's offset is the composition's start, and its end past it.
        assert_eq!(inline.map.to_text(4), 5);
        assert_eq!(inline.map.past_composition(4), Some(7));
    }

    #[test]
    fn span_keys_reuse_unchanged_prefix_and_suffix_and_preserve_leaves() {
        let schema = starter::schema();
        let leaf = schema
            .node("hardBreak", None, Default::default(), vec![])
            .unwrap();
        let txt = |s: &str, tok: Option<Token>| {
            SpanPiece::Piece(Piece::Text {
                text: s.to_owned(),
                source_bytes: 0..0,
                marks: Vec::new(),
                classes: Vec::new(),
                styles: Vec::new(),
                token: tok,
            })
        };
        let mut keys = SpanKeys::default();
        let first = keys.sync(vec![
            txt("fn ", Some(Token::Keyword)),
            txt("foo", Some(Token::Title)),
            SpanPiece::Piece(Piece::Leaf {
                node: leaf.clone(),
                offset: 6,
                text: Some("\n".to_owned()),
            }),
            txt("return ", Some(Token::Keyword)),
            txt("42", Some(Token::Number)),
        ]);
        // Edit the middle identifier ("foo" -> "foobar"), shifting the leaf's offset.
        let second = keys.sync(vec![
            txt("fn ", Some(Token::Keyword)),
            txt("foobar", Some(Token::Title)),
            SpanPiece::Piece(Piece::Leaf {
                node: leaf.clone(),
                offset: 9,
                text: Some("\n".to_owned()),
            }),
            txt("return ", Some(Token::Keyword)),
            txt("42", Some(Token::Number)),
        ]);
        // Unchanged prefix, leaf, and unchanged suffix all keep their exact keys.
        assert_eq!(first[0].key, second[0].key);
        assert_ne!(first[1].key, second[1].key);
        assert_eq!(first[2].key, second[2].key);
        assert_eq!(first[3].key, second[3].key);
        assert_eq!(first[4].key, second[4].key);
        // All keys remain strictly distinct even when identical pieces appear.
        let dup = keys.sync(vec![txt(" ", None), txt(" ", None), txt(" ", None)]);
        let uniq: std::collections::HashSet<_> = dup.iter().map(|r| r.key).collect();
        assert_eq!(uniq.len(), 3);
    }
}

#[cfg(test)]
mod marker_tests {
    use super::{alpha, roman};

    #[test]
    fn nested_numbers_count_in_letters_and_roman_numerals() {
        assert_eq!(alpha(1), "a");
        assert_eq!(alpha(26), "z");
        assert_eq!(alpha(28), "ab");
        assert_eq!(roman(4), "iv");
        assert_eq!(roman(14), "xiv");
    }
}

/// What a screen reader reads of the document, the editor's accessibility
/// value: each textblock a line (`text_between` with [`BLOCK_BREAK`]
/// between blocks), and each leaf as it reads ([`read_leaf`]: a mention
/// as its `@name`). Kept for the last document, and made again from the
/// text of its top-level blocks, of which only the changed ones are read
/// again. The value is read on every edit, and the whole document's text
/// of a long one takes milliseconds (#3950).
#[derive(Default)]
struct DocText {
    doc: Option<Node>,
    text: Option<Arc<str>>,
    /// Each top-level block, its text and whether it takes a line (a
    /// textblock, or a leaf with text, is in it): a [`BLOCK_BREAK`] goes
    /// before each one that does but the first.
    blocks: Vec<(Node, String, bool)>,
}

/// What separates two blocks' text in [`DocText`]: a line break, as in a
/// native text view's value.
const BLOCK_BREAK: &str = "\n";

/// The text of `doc` from `from` to `to` (positions in its content) as
/// [`DocText`] reads it, and whether a block that takes a line starts
/// there.
fn doc_reading(doc: &Node, from: usize, to: usize) -> (String, bool) {
    doc.content()
        .text_between_with(from, to, Some(BLOCK_BREAK), &mut read_leaf)
}

/// Writes what leaf `node` reads as: the text it is drawn as (a
/// one-character `leaf_text`, as a line break draws it, else its type's
/// `render_text`, a mention's `@name`), else its type's `leaf_text`, else
/// an inline image's `alt` ([`inline_image_alt`]). A leaf that a node view
/// or an image draws reads as its text too ([`Rv::leaf_text`] draws none
/// for it).
fn read_leaf(node: &Node, text: &mut String) {
    let spec = node.ty().spec();
    let leaf_text = spec.leaf_text.as_deref();
    if let Some(t) = leaf_text.filter(|t| utf16_len(t) == 1) {
        text.push_str(t);
        return;
    }
    let drawn = spec.render_text.as_ref().map(|render| render.text(node));
    match drawn {
        Some(drawn) if !drawn.is_empty() => text.push_str(&drawn),
        _ => text.push_str(leaf_text.or_else(|| inline_image_alt(node)).unwrap_or("")),
    }
}

/// What an inline image reads as: its `alt`, the description [`image_of`]
/// gives the image. Drawn in a textblock's text, which screen readers do
/// not reach (`text_block`), it is read where it stands in the text, as a
/// browser's editable text reads an `img`'s `alt`. A block image is drawn
/// as an element of its own, which its `alt` names, so it reads as nothing
/// here.
fn inline_image_alt(node: &Node) -> Option<&str> {
    if !node.is_inline() || render_kind(node) != Some("image") {
        return None;
    }
    node.attrs().get("alt").and_then(Value::as_str)
}

impl DocText {
    fn of(&mut self, doc: &Node) -> Arc<str> {
        if let (Some(last), Some(text)) = (&self.doc, &self.text)
            && last.ptr_eq(doc)
        {
            return text.clone();
        }
        let content = doc.content();
        let (old, new_len) = (std::mem::take(&mut self.blocks), content.child_count());
        let old_len = old.len();
        let mut head = 0;
        while head < old_len.min(new_len) && old[head].0.ptr_eq(content.child(head)) {
            head += 1;
        }
        let mut tail = 0;
        while tail < (old_len - head).min(new_len - head)
            && old[old_len - 1 - tail]
                .0
                .ptr_eq(content.child(new_len - 1 - tail))
        {
            tail += 1;
        }
        let mut old = old.into_iter();
        let mut blocks: Vec<(Node, String, bool)> = old.by_ref().take(head).collect();
        // Read in the document, not in the block, so that the block's own
        // start (a textblock takes a line) counts as its descendants' do.
        let mut start: usize = blocks.iter().map(|(b, ..)| b.node_size()).sum();
        for i in head..new_len - tail {
            let child = content.child(i);
            let end = start + child.node_size();
            let (text, line) = doc_reading(doc, start, end);
            blocks.push((child.clone(), text, line));
            start = end;
        }
        blocks.extend(old.skip(old_len - tail - head));
        let mut text = String::with_capacity(
            blocks
                .iter()
                .map(|(_, t, _)| t.len() + BLOCK_BREAK.len())
                .sum(),
        );
        let mut lines = false;
        for (_, t, line) in &blocks {
            if *line {
                if lines {
                    text.push_str(BLOCK_BREAK);
                }
                lines = true;
            }
            text.push_str(t);
        }
        let text: Arc<str> = text.into();
        self.blocks = blocks;
        self.doc = Some(doc.clone());
        self.text = Some(text.clone());
        text
    }

    /// The UTF-16 offset in the text ([`DocText::of`]) of document
    /// position `pos`: the top-level blocks before it whole, with the
    /// breaks between them, and the text of the one it is in up to it: a
    /// position inside a textblock is past the break before it, one
    /// between two blocks before it. Read after [`DocText::of`] for the
    /// same document.
    fn offset(&self, pos: usize) -> u32 {
        let Some(doc) = &self.doc else {
            return 0;
        };
        let mut offset = 0;
        let mut start = 0;
        let mut lines = false;
        for (block, text, line) in &self.blocks {
            let end = start + block.node_size();
            if pos < end {
                let (before, started) = doc_reading(doc, start, pos);
                let gap = if started && lines {
                    utf16_len(BLOCK_BREAK)
                } else {
                    0
                };
                return (offset + gap + utf16_len(&before)) as u32;
            }
            if *line {
                if lines {
                    offset += utf16_len(BLOCK_BREAK);
                }
                lines = true;
            }
            offset += utf16_len(text);
            start = end;
        }
        offset as u32
    }
}
