//! Drag and drop inside the app (`drag.rs`): a press on a source becomes a
//! drag past the slop (a finger's after a long press), the innermost
//! destination under the pointer that takes the value gets it, Escape and
//! a release elsewhere cancel it, a held drag scrolls the scroll view near
//! whose edge it is, and the preview shows only while it drags.

use super::*;
use crate::{
    CanDrop, DragValue, PointerType, TouchEvent, TouchPhase, TouchPoint,
    geometry::{point, px},
};

/// A touch of one finger (`pointer`) at `(x, y)` in phase `phase`, on the
/// views of `path`.
fn touch(phase: TouchPhase, pointer: PointerType, x: f32, y: f32, path: &[NodeId]) -> EventPayload {
    EventPayload::Touch(Box::new(TouchEvent {
        phase,
        timestamp: 0.0,
        points: vec![TouchPoint {
            id: 1,
            target: path[0],
            path: path.to_vec(),
            page: point(px(x), px(y)),
            location: point(px(x), px(y)),
            changed: true,
            pointer_type: pointer,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
        modifiers: Default::default(),
        activated: None,
    }))
}

fn listen(id: NodeId, kinds: &[EventKind]) -> Vec<Op> {
    kinds
        .iter()
        .map(|&event| Op::Listen {
            id,
            event,
            enabled: true,
        })
        .collect()
}

const DESTINATION: [EventKind; 4] = [
    EventKind::DragEnter,
    EventKind::DragOver,
    EventKind::DragLeave,
    EventKind::Drop,
];

/// A source (2, 0 to 40) above a destination that takes everything (4, 40
/// to 140) holding one that takes only "bot" (8, its top half), and one
/// that refuses everything (6, 140 to 240).
fn board() -> Core<FakeEngine> {
    use StyleValue::Number;
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    add(&mut c, 4, Tag::View, ROOT_ID, &[("height", Number(100.0))]);
    add(&mut c, 8, Tag::View, 4, &[("height", Number(50.0))]);
    add(&mut c, 6, Tag::View, ROOT_ID, &[("height", Number(100.0))]);
    let mut ops = vec![
        Op::SetProp {
            id: 2,
            prop: Prop::DragValue(Some(DragValue::new("bot"))),
        },
        Op::SetProp {
            id: 8,
            prop: Prop::CanDrop(Some(CanDrop::new(|v: &DragValue| {
                v.downcast_ref::<&str>() == Some(&"bot")
            }))),
        },
        Op::SetProp {
            id: 6,
            prop: Prop::CanDrop(Some(CanDrop::new(|_: &DragValue| false))),
        },
    ];
    for id in [4, 6, 8] {
        ops.extend(listen(id, &DESTINATION));
    }
    apply(&mut c, ops);
    c.commit();
    c
}

/// The drag events JS got since the last call: `(view, event, y)`.
fn drag_events(c: &mut Core<FakeEngine>) -> Vec<(NodeId, EventKind, f32)> {
    js_events(c)
        .into_iter()
        .filter_map(|(id, kind, payload)| match payload {
            EventPayload::Drag(e) => Some((id, kind, e.position.y.0)),
            _ => None,
        })
        .collect()
}

fn send(c: &mut Core<FakeEngine>, phase: TouchPhase, pointer: PointerType, y: f32) {
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(phase, pointer, 10.0, y, &[2, ROOT_ID]),
    );
}

fn data(c: &Core<FakeEngine>, id: NodeId) -> Vec<&'static str> {
    let key = c.key(id).unwrap();
    c.nodes[key as usize].rare().data.to_vec()
}

#[test]
fn a_source_listens_to_touches_and_mounts_no_drag_events() {
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[]);
    let mut ops = vec![Op::SetProp {
        id: 2,
        prop: Prop::DragValue(Some(DragValue::default())),
    }];
    ops.extend(listen(2, &DESTINATION));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let events = batch.items.iter().find_map(|i| match i {
        MountItem::Events { id: 2, events } => Some(*events),
        _ => None,
    });
    let events = events.expect("the source's events");
    assert!(events.contains(EventKind::Touch));
    for kind in super::super::drag::DRAG_EVENTS {
        assert!(!events.contains(kind), "{kind:?}");
    }
    // No longer a source: no longer listening.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::DragValue(None),
        }],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id: 2, events } if !events.contains(EventKind::Touch)
    )));
}

#[test]
fn a_pointer_drag_drops_on_the_innermost_destination_that_takes_it() {
    let mut c = board();
    use EventKind::*;
    use PointerType::Mouse;
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    // Under the slop: a press still.
    send(&mut c, TouchPhase::Move, Mouse, 13.0);
    assert!(drag_events(&mut c).is_empty());
    // Into 8, inside 4: 8 takes the bot and is innermost.
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    assert_eq!(
        drag_events(&mut c),
        [(8, DragEnter, 0.0), (8, DragOver, 20.0)]
    );
    assert_eq!(data(&c, 2), ["dragging"]);
    assert_eq!(data(&c, 8), ["drag-over"]);
    // Out of 8 into the rest of 4.
    send(&mut c, TouchPhase::Move, Mouse, 120.0);
    assert_eq!(
        drag_events(&mut c),
        [
            (8, DragLeave, 0.0),
            (4, DragEnter, 0.0),
            (4, DragOver, 80.0)
        ]
    );
    assert!(data(&c, 8).is_empty());
    // Over 6, which refuses it: 4 hears it leave, 6 nothing.
    send(&mut c, TouchPhase::Move, Mouse, 200.0);
    assert_eq!(drag_events(&mut c), [(4, DragLeave, 0.0)]);
    // Back over 4, and let go there: its drop, then the source's end.
    send(&mut c, TouchPhase::Move, Mouse, 130.0);
    drag_events(&mut c);
    send(&mut c, TouchPhase::End, Mouse, 135.0);
    assert_eq!(drag_events(&mut c), [(4, DragOver, 95.0), (4, Drop, 95.0),]);
    assert!(data(&c, 2).is_empty() && data(&c, 4).is_empty());
}

#[test]
fn a_release_where_nothing_takes_it_drops_nothing() {
    let mut c = board();
    use PointerType::Pen;
    send(&mut c, TouchPhase::Start, Pen, 10.0);
    send(&mut c, TouchPhase::Move, Pen, 200.0);
    assert_eq!(data(&c, 2), ["dragging"]);
    send(&mut c, TouchPhase::End, Pen, 200.0);
    assert!(drag_events(&mut c).is_empty());
    assert!(data(&c, 2).is_empty());
}

#[test]
fn a_finger_drags_after_a_long_press_but_on_a_desktop() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = board();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::Ios,
        idiom: crate::platform::Idiom::Phone,
        ..crate::element::Environment::default()
    });
    use PointerType::Touch;
    // A swipe: the scroll view's.
    send(&mut c, TouchPhase::Start, Touch, 10.0);
    send(&mut c, TouchPhase::Move, Touch, 60.0);
    assert!(data(&c, 2).is_empty());
    send(&mut c, TouchPhase::End, Touch, 60.0);
    assert!(drag_events(&mut c).is_empty());
    // Held first: a drag.
    send(&mut c, TouchPhase::Start, Touch, 10.0);
    clock.advance_to(crate::time::now() + std::time::Duration::from_millis(600));
    send(&mut c, TouchPhase::Move, Touch, 60.0);
    assert_eq!(data(&c, 2), ["dragging"]);
    send(&mut c, TouchPhase::End, Touch, 60.0);
    drag_events(&mut c);
    // On a desktop any press drags past the slop.
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    send(&mut c, TouchPhase::Start, Touch, 10.0);
    send(&mut c, TouchPhase::Move, Touch, 60.0);
    assert_eq!(data(&c, 2), ["dragging"]);
}

#[test]
fn escape_cancels_the_drag_and_a_cancelled_touch_too() {
    let mut c = board();
    use PointerType::Mouse;
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    let batch = c.commit().unwrap();
    // Escape is bound while it drags.
    let keymap = batch.items.iter().find_map(|i| match i {
        MountItem::Keymap(k) => Some(k.clone()),
        _ => None,
    });
    assert!(keymap.is_some_and(|k| k.bindings().iter().any(|b| b.id == overlay::ESCAPE_BINDING)));
    drag_events(&mut c);
    c.component_event(
        ROOT_ID,
        EventKind::KeyCommand,
        &EventPayload::Value(PayloadValue::Number(overlay::ESCAPE_BINDING as f64)),
    );
    assert_eq!(drag_events(&mut c), [(8, EventKind::DragLeave, 0.0),]);
    // The rest of the gesture moves nothing.
    send(&mut c, TouchPhase::Move, Mouse, 120.0);
    send(&mut c, TouchPhase::End, Mouse, 120.0);
    assert!(drag_events(&mut c).is_empty());
    // A touch the system cancels ends it too.
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    drag_events(&mut c);
    send(&mut c, TouchPhase::Cancel, Mouse, 60.0);
    assert_eq!(drag_events(&mut c), [(8, EventKind::DragLeave, 0.0),]);
}

#[test]
fn a_disabled_source_or_destination_takes_no_part() {
    let mut c = board();
    use PointerType::Mouse;
    let disable = |id| Op::SetProp {
        id,
        prop: Prop::Native(NativeProp::Disabled(true)),
    };
    apply(&mut c, vec![disable(8)]);
    c.commit();
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    // 8 is disabled: 4 around it takes the drag.
    let events = drag_events(&mut c);
    assert!(
        events.contains(&(4, EventKind::DragEnter, 0.0)),
        "{events:?}"
    );
    send(&mut c, TouchPhase::End, Mouse, 60.0);
    drag_events(&mut c);
    apply(&mut c, vec![disable(2)]);
    c.commit();
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    assert!(drag_events(&mut c).is_empty());
}

#[test]
fn a_destination_released_mid_drag_is_not_dropped_on() {
    let mut c = board();
    use PointerType::Mouse;
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    drag_events(&mut c);
    apply(&mut c, vec![Op::Release { id: 8 }]);
    c.commit();
    // 4 is under the pointer now.
    send(&mut c, TouchPhase::End, Mouse, 61.0);
    let events = drag_events(&mut c);
    assert!(events.contains(&(4, EventKind::Drop, 21.0)), "{events:?}");
    assert!(!events.iter().any(|e| e.0 == 8), "{events:?}");
}

#[test]
fn the_source_released_mid_drag_ends_it() {
    let mut c = board();
    use PointerType::Mouse;
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    drag_events(&mut c);
    apply(&mut c, vec![Op::Release { id: 2 }]);
    c.commit();
    assert_eq!(drag_events(&mut c), [(8, EventKind::DragLeave, 0.0)]);
    assert!(c.drag.escape_window().is_none());
    send(&mut c, TouchPhase::End, Mouse, 60.0);
    assert!(drag_events(&mut c).is_empty());
}

#[test]
fn the_preview_shows_at_the_pointer_only_while_it_drags() {
    use StyleValue::Number;
    let mut c = board();
    use PointerType::Mouse;
    // JS's element (10), held by an overlay the core makes inside 2.
    add(&mut c, 10, Tag::View, ROOT_ID, &[("height", Number(20.0))]);
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 10,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::DragPreview(Some(10)),
            },
        ],
    );
    c.commit();
    assert!(!c.drag_preview_shown(2), "hidden until it drags");
    send(&mut c, TouchPhase::Start, Mouse, 10.0);
    send(&mut c, TouchPhase::Move, Mouse, 60.0);
    c.commit();
    assert!(c.drag_preview_shown(2), "shown while it drags");
    let shown = c.measure(10).expect("laid out while it drags");
    assert_eq!(shown.page, point(px(10.0), px(60.0)));
    send(&mut c, TouchPhase::Move, Mouse, 90.0);
    c.commit();
    assert_eq!(c.measure(10).unwrap().page, point(px(10.0), px(90.0)));
    send(&mut c, TouchPhase::End, Mouse, 90.0);
    c.commit();
    assert!(!c.drag_preview_shown(2), "hidden once it ends");
}

#[test]
fn a_held_drag_steps_the_scroll_view_near_whose_edge_it_is() {
    // A scroll view (2) 300 high over 1000 of content (4), holding a
    // source (6) at 20.
    let mut c = scroll_around_view(0.0, 30.0);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 6,
            prop: Prop::DragValue(Some(DragValue::default())),
        }],
    );
    c.commit();
    let step = |c: &mut Core<FakeEngine>, y: f32| {
        c.component_event(
            ROOT_ID,
            EventKind::Touch,
            &touch(
                TouchPhase::Move,
                PointerType::Mouse,
                10.0,
                y,
                &[6, 2, ROOT_ID],
            ),
        );
        let session = c.drag.session().unwrap();
        c.drag_tick(session);
        c.commit().and_then(|batch| {
            batch.items.iter().find_map(|item| match item {
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { y, animated, .. },
                } => {
                    assert!(!animated);
                    Some(y.0)
                }
                _ => None,
            })
        })
    };
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(
            TouchPhase::Start,
            PointerType::Mouse,
            10.0,
            30.0,
            &[6, 2, ROOT_ID],
        ),
    );
    // Mid viewport: none; at the top edge of the start: none.
    assert_eq!(step(&mut c, 150.0), None);
    assert_eq!(step(&mut c, 2.0), None);
    let first = step(&mut c, 296.0).expect("a step down");
    assert!(first > 0.0 && first <= 64.0, "{first}");
    c.set_scroll_offset(2, point(px(0.0), px(100.0)), u32::MAX);
    // Outside the viewport: none; farther in the edge zone: a longer step.
    assert_eq!(step(&mut c, 340.0), None);
    assert!(step(&mut c, 299.0).unwrap() - 100.0 > first);
    // At the end: none; back up near the top edge.
    c.set_scroll_offset(2, point(px(0.0), px(700.0)), u32::MAX);
    assert_eq!(step(&mut c, 296.0), None);
    assert!(step(&mut c, 4.0).unwrap() < 700.0);
}

#[test]
fn auto_scroll_picks_inner_scroll_view_even_when_an_unrelated_scroll_overlaps() {
    use StyleValue::{Number, Str};
    let mut c = core();
    // Created in slab order: outer (2), unrelated overlapping overlay (6),
    // then inner (10) nested inside outer. A partial-order comparator that
    // returns Equal for unrelated pairs leaves `[2, 6, 10]` unsorted on small
    // slices, scrolling outer instead of inner.
    add(
        &mut c,
        2,
        Tag::Scroll,
        ROOT_ID,
        &[("height", Number(300.0))],
    );
    add(&mut c, 4, Tag::View, 2, &[("height", Number(1000.0))]);
    add(
        &mut c,
        6,
        Tag::Scroll,
        ROOT_ID,
        &[
            ("position", Str("absolute")),
            ("top", Number(0.0)),
            ("left", Number(0.0)),
            ("width", Number(300.0)),
            ("height", Number(300.0)),
        ],
    );
    add(&mut c, 8, Tag::View, 6, &[("height", Number(300.0))]);
    add(&mut c, 10, Tag::Scroll, 4, &[("height", Number(300.0))]);
    add(&mut c, 12, Tag::View, 10, &[("height", Number(1000.0))]);
    add(&mut c, 14, Tag::View, 12, &[("height", Number(30.0))]);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 14,
            prop: Prop::DragValue(Some(DragValue::default())),
        }],
    );
    c.commit();

    let path = &[14, 12, 10, 4, 2, ROOT_ID];
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, PointerType::Mouse, 10.0, 15.0, path),
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Move, PointerType::Mouse, 10.0, 296.0, path),
    );
    let session = c.drag.session().expect("a drag");
    let tick_scroll = |c: &mut Core<FakeEngine>| -> Vec<(NodeId, f32)> {
        c.drag_tick(session);
        c.commit()
            .expect("scroll command")
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::Command {
                    id,
                    command: Command::ScrollTo { y, animated, .. },
                } => {
                    assert!(!animated);
                    Some((*id, y.0))
                }
                _ => None,
            })
            .collect()
    };
    let scrolled = tick_scroll(&mut c);
    assert_eq!(scrolled.len(), 1, "{scrolled:?}");
    assert_eq!(
        scrolled[0].0, 10,
        "expected inner scroll view, got {scrolled:?}"
    );
    assert!(scrolled[0].1 > 0.0, "{scrolled:?}");

    // Once inner reaches its end, auto-scroll falls back to its outer ancestor.
    c.set_scroll_offset(10, point(px(0.0), px(700.0)), u32::MAX);
    let scrolled = tick_scroll(&mut c);
    assert_eq!(scrolled.len(), 1, "{scrolled:?}");
    assert_eq!(
        scrolled[0].0, 2,
        "expected outer scroll view fallback, got {scrolled:?}"
    );
    assert!(scrolled[0].1 > 0.0, "{scrolled:?}");
}

#[test]
fn auto_scroll_sorts_many_overlapping_scroll_views_without_panicking() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut next_id: NodeId = 2;
    let mut alloc = || {
        let id = next_id;
        next_id += 2;
        id
    };
    let abs_box = [
        ("position", Str("absolute")),
        ("top", Number(0.0)),
        ("left", Number(0.0)),
        ("width", Number(300.0)),
        ("height", Number(300.0)),
    ];

    // Build 30 overlapping scroll views mixing a nested chain and unrelated
    // siblings so the slice exceeds small-sort thresholds and violates strict
    // weak ordering under an `is_ancestor` comparator (causing driftsort to
    // panic before the depth-based fix).
    let mut parent = ROOT_ID;
    let mut deepest = ROOT_ID;
    let mut deepest_content = ROOT_ID;
    for i in 0..30 {
        // Interleave unrelated siblings into a deep nested chain so runs
        // contain both strictly ordered ancestors/descendants and incomparable
        // siblings.
        if i % 3 == 1 {
            let sibling = alloc();
            let sibling_content = alloc();
            add(&mut c, sibling, Tag::Scroll, ROOT_ID, &abs_box);
            add(
                &mut c,
                sibling_content,
                Tag::View,
                sibling,
                &[("height", Number(300.0))],
            );
            continue;
        }
        let scroller = alloc();
        let content = alloc();
        if parent == ROOT_ID {
            add(&mut c, scroller, Tag::Scroll, ROOT_ID, &abs_box);
        } else {
            add(
                &mut c,
                scroller,
                Tag::Scroll,
                parent,
                &[("height", Number(300.0))],
            );
        }
        add(
            &mut c,
            content,
            Tag::View,
            scroller,
            &[("height", Number(1000.0))],
        );
        parent = content;
        deepest = scroller;
        deepest_content = content;
    }

    let source = alloc();
    add(
        &mut c,
        source,
        Tag::View,
        deepest_content,
        &[("height", Number(30.0))],
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: source,
            prop: Prop::DragValue(Some(DragValue::default())),
        }],
    );
    c.commit();

    let path = &[source, deepest_content, deepest, ROOT_ID];
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, PointerType::Mouse, 10.0, 15.0, path),
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Move, PointerType::Mouse, 10.0, 296.0, path),
    );
    let session = c.drag.session().expect("a drag");
    c.drag_tick(session);
    let batch = c.commit().expect("scroll command");
    let scrolled: Vec<(NodeId, f32)> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Command {
                id,
                command: Command::ScrollTo { y, animated, .. },
            } => {
                assert!(!animated);
                Some((*id, y.0))
            }
            _ => None,
        })
        .collect();
    assert_eq!(scrolled.len(), 1, "{scrolled:?}");
    assert_eq!(
        scrolled[0].0, deepest,
        "expected deepest scroll view ({deepest}), got {scrolled:?}"
    );
    assert!(scrolled[0].1 > 0.0, "{scrolled:?}");
}

/// What a drag costs per frame on a dense page, against the 8.3 ms frame of
/// a 120 Hz display: a scroll view of `rows` destinations, each a row of
/// four views with a horizontal scroll view of its own, one drag held near
/// the bottom edge. A move resolves the destination under the pointer; a
/// tick also steps the scroll view (`drag.rs`). Run in release:
/// `cargo test -p nsh-core --release --lib per_frame_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn per_frame_cost_of_a_drag_on_a_dense_page() {
    use StyleValue::Number;
    let rows: u32 = 2000;
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    add(
        &mut c,
        4,
        Tag::Scroll,
        ROOT_ID,
        &[("height", Number(400.0))],
    );
    add(&mut c, 6, Tag::View, 4, &[]);
    let mut ops = vec![Op::SetProp {
        id: 2,
        prop: Prop::DragValue(Some(DragValue::new(1_u32))),
    }];
    let mut next = 8;
    let mut alloc = || {
        let id = next;
        next += 2;
        id
    };
    for row in 0..rows {
        let target = alloc();
        ops.push(Op::Create {
            id: target,
            tag: Tag::View,
        });
        ops.push(style_op(
            target,
            &[
                ("height", Number(40.0)),
                ("flexDirection", StyleValue::Str("row")),
            ],
        ));
        ops.push(Op::Insert {
            parent: 6,
            child: target,
            before: None,
        });
        ops.extend(listen(target, &DESTINATION));
        if row % 2 == 0 {
            ops.push(Op::SetProp {
                id: target,
                prop: Prop::CanDrop(Some(CanDrop::new(|_: &DragValue| true))),
            });
        }
        let strip = alloc();
        ops.push(Op::Create {
            id: strip,
            tag: Tag::Scroll,
        });
        ops.push(Op::SetProp {
            id: strip,
            prop: Prop::Horizontal(true),
        });
        ops.push(style_op(strip, &[("width", Number(200.0))]));
        ops.push(Op::Insert {
            parent: target,
            child: strip,
            before: None,
        });
        for _ in 0..3 {
            let cell = alloc();
            ops.push(Op::Create {
                id: cell,
                tag: Tag::View,
            });
            ops.push(style_op(
                cell,
                &[("width", Number(100.0)), ("height", Number(30.0))],
            ));
            ops.push(Op::Insert {
                parent: strip,
                child: cell,
                before: None,
            });
        }
    }
    apply(&mut c, ops);
    c.commit();
    let nodes = c.nodes.len();
    let at = |y: f32| {
        touch(
            TouchPhase::Move,
            PointerType::Mouse,
            300.0,
            y,
            &[2, ROOT_ID],
        )
    };
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(
            TouchPhase::Start,
            PointerType::Mouse,
            300.0,
            10.0,
            &[2, ROOT_ID],
        ),
    );
    c.component_event(ROOT_ID, EventKind::Touch, &at(100.0));
    let session = c.drag.session().expect("a drag");
    js_events(&mut c);
    let frames = 300;
    let mut moves = Vec::with_capacity(frames);
    let mut ticks = Vec::with_capacity(frames);
    for i in 0..frames {
        // Held 4 points above the scroll view's bottom edge, wiggling.
        let y = 436.0 - (i % 3) as f32;
        let started = std::time::Instant::now();
        c.component_event(ROOT_ID, EventKind::Touch, &at(y));
        moves.push(started.elapsed());
        let started = std::time::Instant::now();
        c.drag_tick(session);
        ticks.push(started.elapsed());
        c.commit();
        // The platform applies the scroll the tick sent.
        let offset = c.nodes[c.key(4).unwrap() as usize]
            .scroll
            .as_ref()
            .and_then(|s| s.target.map(|(_, to)| to));
        if let Some((x, y)) = offset {
            c.set_scroll_offset(4, point(px(x), px(y)), u32::MAX);
        }
        js_events(&mut c);
    }
    let stats = |name: &str, d: &mut Vec<std::time::Duration>| {
        d.sort();
        let us = |x: std::time::Duration| x.as_secs_f64() * 1e6;
        println!(
            "{name}: median {:.1} µs, p95 {:.1} µs, max {:.1} µs",
            us(d[d.len() / 2]),
            us(d[d.len() * 95 / 100]),
            us(d[d.len() - 1])
        );
    };
    println!(
        "{nodes} nodes, {rows} destinations, {} scroll views, {frames} frames",
        rows + 1
    );
    stats("move (resolve)", &mut moves);
    stats("tick (auto-scroll + resolve)", &mut ticks);
    let offset = c.nodes[c.key(4).unwrap() as usize]
        .scroll
        .as_ref()
        .unwrap()
        .offset;
    assert!(offset.1 > 0.0, "it scrolled: {offset:?}");
}

/// A list row dragged with no preview and scrolled out of the window
/// keeps its cell (as the focus does): `dragging` stays on the row being
/// dragged, not on the row another cell would show (#6704).
#[test]
fn a_list_row_dragged_out_of_the_window_keeps_its_cell() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(40.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 40.0);
    c.commit();
    let source = cell_showing(&c, 2, 3);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: source,
            prop: Prop::DragValue(Some(DragValue::new(3u32))),
        }],
    );
    c.commit();
    let at = |phase, y| touch(phase, PointerType::Mouse, 10.0, y, &[source, 2, ROOT_ID]);
    c.component_event(ROOT_ID, EventKind::Touch, &at(TouchPhase::Start, 130.0));
    c.component_event(ROOT_ID, EventKind::Touch, &at(TouchPhase::Move, 30.0));
    c.commit();
    assert_eq!(data(&c, source), ["dragging"]);

    // Scrolled far down: every other cell is bound to another row.
    c.set_scroll_offset(2, point(px(0.0), px(20_000.0)), u32::MAX);
    c.commit();
    render_binds(&mut c, &mut next_id, &mut cells, 40.0);
    c.commit();
    assert_eq!(cell_showing(&c, 2, 3), source, "the source's cell is kept");
    for &cell in &cells {
        if cell != source {
            assert!(
                data(&c, cell).is_empty(),
                "cell {cell}: {:?}",
                data(&c, cell)
            );
        }
    }
    assert_eq!(data(&c, source), ["dragging"]);

    // Once the drag ends, its cell is free to show another row.
    c.component_event(ROOT_ID, EventKind::Touch, &at(TouchPhase::End, 30.0));
    c.commit();
    assert!(data(&c, source).is_empty());
}
