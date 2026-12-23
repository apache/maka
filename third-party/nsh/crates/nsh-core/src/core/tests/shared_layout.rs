//! A shared element's content following its bounds by its layout
//! (`SharedResize::Layout`, `core/shared_layout.rs`).

use super::*;
use crate::{LayoutTransition, SharedResize, geometry::rect};

/// The frames of view `id` in `batch`, each with the layout animation it
/// runs with.
fn frames_of(batch: &MountBatch, id: NodeId) -> Vec<(Bounds<Points>, Option<LayoutTransition>)> {
    let mut current = None;
    let mut out = Vec::new();
    for item in &batch.items {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::Frame { id: v, frame } if *v == id => out.push((*frame, current)),
            _ => {}
        }
    }
    out
}

const MOVE: Option<LayoutTransition> = Some(super::shared::DEFAULT_SHARED_TRANSITION);

/// A view `id` styled `style`, in `parent`.
fn view_in(id: NodeId, parent: NodeId, style: &[(&str, StyleValue<'_>)]) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::View },
        style_op(id, style),
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

/// The keyed box of [`shared_scene`] (8, 20×20 at (0, 10) in the window)
/// goes, and view 10 (40×40, padding `padding`) comes into the second
/// cell, keyed `photo` with `props`, holding what `content` makes in it.
fn open(c: &mut Core<FakeEngine>, padding: f32, props: Vec<Prop>, content: Vec<Op>) -> MountBatch {
    use StyleValue::Number;
    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Release { id: 8 },
        Op::Create {
            id: 10,
            tag: Tag::View,
        },
        style_op(
            10,
            &[
                ("width", Number(40.0)),
                ("height", Number(40.0)),
                ("padding", Number(padding)),
            ],
        ),
    ];
    ops.extend(props.into_iter().map(|p| prop_op(10, p)));
    ops.push(prop_op(10, Prop::SharedElement(Some("photo".into()))));
    ops.extend(content);
    ops.push(Op::Insert {
        parent: 6,
        child: 10,
        before: None,
    });
    apply(c, ops);
    c.commit().unwrap()
}

#[test]
fn shared_content_follows_its_layout_by_default() {
    assert_eq!(SharedResize::default(), SharedResize::Layout);
}

#[test]
fn a_shared_elements_content_moves_from_its_layout_at_the_start() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = open(
        &mut c,
        5.0,
        Vec::new(),
        view_in(12, 10, &[("flex", Number(1.0))]),
    );
    // The element starts at its pair's 20×20, where its padding leaves its
    // content 10×10, and both move in the same animation, on its curve.
    assert_eq!(
        frames_of(&batch, 10),
        vec![
            (rect(-50.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 30.0, 40.0, 40.0), MOVE)
        ]
    );
    assert_eq!(
        frames_of(&batch, 12),
        vec![
            (rect(5.0, 5.0, 10.0, 10.0), None),
            (rect(5.0, 5.0, 30.0, 30.0), MOVE)
        ]
    );
    // Nothing is clipped or scaled: the content is laid out at both ends.
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::FrameContent { .. }))
    );
    // The layout at the start is a copy's: the views keep their own.
    assert_eq!(c.measure(12).unwrap().frame, rect(5.0, 5.0, 30.0, 30.0));
}

#[test]
fn a_shared_text_keeps_its_size_and_moves_by_its_aligned_edge() {
    use StyleValue::Str;
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = open(
        &mut c,
        0.0,
        Vec::new(),
        vec![
            Op::Create {
                id: 12,
                tag: Tag::Text,
            },
            style_op(
                12,
                &[("textAlign", Str("center")), ("alignSelf", Str("stretch"))],
            ),
            Op::CreateText {
                id: 13,
                text: "abcd".into(),
            },
            Op::Insert {
                parent: 12,
                child: 13,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: 12,
                before: None,
            },
        ],
    );
    // At its end it is 40 wide, one line. At the 20 wide start it would
    // wrap: it keeps its own size there instead, centered where its box is.
    assert_eq!(
        frames_of(&batch, 12),
        vec![
            (rect(-10.0, 0.0, 40.0, 16.0), None),
            (rect(0.0, 0.0, 40.0, 16.0), MOVE)
        ]
    );
}

#[test]
fn a_shared_element_moves_its_corners_from_its_pairs() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(
        &mut c,
        vec![style_op(
            8,
            &[
                ("width", Number(20.0)),
                ("height", Number(20.0)),
                ("borderRadius", Number(8.0)),
            ],
        )],
    );
    c.commit().unwrap();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(
                10,
                &[
                    ("width", Number(40.0)),
                    ("height", Number(40.0)),
                    ("borderRadius", Number(16.0)),
                ],
            ),
            prop_op(10, Prop::SharedElement(Some("photo".into()))),
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let styles: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::ViewStyle { id: 10, style } => Some(style.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    assert_eq!(styles[0].border_radius, px(8.0));
    assert!(styles[0].transition.is_none());
    assert_eq!(styles[1].border_radius, px(16.0));
    // Only the corners move: it does not fade, as a `sharedBounds` does.
    assert_eq!(styles[0].opacity, 1.0);
    let t = styles[1].transition.expect("a style transition");
    assert!(t.properties.has(crate::TransitionProps::SHAPE));
    assert!(!t.properties.has(crate::TransitionProps::OPACITY));
}

#[test]
fn a_shared_element_with_its_pairs_corners_sends_no_style() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = open(&mut c, 0.0, Vec::new(), Vec::new());
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::ViewStyle { id: 10, .. }))
    );
}

#[test]
fn the_old_view_of_shared_bounds_moves_its_content_to_the_new_size() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(&mut c, {
        let mut ops = vec![
            style_op(
                8,
                &[
                    ("width", Number(20.0)),
                    ("height", Number(20.0)),
                    ("padding", Number(2.0)),
                ],
            ),
            prop_op(8, Prop::SharedElement(None)),
            prop_op(8, Prop::SharedBounds(Some("card".into()))),
        ];
        ops.extend(view_in(9, 8, &[("flex", Number(1.0))]));
        ops
    });
    c.commit().unwrap();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Release { id: 9 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
            prop_op(10, Prop::SharedBounds(Some("card".into()))),
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // Its content goes from its own 16×16 to its layout at 40×40 as it
    // fades: in the fading move, before the old view is taken out.
    let at = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::Remove { id: 8 }))
        .expect("the old view is removed");
    let moved = batch.items[..at]
        .iter()
        .rposition(|m| matches!(m, MountItem::Frame { id: 9, .. }))
        .expect("its content moves");
    assert!(matches!(
        batch.items[moved],
        MountItem::Frame { frame, .. } if frame == rect(2.0, 2.0, 36.0, 36.0)
    ));
    let fade = batch.items[..moved]
        .iter()
        .rev()
        .find_map(|m| match m {
            MountItem::LayoutAnimation(a) => Some(*a),
            _ => None,
        })
        .unwrap();
    assert!(fade.update.is_some() && fade.delete.is_some());
    // Its view and its content's are deleted once the move settles.
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Delete { id: 8 | 9 }))
    );
}

#[test]
fn a_shared_element_in_a_moving_one_starts_where_its_pair_was_in_it() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(&mut c, {
        let mut ops = vec![
            style_op(
                8,
                &[
                    ("width", Number(20.0)),
                    ("height", Number(20.0)),
                    ("padding", Number(2.0)),
                ],
            ),
            prop_op(8, Prop::SharedElement(None)),
            prop_op(8, Prop::SharedBounds(Some("card".into()))),
        ];
        ops.extend(view_in(9, 8, &[("flex", Number(1.0))]));
        ops.push(prop_op(9, Prop::SharedElement(Some("photo".into()))));
        ops
    });
    c.commit().unwrap();
    // The photo comes before its card in the commit: the card is paired
    // first all the same.
    let ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Release { id: 8 },
        Op::Release { id: 9 },
        Op::Create {
            id: 11,
            tag: Tag::View,
        },
        style_op(11, &[("flex", Number(1.0))]),
        prop_op(11, Prop::SharedElement(Some("photo".into()))),
        Op::Create {
            id: 10,
            tag: Tag::View,
        },
        style_op(
            10,
            &[
                ("width", Number(40.0)),
                ("height", Number(40.0)),
                ("padding", Number(4.0)),
            ],
        ),
        prop_op(10, Prop::SharedBounds(Some("card".into()))),
        Op::Insert {
            parent: 10,
            child: 11,
            before: None,
        },
        // Over the photo: a caption.
        Op::Create {
            id: 12,
            tag: Tag::View,
        },
        style_op(
            12,
            &[
                ("position", StyleValue::Str("absolute")),
                ("left", Number(0.0)),
                ("bottom", Number(0.0)),
                ("width", Number(10.0)),
                ("height", Number(4.0)),
            ],
        ),
        Op::Insert {
            parent: 10,
            child: 12,
            before: None,
        },
        Op::Insert {
            parent: 6,
            child: 10,
            before: None,
        },
    ];
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // The photo moves within the card, which goes above its siblings: it
    // keeps its place under the caption (inserted once, not restacked).
    let inserts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match *m {
            MountItem::Insert {
                parent,
                child: 11,
                before,
            } => Some((parent, before)),
            _ => None,
        })
        .collect();
    assert_eq!(inserts, vec![(10, None)]);
    // The card starts at the old one's (0, 10) in the window; the photo
    // showed 2 in from it, and starts there in the card as it starts, not
    // as it ends (50, 30): both moves add up to the photo's own.
    assert_eq!(
        frames_of(&batch, 10),
        vec![
            (rect(-50.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 30.0, 40.0, 40.0), MOVE)
        ]
    );
    // It moves on its own: the card's content leaves it out.
    assert_eq!(
        frames_of(&batch, 11),
        vec![
            (rect(2.0, 2.0, 16.0, 16.0), None),
            (rect(4.0, 4.0, 32.0, 32.0), MOVE)
        ]
    );
}

#[test]
fn reduced_motion_places_a_shared_elements_content_at_once() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        reduce_motion: true,
        ..Default::default()
    });
    let batch = open(
        &mut c,
        5.0,
        Vec::new(),
        view_in(12, 10, &[("flex", Number(1.0))]),
    );
    assert_eq!(
        frames_of(&batch, 12),
        vec![(rect(5.0, 5.0, 30.0, 30.0), None)]
    );
}

#[test]
fn a_tiny_start_lays_the_content_out_as_its_styles_say() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(
        &mut c,
        vec![style_op(
            8,
            &[("width", Number(0.0)), ("height", Number(0.0))],
        )],
    );
    c.commit().unwrap();
    // Laid out at 0×0, so it pairs with nothing (it does not show)...
    let _ = open(&mut c, 5.0, Vec::new(), Vec::new());
    // ...but a 1×1 start keeps the content's minimum: it overflows.
    let mut c = core();
    shared_scene(&mut c);
    apply(
        &mut c,
        vec![style_op(
            8,
            &[("width", Number(1.0)), ("height", Number(1.0))],
        )],
    );
    c.commit().unwrap();
    let batch = open(
        &mut c,
        5.0,
        Vec::new(),
        view_in(12, 10, &[("flex", Number(1.0)), ("minWidth", Number(8.0))]),
    );
    let frames = frames_of(&batch, 12);
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert_eq!(frames[0].0.size.width, px(8.0));
    assert_eq!(frames[1], (rect(5.0, 5.0, 30.0, 30.0), MOVE));
}

/// `cargo test --release -p nsh-core --lib bench_shared_pairing -- --ignored --nocapture`:
/// the commit that opens a shared element holding 200 views (100 rows,
/// each with a text), its pair taken out in the same commit, in each
/// `sharedResize` mode, and the same commit with no key (nothing pairs).
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_shared_pairing() {
    use std::time::Instant;

    use StyleValue::Number;
    let content = || {
        let mut ops = Vec::new();
        for i in 0..100u32 {
            let (row, text, run) = (100 + i * 3, 101 + i * 3, 102 + i * 3);
            ops.extend(view_in(row, 10, &[("height", Number(12.0))]));
            ops.extend([
                Op::Create {
                    id: text,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: run,
                    text: "a row".into(),
                },
                Op::Insert {
                    parent: text,
                    child: run,
                    before: None,
                },
                Op::Insert {
                    parent: row,
                    child: text,
                    before: None,
                },
            ]);
        }
        ops
    };
    println!("mode     | median ms / mean ms | mount items | frames");
    for mode in [
        None,
        Some(SharedResize::Layout),
        Some(SharedResize::Clip),
        Some(SharedResize::Scale),
    ] {
        let runs = 60;
        let (mut times, mut items, mut frames) = (Vec::with_capacity(runs), 0, 0);
        for _ in 0..runs {
            let mut c = core();
            shared_scene(&mut c);
            c.commit().unwrap();
            let mut ops = vec![
                Op::Remove {
                    parent: 4,
                    child: 8,
                },
                Op::Release { id: 8 },
                Op::Create {
                    id: 10,
                    tag: Tag::View,
                },
                style_op(
                    10,
                    &[
                        ("width", Number(40.0)),
                        ("height", Number(40.0)),
                        ("padding", Number(2.0)),
                    ],
                ),
            ];
            if let Some(mode) = mode {
                ops.push(prop_op(10, Prop::SharedResize(mode)));
                ops.push(prop_op(10, Prop::SharedElement(Some("photo".into()))));
            }
            ops.extend(content());
            ops.push(Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            });
            let start = Instant::now();
            apply(&mut c, ops);
            let batch = c.commit().unwrap();
            times.push(start.elapsed());
            items += batch.items.len();
            frames += batch
                .items
                .iter()
                .filter(|m| matches!(m, MountItem::Frame { .. }))
                .count();
        }
        let ms = |d: &std::time::Duration| d.as_secs_f64() * 1000.0;
        let mean = times.iter().map(ms).sum::<f64>() / runs as f64;
        times.sort();
        let median = ms(&times[runs / 2]);
        let name = mode.map_or("no key".to_string(), |m| format!("{m:?}"));
        println!(
            "{name:<8} | {median:>8.3} / {mean:>8.3} | {:>11} | {:>6}",
            items / runs,
            frames / runs
        );
    }
}

/// The gallery's shared scope card with a photo of the first row open: a
/// stage (4) over two rows of photos (6, 8). The open photo (`moon`, 10)
/// goes back into the first row (slot 20) while one of the second row
/// (`liftoff`, 34) opens in the stage, in one commit. Each move lifts the
/// view it is in under the card: the stage, and the first row, which the
/// opening photo crosses. The opening one comes to the front: the row
/// going under it does not cover it.
#[test]
fn two_shared_moves_in_one_commit_put_the_opening_one_in_front() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (2, 1, vec![("padding", Number(14.0)), ("gap", Number(12.0))]),
        (4, 2, vec![("height", Number(160.0))]),
        (
            6,
            2,
            vec![("flexDirection", Str("row")), ("height", Number(60.0))],
        ),
        (
            8,
            2,
            vec![("flexDirection", Str("row")), ("height", Number(60.0))],
        ),
        (20, 6, vec![("flex", Number(1.0))]),
        (30, 8, vec![("flex", Number(1.0))]),
        (32, 8, vec![("flex", Number(1.0))]),
        (34, 32, vec![("flex", Number(1.0))]),
        (10, 4, vec![("flex", Number(1.0))]),
    ] {
        ops.extend(view_in(id, parent, &style));
    }
    ops.push(prop_op(10, Prop::SharedElement(Some("moon".into()))));
    ops.push(prop_op(34, Prop::SharedElement(Some("liftoff".into()))));
    apply(&mut c, ops);
    play_native(&mut tree, &c.commit().unwrap());
    assert_eq!(tree[&2], vec![4, 6, 8]);

    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 10,
        },
        Op::Release { id: 10 },
        Op::Remove {
            parent: 32,
            child: 34,
        },
        Op::Release { id: 34 },
    ];
    ops.extend(view_in(12, 4, &[("flex", Number(1.0))]));
    ops.push(prop_op(12, Prop::SharedElement(Some("liftoff".into()))));
    ops.extend(view_in(36, 20, &[("flex", Number(1.0))]));
    ops.push(prop_op(36, Prop::SharedElement(Some("moon".into()))));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play_native(&mut tree, &batch);
    for id in [12, 36] {
        assert!(
            animated_frames(&batch)
                .iter()
                .any(|&(v, t)| v == id && t.is_some()),
            "{id} moves: {:?}",
            batch.items
        );
    }
    let at = |v: NodeId| tree[&2].iter().position(|&k| k == v).unwrap();
    assert!(
        at(4) > at(6) && at(6) > at(8),
        "the stage over the first row, over the second: {:?} {:?}",
        tree[&2],
        batch.items
    );
    let z = |v: NodeId| c.nodes[c.key(v).unwrap() as usize].z_index;
    assert!(z(4) > z(6), "{} {}", z(4), z(6));
}

/// The keyed box of [`shared_scene`] (8) as a `sharedBounds` card: 20×20,
/// padding 2, holding view 9 (`flex: 1`).
fn bounds_card(c: &mut Core<FakeEngine>) {
    use StyleValue::Number;
    shared_scene(c);
    apply(c, {
        let mut ops = vec![
            style_op(
                8,
                &[
                    ("width", Number(20.0)),
                    ("height", Number(20.0)),
                    ("padding", Number(2.0)),
                ],
            ),
            prop_op(8, Prop::SharedElement(None)),
            prop_op(8, Prop::SharedBounds(Some("card".into()))),
        ];
        ops.extend(view_in(9, 8, &[("flex", Number(1.0))]));
        ops
    });
    c.commit().unwrap();
}

/// A new `sharedBounds` card (10, 40×40) in the second cell.
fn new_card() -> Vec<Op> {
    use StyleValue::Number;
    vec![
        Op::Create {
            id: 10,
            tag: Tag::View,
        },
        style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
        prop_op(10, Prop::SharedBounds(Some("card".into()))),
        Op::Insert {
            parent: 6,
            child: 10,
            before: None,
        },
    ]
}

/// The last frame `batch` gives view `id`.
fn last_frame(batch: &MountBatch, id: NodeId) -> Option<Bounds<Points>> {
    frames_of(batch, id).last().map(|&(f, _)| f)
}

#[test]
fn an_old_shared_bounds_view_with_no_pair_frees_its_copy() {
    let mut c = core();
    bounds_card(&mut c);
    let nodes = c.layout.node_count();
    // Taken out, its layout is copied: its own node and its view's.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 4,
            child: 8,
        }],
    );
    assert_eq!(c.layout.node_count(), nodes + 2);
    // With no pair, the copy goes with the commit.
    apply(&mut c, vec![Op::Release { id: 8 }, Op::Release { id: 9 }]);
    c.commit().unwrap();
    assert_eq!(c.layout.node_count(), nodes - 2);
}

/// JS takes a card out, then a shared element out of it: that one was
/// noted with the card, where it showed, and is not noted again where it
/// is in the card.
#[test]
fn a_shared_element_taken_out_of_a_view_taken_out_is_noted_once() {
    let mut c = core();
    bounds_card(&mut c);
    apply(
        &mut c,
        vec![prop_op(9, Prop::SharedElement(Some("photo".into())))],
    );
    c.commit();
    let noted = c.shared.noted_leaving;
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Remove {
                parent: 8,
                child: 9,
            },
        ],
    );
    // The card and the photo in it.
    assert_eq!(c.shared.noted_leaving - noted, 2);
    apply(&mut c, vec![Op::Release { id: 8 }, Op::Release { id: 9 }]);
    c.commit().unwrap();
}

#[test]
fn an_old_shared_bounds_view_released_after_its_content_moves_it_all_the_same() {
    let mut c = core();
    bounds_card(&mut c);
    let nodes = c.layout.node_count();
    // Its view goes before it does.
    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Release { id: 9 },
        Op::Release { id: 8 },
    ];
    ops.extend(new_card());
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // From its own 16×16 to its layout at 40×40, as it fades.
    assert_eq!(last_frame(&batch, 9), Some(rect(2.0, 2.0, 36.0, 36.0)));
    // Its copy is gone: one node more, the new card's.
    assert_eq!(c.layout.node_count(), nodes - 2 + 1);
}

#[test]
fn a_view_moved_out_of_an_old_shared_bounds_view_stays_where_it_goes() {
    use StyleValue::Number;
    let mut c = core();
    bounds_card(&mut c);
    // The new card takes the old one's view (9) in the same commit.
    let ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Create {
            id: 10,
            tag: Tag::View,
        },
        style_op(
            10,
            &[
                ("width", Number(40.0)),
                ("height", Number(40.0)),
                ("padding", Number(4.0)),
            ],
        ),
        prop_op(10, Prop::SharedBounds(Some("card".into()))),
        Op::Insert {
            parent: 10,
            child: 9,
            before: None,
        },
        Op::Insert {
            parent: 6,
            child: 10,
            before: None,
        },
        Op::Release { id: 8 },
    ];
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // It moves with the new card's layout and ends where that puts it, not
    // where the old card's would have.
    let own = c.measure(9).unwrap().frame;
    assert_eq!(own, rect(4.0, 4.0, 32.0, 32.0));
    assert_eq!(last_frame(&batch, 9), Some(own));
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Delete { id: 9 }))
    );
}

#[test]
fn a_scroll_view_in_a_shared_element_moves_whole() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let mut content = vec![
        Op::Create {
            id: 12,
            tag: Tag::Scroll,
        },
        style_op(12, &[("flex", Number(1.0))]),
        Op::Insert {
            parent: 10,
            child: 12,
            before: None,
        },
    ];
    content.extend(view_in(13, 12, &[("height", Number(100.0))]));
    let batch = open(&mut c, 0.0, Vec::new(), content);
    // The scroll view moves from its layout at 20×20 to its own.
    assert_eq!(
        frames_of(&batch, 12),
        vec![
            (rect(0.0, 0.0, 20.0, 20.0), None),
            (rect(0.0, 0.0, 40.0, 40.0), MOVE)
        ]
    );
    // What it scrolls keeps its layout: it is not laid out again.
    assert!(frames_of(&batch, 13).iter().all(|&(_, a)| a.is_none()));
    assert_eq!(c.measure(13).unwrap().frame, rect(0.0, 0.0, 40.0, 100.0));
}

#[test]
fn pairing_keeps_no_typesetting_past_its_commit() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let mut content = Vec::new();
    for i in 0..4u32 {
        let (text, run) = (20 + i * 2, 21 + i * 2);
        content.extend([
            Op::Create {
                id: text,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: run,
                text: "the same words, laid out at both ends".into(),
            },
            Op::Insert {
                parent: text,
                child: run,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: text,
                before: None,
            },
        ]);
    }
    // The texts take the element's width: their copies are typeset again
    // at the start's.
    let batch = open(&mut c, 0.0, Vec::new(), content);
    assert_eq!(frames_of(&batch, 22).len(), 2);
    assert_eq!(c.measure_cache.shared.len(), 0);
}

/// A list (2) of 100 cards, each 40 high, a view with a title and a line
/// of text in it: card `i` is view `100 + i * 6`, keyed `card-i` by
/// `sharedBounds` if `keyed`, laid out.
fn bench_cards(keyed: bool) -> Core<FakeEngine> {
    use StyleValue::Number;
    let mut c = core();
    let mut ops = view_in(2, 1, &[("padding", Number(4.0))]);
    for i in 0..100u32 {
        let card = 100 + i * 6;
        ops.extend(view_in(card, 2, &[("height", Number(40.0))]));
        if keyed {
            ops.push(prop_op(
                card,
                Prop::SharedBounds(Some(format!("card-{i}").into())),
            ));
        }
        ops.extend(view_in(card + 1, card, &[("flex", Number(1.0))]));
        for (text, run, words) in [
            (card + 2, card + 3, "A title"),
            (card + 4, card + 5, "a line of text under it"),
        ] {
            ops.extend([
                Op::Create {
                    id: text,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: run,
                    text: words.into(),
                },
                Op::Insert {
                    parent: text,
                    child: run,
                    before: None,
                },
                Op::Insert {
                    parent: card + 1,
                    child: text,
                    before: None,
                },
            ]);
        }
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    c
}

/// Times applying and committing `ops` on [`bench_cards`], 60 runs, with
/// and without keys, and prints the median, the mean and the layout nodes
/// left.
fn bench_cards_with(ops: impl Fn() -> Vec<Op>) {
    use std::time::Instant;

    let runs = 60;
    println!("cards | median ms / mean ms | layout nodes after");
    for keyed in [false, true] {
        let mut times = Vec::with_capacity(runs);
        let mut nodes = 0;
        for _ in 0..runs {
            let mut c = bench_cards(keyed);
            let ops = ops();
            let start = Instant::now();
            apply(&mut c, ops);
            c.commit().unwrap();
            times.push(start.elapsed());
            nodes = c.layout.node_count();
        }
        let ms = |d: &std::time::Duration| d.as_secs_f64() * 1000.0;
        let mean = times.iter().map(ms).sum::<f64>() / runs as f64;
        times.sort();
        let median = ms(&times[runs / 2]);
        let name = if keyed { "sharedBounds" } else { "no key" };
        println!("{name:<12} | {median:>8.3} / {mean:>8.3} | {nodes}");
    }
}

/// 100 `sharedBounds` cards ([`bench_cards`]) taken out and released with
/// no pair: what their layouts cost.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_unpaired_shared_bounds() {
    bench_cards_with(|| {
        let mut ops = Vec::new();
        for i in 0..100u32 {
            let card = 100 + i * 6;
            ops.push(Op::Remove {
                parent: 2,
                child: card,
            });
            ops.extend((0..6).map(|n| Op::Release { id: card + n }));
        }
        ops
    });
}

/// 100 `sharedBounds` cards ([`bench_cards`]) put in the other order by
/// keyed moves: each is taken out and placed again.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_keyed_reorder_shared_bounds() {
    bench_cards_with(|| {
        (0..100u32)
            .rev()
            .map(|i| Op::Insert {
                parent: 2,
                child: 100 + i * 6,
                before: None,
            })
            .collect()
    });
}

#[test]
fn a_view_kept_out_of_a_released_shared_bounds_view_lays_out_where_it_goes() {
    use StyleValue::Number;
    let mut c = core();
    bounds_card(&mut c);
    let nodes = c.layout.node_count();
    // The card goes before the view the app keeps of it, which comes into
    // the second cell, sized there.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            style_op(9, &[("height", Number(10.0))]),
            Op::Insert {
                parent: 6,
                child: 9,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(c.measure(9).unwrap().frame, rect(0.0, 30.0, 50.0, 10.0));
    assert_eq!(last_frame(&batch, 9), Some(rect(0.0, 30.0, 50.0, 10.0)));
    assert_eq!(c.layout.node_count(), nodes - 1);
}

#[test]
fn an_old_shared_bounds_view_placed_again_lays_out_without_its_released_views() {
    use StyleValue::Number;
    let mut c = core();
    bounds_card(&mut c);
    let nodes = c.layout.node_count();
    // Its view is released while it is out, and the app puts it back.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 9 },
        ],
    );
    apply(&mut c, view_in(11, 8, &[("height", Number(5.0))]));
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 4,
            child: 8,
            before: None,
        }],
    );
    c.commit().unwrap();
    // Only the view it has now is in its layout, and its copy is gone.
    assert_eq!(c.measure(11).unwrap().frame, rect(2.0, 2.0, 16.0, 5.0));
    assert_eq!(c.layout.node_count(), nodes);
}

#[test]
fn an_old_shared_bounds_view_given_a_view_and_released_moves_its_content() {
    let mut c = core();
    bounds_card(&mut c);
    // Out of the tree, it loses its view, gets one it loses again, and
    // goes, as its pair comes in.
    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Release { id: 9 },
    ];
    ops.extend(new_card());
    ops.extend([
        Op::Create {
            id: 11,
            tag: Tag::View,
        },
        Op::Insert {
            parent: 8,
            child: 11,
            before: None,
        },
        Op::Release { id: 11 },
        Op::Release { id: 8 },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // What it held when it went moves with its layout at 40×40.
    assert_eq!(last_frame(&batch, 9), Some(rect(2.0, 2.0, 36.0, 36.0)));
    assert!(frames_of(&batch, 11).is_empty());
}

#[test]
fn a_shared_bounds_view_a_reorder_puts_back_lays_out_the_views_it_has() {
    use StyleValue::Number;
    let mut c = core();
    // Enough rows for a reorder to go through its batch.
    let mut ops = view_in(2, 1, &[]);
    for i in 0..40u32 {
        ops.extend(view_in(100 + i, 2, &[("height", Number(20.0))]));
    }
    ops.push(prop_op(100, Prop::SharedBounds(Some("card".into()))));
    ops.extend(view_in(200, 100, &[("height", Number(10.0))]));
    ops.extend(view_in(201, 100, &[("height", Number(5.0))]));
    apply(&mut c, ops);
    c.commit().unwrap();
    assert_eq!(c.measure(201).unwrap().frame.origin.y.0, 10.0);
    // The card goes and loses its first view, and the reorder puts the
    // rows back the other way round, the card among them.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 100,
            },
            Op::Release { id: 200 },
        ],
    );
    let ids: Vec<NodeId> = (100..140u32).rev().collect();
    let keep = c
        .begin_reorder_batch(2, &ids, None)
        .expect("a reorder batch");
    let mut before = None;
    for &child in ids.iter().rev() {
        if !keep.contains(&child) {
            c.insert_in_reorder_batch(2, child, before).unwrap();
        }
        before = Some(child);
    }
    c.end_reorder_batch();
    c.commit().unwrap();
    // Its layout is that of the view it has, now and after.
    assert_eq!(c.measure(201).unwrap().frame.origin.y.0, 0.0);
    assert!(c.commit().is_none());
    assert_eq!(c.measure(201).unwrap().frame.origin.y.0, 0.0);
}

/// [`bounds_card`], in view 20 in the first cell.
fn wrapped_card(c: &mut Core<FakeEngine>) {
    bounds_card(c);
    apply(
        c,
        vec![
            Op::Create {
                id: 20,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 4,
                child: 20,
                before: None,
            },
            Op::Insert {
                parent: 20,
                child: 8,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
}

/// View 20 of [`wrapped_card`] is taken out, the views of `releases` go in
/// that order, and the new card comes in.
fn wrapped_card_goes(c: &mut Core<FakeEngine>, releases: [NodeId; 3]) -> MountBatch {
    let mut ops = vec![Op::Remove {
        parent: 4,
        child: 20,
    }];
    ops.extend(releases.map(|id| Op::Release { id }));
    ops.extend(new_card());
    apply(c, ops);
    c.commit().unwrap()
}

#[test]
fn a_shared_bounds_view_in_one_taken_out_moves_its_content_when_it_goes_first() {
    let mut c = core();
    wrapped_card(&mut c);
    let batch = wrapped_card_goes(&mut c, [20, 8, 9]);
    assert_eq!(last_frame(&batch, 9), Some(rect(2.0, 2.0, 36.0, 36.0)));
}

#[test]
fn a_shared_bounds_view_in_one_taken_out_moves_its_content_when_its_views_go_first() {
    let mut c = core();
    wrapped_card(&mut c);
    let batch = wrapped_card_goes(&mut c, [9, 8, 20]);
    assert_eq!(last_frame(&batch, 9), Some(rect(2.0, 2.0, 36.0, 36.0)));
}

#[test]
fn a_scroll_view_in_an_old_shared_bounds_view_moves_whole() {
    use StyleValue::Number;
    let mut c = core();
    bounds_card(&mut c);
    // A scroll view fills the card's view, with a long view in it.
    let mut ops = vec![
        Op::Create {
            id: 12,
            tag: Tag::Scroll,
        },
        style_op(12, &[("flex", Number(1.0))]),
        Op::Insert {
            parent: 9,
            child: 12,
            before: None,
        },
    ];
    ops.extend(view_in(13, 12, &[("height", Number(100.0))]));
    apply(&mut c, ops);
    c.commit().unwrap();
    let nodes = c.layout.node_count();
    // Taken out, the card copies its layout down to the scroll view, not
    // what that scrolls.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 4,
            child: 8,
        }],
    );
    assert_eq!(c.layout.node_count(), nodes + 3);
    let mut ops: Vec<Op> = [8, 9, 12, 13].map(|id| Op::Release { id }).into();
    ops.extend(new_card());
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // The scroll view moves to its layout at 40×40; what it scrolls keeps
    // its own.
    assert_eq!(last_frame(&batch, 12), Some(rect(0.0, 0.0, 36.0, 36.0)));
    assert!(frames_of(&batch, 13).is_empty());
}
