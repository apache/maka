//! `sharedBounds` crossfades: when both ends fill their bounds with an
//! opaque background, what is behind them never comes through while they
//! crossfade; otherwise both fade.

use super::*;
use crate::transition::Live;

/// The gallery's shared bounds card, its cards filled with `fill`: a box
/// (2) holding two rows of album cards (`row(4, ..)`, `row(6, ..)`), each
/// card keyed `card-N` and holding a label.
fn album_row(id: NodeId, cards: [(NodeId, u32); 2], fill: StyleValue<'static>) -> Vec<Op> {
    use StyleValue::{Number, Str};
    let mut ops = vec![
        Op::Create { id, tag: Tag::View },
        style_op(id, &[("flexDirection", Str("row")), ("gap", Number(8.0))]),
    ];
    for (card, n) in cards {
        ops.extend([
            Op::Create {
                id: card,
                tag: Tag::View,
            },
            style_op(
                card,
                &[
                    ("height", Number(72.0)),
                    ("flexGrow", Number(1.0)),
                    ("flexBasis", Number(0.0)),
                    ("borderRadius", Number(18.0)),
                    ("backgroundColor", fill),
                ],
            ),
            Op::SetProp {
                id: card,
                prop: Prop::SharedBounds(Some(format!("card-{n}").into())),
            },
            Op::Create {
                id: card + 1,
                tag: Tag::View,
            },
            style_op(card + 1, &[("height", Number(16.0))]),
            Op::Insert {
                parent: card,
                child: card + 1,
                before: None,
            },
            Op::Insert {
                parent: id,
                child: card,
                before: None,
            },
        ]);
    }
    ops.push(Op::Insert {
        parent: 2,
        child: id,
        before: None,
    });
    ops
}

fn album_box(c: &mut Core<FakeEngine>, fill: StyleValue<'static>) -> MountBatch {
    use StyleValue::Number;
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(
            2,
            &[
                ("width", Number(324.0)),
                ("height", Number(232.0)),
                ("gap", Number(8.0)),
            ],
        ),
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
    ];
    ops.extend(album_row(4, [(10, 1), (12, 2)], fill));
    ops.extend(album_row(6, [(14, 3), (16, 4)], fill));
    apply(c, ops);
    c.commit().unwrap()
}

/// Opens card `n` (`card`, in `row`): both rows go and the detail (20)
/// comes in the box.
fn open_detail(c: &mut Core<FakeEngine>, n: u32, fill: StyleValue<'static>) -> MountBatch {
    use StyleValue::Number;
    let mut ops = vec![
        Op::Remove {
            parent: 2,
            child: 4,
        },
        Op::Remove {
            parent: 2,
            child: 6,
        },
    ];
    for id in [4, 10, 11, 12, 13, 6, 14, 15, 16, 17] {
        ops.push(Op::Release { id });
    }
    ops.extend([
        Op::Create {
            id: 20,
            tag: Tag::View,
        },
        style_op(
            20,
            &[
                ("flex", Number(1.0)),
                ("borderRadius", Number(6.0)),
                ("backgroundColor", fill),
            ],
        ),
        Op::SetProp {
            id: 20,
            prop: Prop::SharedBounds(Some(format!("card-{n}").into())),
        },
        Op::Create {
            id: 21,
            tag: Tag::View,
        },
        style_op(21, &[("height", Number(27.0))]),
        Op::Insert {
            parent: 20,
            child: 21,
            before: None,
        },
        Op::Insert {
            parent: 2,
            child: 20,
            before: None,
        },
    ]);
    apply(c, ops);
    c.commit().unwrap()
}

/// The views of a few batches as a desktop backend animates them (the
/// `Live` its views run): styles, style transitions and removals faded
/// out by the batch's layout animation.
#[derive(Default)]
struct Desktop {
    views: rustc_hash::FxHashMap<NodeId, (Box<crate::ViewStyle>, Live, Bounds<Points>)>,
}

impl Desktop {
    fn play(&mut self, batch: &MountBatch) {
        let mut current = crate::LayoutAnimation::default();
        for item in &batch.items {
            match item {
                MountItem::LayoutAnimation(a) => current = *a,
                MountItem::ViewStyle { id, style } => {
                    let mut style = style.clone();
                    let view = self
                        .views
                        .entry(*id)
                        .or_insert_with(|| (style.clone(), Live::default(), Bounds::default()));
                    if let Some(restyle) = crate::transition::restyle(&view.0, &mut style, false) {
                        view.1.restyle(restyle);
                    }
                    view.0 = style;
                }
                MountItem::Remove { id } => {
                    if let (Some(t), Some(view)) = (current.delete, self.views.get_mut(id)) {
                        view.1.disappear(t);
                    }
                }
                _ => {}
            }
        }
    }

    /// The opacity `id` draws with at `now` (ms since the batch).
    fn opacity(&mut self, id: NodeId, now: f64) -> f32 {
        let (style, live, frame) = self.views.get_mut(&id).expect("a view");
        live.step(now, frame, style);
        style.opacity * live.opacity()
    }

    /// How much of what is behind two views drawn one over the other
    /// shows through at `now`.
    fn through(&mut self, a: NodeId, b: NodeId, now: f64) -> f32 {
        (1.0 - self.opacity(a, now)) * (1.0 - self.opacity(b, now))
    }
}

/// Plays `batch` on the native views, which views fading out stay in.
fn play(tree: &mut rustc_hash::FxHashMap<NodeId, Vec<NodeId>>, batch: &MountBatch) {
    play_fading(tree, batch);
}

const OPAQUE: StyleValue<'static> = StyleValue::Str("#3366ff");

#[test]
fn opaque_shared_bounds_ends_never_let_the_back_through() {
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut desktop = Desktop::default();
    let batch = album_box(&mut c, OPAQUE);
    play(&mut tree, &batch);
    desktop.play(&batch);

    let batch = open_detail(&mut c, 3, OPAQUE);
    play(&mut tree, &batch);
    desktop.play(&batch);
    // The old card is drawn over the detail, which shows at once beneath
    // it from the card's corners to its own.
    assert_eq!(tree[&2], vec![20, 14], "{:?}", batch.items);
    let styles: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::ViewStyle { id: 20, style } => Some(style.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    assert_eq!(styles[0].opacity, 1.0);
    assert_eq!(styles[0].border_radius, px(18.0));
    let t = styles[1].transition.expect("a corner transition");
    assert!(t.properties.has(crate::TransitionProps::SHAPE));
    assert!(!t.properties.has(crate::TransitionProps::OPACITY));
    assert_eq!(styles[1].border_radius, px(6.0));
    // Through the move (300 ms): the old card dissolves into the detail,
    // and nothing behind the pair shows.
    let run = f64::from(super::shared::DEFAULT_SHARED_TRANSITION.duration_ms);
    for at in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let now = at * run;
        let (old, new) = (desktop.opacity(14, now), desktop.opacity(20, now));
        assert!((1.0 - old) * (1.0 - new) < 1e-6, "{at}: {old} over {new}");
        assert_eq!(new, 1.0, "{at}");
        if at == 0.5 {
            assert!(
                (old - 0.5).abs() < 0.01,
                "the old card at half the move: {old}"
            );
        }
    }
}

/// Closing into card 1 lifts its row after the old view was put in the
/// box: the old view still goes over it, after every lift.
#[test]
fn an_opaque_old_view_goes_over_a_row_its_pair_lifts() {
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut desktop = Desktop::default();
    let batch = album_box(&mut c, OPAQUE);
    play(&mut tree, &batch);
    desktop.play(&batch);
    let batch = open_detail(&mut c, 1, OPAQUE);
    play(&mut tree, &batch);
    desktop.play(&batch);
    c.run_component_tasks();

    let mut ops = vec![
        Op::Remove {
            parent: 2,
            child: 20,
        },
        Op::Release { id: 20 },
        Op::Release { id: 21 },
    ];
    ops.extend(album_row(30, [(32, 1), (34, 2)], OPAQUE));
    ops.extend(album_row(36, [(38, 3), (40, 4)], OPAQUE));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    desktop.play(&batch);
    // Card 1's row is lifted to the top of the box, the detail over it.
    assert_eq!(tree[&2], vec![36, 30, 20], "{:?}", batch.items);
    let run = f64::from(super::shared::DEFAULT_SHARED_TRANSITION.duration_ms);
    for at in [0.0, 0.5, 1.0] {
        assert!(desktop.through(20, 32, at * run) < 1e-6, "{at}");
    }
}

/// Ends that let the back through crossfade both ways: the new one fades
/// in from transparent as the old one fades out.
#[test]
fn translucent_shared_bounds_ends_both_fade() {
    let half = StyleValue::Str("rgba(51, 102, 255, 0.5)");
    let mut c = core();
    album_box(&mut c, half);
    let batch = open_detail(&mut c, 3, half);
    let styles: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::ViewStyle { id: 20, style } => Some(style.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    assert_eq!(styles[0].opacity, 0.0);
    assert!(
        styles[1]
            .transition
            .is_some_and(|t| t.properties.has(crate::TransitionProps::OPACITY))
    );
    // One opaque end is not enough either.
    let mut c = core();
    album_box(&mut c, OPAQUE);
    let batch = open_detail(&mut c, 3, half);
    assert!(
        batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::ViewStyle { id: 20, style } if style.opacity == 0.0))
    );
}

/// An old view whose nearest remaining holder does not hold its pair
/// goes over the pair in the nearest view holding both.
#[test]
fn an_opaque_old_view_goes_where_it_is_drawn_over_its_pair() {
    use StyleValue::Number;
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    // 2 holds a list (3) with the card (5) and a detail pane (4) beside it.
    let mut ops = Vec::new();
    for (id, parent) in [(2, 1), (3, 2), (4, 2)] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            style_op(id, &[("width", Number(150.0)), ("height", Number(200.0))]),
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]);
    }
    ops.extend([
        Op::Create {
            id: 5,
            tag: Tag::View,
        },
        style_op(
            5,
            &[
                ("width", Number(60.0)),
                ("height", Number(40.0)),
                ("backgroundColor", OPAQUE),
            ],
        ),
        Op::SetProp {
            id: 5,
            prop: Prop::SharedBounds(Some("card".into())),
        },
        Op::Insert {
            parent: 3,
            child: 5,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    play(&mut tree, &c.commit().unwrap());
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 3,
                child: 5,
            },
            Op::Release { id: 5 },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("width", Number(150.0)),
                    ("height", Number(120.0)),
                    ("backgroundColor", OPAQUE),
                ],
            ),
            Op::SetProp {
                id: 6,
                prop: Prop::SharedBounds(Some("card".into())),
            },
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    // Over the pane the detail is in, at the card's place (0, 0 in 2).
    assert_eq!(tree[&2].last(), Some(&5), "{:?}", batch.items);
    assert!(!tree[&3].contains(&5));
    assert_eq!(
        frames_of(&batch, 5).first(),
        Some(&rect(0.0, 0.0, 60.0, 40.0))
    );
    // It shows at once beneath it.
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::ViewStyle { id: 6, style } if style.opacity < 1.0))
    );
}

/// A box (2) holding a column (3, `left`) with the opaque card (5) and a
/// pane (4, `right`); `setup` runs before the first commit.
fn pane_scene(c: &mut Core<FakeEngine>, left: Tag, right: Tag, setup: Vec<Op>) -> MountBatch {
    use StyleValue::{Number, Str};
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(
            2,
            &[
                ("flexDirection", Str("row")),
                ("width", Number(300.0)),
                ("height", Number(200.0)),
            ],
        ),
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
    ];
    for (id, tag) in [(3, left), (4, right)] {
        ops.extend([
            Op::Create { id, tag },
            style_op(id, &[("width", Number(150.0)), ("height", Number(200.0))]),
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    ops.extend(setup);
    apply(c, ops);
    c.commit().unwrap()
}

/// The opaque card `id` keyed `card`, `width`×`height`, in `parent`.
fn opaque_card(id: NodeId, parent: NodeId, width: f32, height: f32) -> Vec<Op> {
    keyed_card(id, parent, "card", width, height, &[])
}

/// The opaque card `id` keyed `key`, `width`×`height`, in `parent`, with
/// `more` style.
fn keyed_card(
    id: NodeId,
    parent: NodeId,
    key: &str,
    width: f32,
    height: f32,
    more: &[(&str, StyleValue<'_>)],
) -> Vec<Op> {
    use StyleValue::Number;
    let mut style = vec![
        ("width", Number(width)),
        ("height", Number(height)),
        ("backgroundColor", OPAQUE),
    ];
    style.extend_from_slice(more);
    vec![
        Op::Create { id, tag: Tag::View },
        style_op(id, &style),
        Op::SetProp {
            id,
            prop: Prop::SharedBounds(Some(key.into())),
        },
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

/// The card 5 leaves `from` and its detail (6) comes in `to`.
fn card_to_detail(c: &mut Core<FakeEngine>, from: NodeId, to: NodeId) -> MountBatch {
    let mut ops = vec![
        Op::Remove {
            parent: from,
            child: 5,
        },
        Op::Release { id: 5 },
    ];
    ops.extend(opaque_card(6, to, 140.0, 120.0));
    apply(c, ops);
    c.commit().unwrap()
}

/// Whether the new view `id` fades in from transparent.
fn fades_in(batch: &MountBatch, id: NodeId) -> bool {
    batch.items.iter().any(
        |m| matches!(m, MountItem::ViewStyle { id: v, style } if *v == id && style.opacity == 0.0),
    )
}

/// The view the old view `id` is put in for its fade.
fn fade_holder(batch: &MountBatch, id: NodeId) -> Option<NodeId> {
    let at = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::Remove { id: r } if *r == id))?;
    batch.items[..at].iter().rev().find_map(|m| match *m {
        MountItem::Insert { parent, child, .. } if child == id => Some(parent),
        _ => None,
    })
}

/// A card partly scrolled out of its scroll view is not drawn out of it:
/// it fades in the scroll view, still clipped, as the detail fades in.
#[test]
fn an_opaque_old_view_in_a_scroll_view_stays_clipped_by_it() {
    use StyleValue::Number;
    let mut c = core();
    let mut setup = opaque_card(5, 3, 60.0, 40.0);
    setup.extend([
        Op::Create {
            id: 7,
            tag: Tag::View,
        },
        style_op(7, &[("height", Number(400.0))]),
        Op::Insert {
            parent: 3,
            child: 7,
            before: None,
        },
    ]);
    pane_scene(&mut c, Tag::Scroll, Tag::View, setup);
    c.set_scroll_offset(3, point(px(0.0), px(20.0)), u32::MAX);
    c.commit();
    let batch = card_to_detail(&mut c, 3, 4);
    assert_eq!(fade_holder(&batch, 5), Some(3), "{:?}", batch.items);
    assert!(fades_in(&batch, 6), "{:?}", batch.items);
}

/// The same when the new view is the one in a scroll view.
#[test]
fn an_opaque_new_view_in_a_scroll_view_fades_in() {
    let mut c = core();
    pane_scene(
        &mut c,
        Tag::View,
        Tag::Scroll,
        opaque_card(5, 3, 60.0, 40.0),
    );
    let batch = card_to_detail(&mut c, 3, 4);
    assert_eq!(fade_holder(&batch, 5), Some(3), "{:?}", batch.items);
    assert!(fades_in(&batch, 6), "{:?}", batch.items);
}

/// A card in a list's cell is not drawn out of the list.
#[test]
fn an_opaque_old_view_in_a_list_stays_in_its_cell() {
    let mut c = core();
    pane_scene(
        &mut c,
        Tag::List,
        Tag::View,
        vec![
            Op::SetProp {
                id: 3,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 3,
                prop: Prop::Count(2),
            },
        ],
    );
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    apply(&mut c, opaque_card(5, cells[0], 60.0, 40.0));
    c.commit();
    let batch = card_to_detail(&mut c, cells[0], 4);
    assert_eq!(fade_holder(&batch, 5), Some(cells[0]), "{:?}", batch.items);
    assert!(fades_in(&batch, 6), "{:?}", batch.items);
}

/// The window's root holds overlays above its content: an old view is not
/// drawn over them.
#[test]
fn an_opaque_old_view_is_not_drawn_over_the_root() {
    let mut c = core();
    apply(&mut c, opaque_card(5, 1, 60.0, 40.0));
    c.commit();
    let mut ops = vec![
        Op::Remove {
            parent: 1,
            child: 5,
        },
        Op::Release { id: 5 },
    ];
    ops.extend(opaque_card(6, 1, 140.0, 120.0));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(fades_in(&batch, 6), "{:?}", batch.items);
}

/// A plain view `id` in `parent`, with no background and no clipping.
fn wrapper(id: NodeId, parent: NodeId) -> Vec<Op> {
    vec![
        Op::Create { id, tag: Tag::View },
        Op::Insert {
            parent,
            child: id,
            before: None,
        },
    ]
}

/// A cover and an avatar fly from one card into one pane: the cover's move
/// lifts the pane above the avatar's, so the old avatar, put under what
/// the cover lifts, would go under its own new view. It stays where it
/// was, and both avatars fade. The same when the new avatar is in a view
/// of its own in the pane, which only the avatar's move lifts.
#[test]
fn an_old_view_is_not_put_under_its_pair_lifted_by_a_larger_move() {
    for wrapped in [false, true] {
        let mut c = core();
        let mut setup = keyed_card(10, 3, "cover", 60.0, 40.0, &[]);
        setup.extend(keyed_card(11, 3, "avatar", 20.0, 20.0, &[]));
        pane_scene(&mut c, Tag::View, Tag::View, setup);
        let mut ops = Vec::new();
        for id in [10, 11] {
            ops.extend([
                Op::Remove {
                    parent: 3,
                    child: id,
                },
                Op::Release { id },
            ]);
        }
        ops.extend(keyed_card(20, 4, "cover", 140.0, 100.0, &[]));
        let avatar_in = if wrapped {
            ops.extend(wrapper(22, 4));
            22
        } else {
            4
        };
        ops.extend(keyed_card(21, avatar_in, "avatar", 40.0, 40.0, &[]));
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        assert!(!fades_in(&batch, 20), "{wrapped} {:?}", batch.items);
        assert_eq!(
            fade_holder(&batch, 10),
            Some(2),
            "{wrapped} {:?}",
            batch.items
        );
        assert!(fades_in(&batch, 21), "{wrapped} {:?}", batch.items);
        assert_eq!(
            fade_holder(&batch, 11),
            Some(3),
            "{wrapped} {:?}",
            batch.items
        );
    }
}

/// The new avatar comes in the view holding both ends itself, which only
/// its own move lifts: its old view goes over it, below the pane the cover
/// lifts higher.
#[test]
fn an_old_view_goes_over_its_pair_held_by_the_view_holding_both() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut setup = keyed_card(10, 3, "cover", 60.0, 40.0, &[]);
    setup.extend(keyed_card(11, 3, "avatar", 20.0, 20.0, &[]));
    pane_scene(&mut c, Tag::View, Tag::View, setup);
    let mut tree = rustc_hash::FxHashMap::default();
    tree.insert(2, vec![3, 4]);
    let mut ops = Vec::new();
    for id in [10, 11] {
        ops.extend([
            Op::Remove {
                parent: 3,
                child: id,
            },
            Op::Release { id },
        ]);
    }
    ops.extend(keyed_card(20, 4, "cover", 140.0, 100.0, &[]));
    ops.extend(keyed_card(
        21,
        2,
        "avatar",
        40.0,
        40.0,
        &[
            ("position", Str("absolute")),
            ("left", Number(200.0)),
            ("top", Number(150.0)),
        ],
    ));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    assert!(
        !fades_in(&batch, 20) && !fades_in(&batch, 21),
        "{:?}",
        batch.items
    );
    assert_eq!(fade_holder(&batch, 11), Some(2), "{:?}", batch.items);
    // The column, the new avatar, its old view over it, then the pane the
    // cover lifts and the old cover on top.
    assert_eq!(tree[&2], vec![3, 21, 11, 4, 10], "{:?}", batch.items);
}

/// Two panes swap their cards: the card going right ends smaller, and the
/// one going left lifts the left pane above it. Put under that pane, the
/// old card would start hidden by its background: it stays in it, and
/// both ends of the smaller pair fade. The same when the card was in a
/// view of its own in the pane. A card that was in the view holding both
/// itself starts under nothing and goes over its pair.
#[test]
fn an_old_view_does_not_start_under_its_side_lifted_by_a_larger_move() {
    use StyleValue::{Number, Str};
    for at in ["pane", "wrapper", "holder"] {
        let mut c = core();
        let mut setup = vec![style_op(
            3,
            &[
                ("width", Number(150.0)),
                ("height", Number(200.0)),
                ("backgroundColor", OPAQUE),
            ],
        )];
        let (from, more) = match at {
            "pane" => (3, vec![]),
            "wrapper" => {
                setup.extend(wrapper(12, 3));
                (12, vec![])
            }
            _ => (
                2,
                vec![
                    ("position", Str("absolute")),
                    ("left", Number(160.0)),
                    ("top", Number(150.0)),
                ],
            ),
        };
        setup.extend(keyed_card(10, from, "a", 60.0, 40.0, &more));
        setup.extend(keyed_card(11, 4, "b", 60.0, 40.0, &[]));
        pane_scene(&mut c, Tag::View, Tag::View, setup);
        let mut ops = Vec::new();
        for (parent, id) in [(from, 10), (4, 11)] {
            ops.extend([Op::Remove { parent, child: id }, Op::Release { id }]);
        }
        ops.extend(keyed_card(20, 4, "a", 40.0, 40.0, &[]));
        ops.extend(keyed_card(21, 3, "b", 140.0, 100.0, &[]));
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        // The larger pair goes over, its old view in the view holding both.
        assert!(!fades_in(&batch, 21), "{at} {:?}", batch.items);
        assert_eq!(fade_holder(&batch, 11), Some(2), "{at} {:?}", batch.items);
        let (holder, both_fade) = if at == "holder" {
            (2, false)
        } else {
            (from, true)
        };
        assert_eq!(
            fade_holder(&batch, 10),
            Some(holder),
            "{at} {:?}",
            batch.items
        );
        assert_eq!(fades_in(&batch, 20), both_fade, "{at} {:?}", batch.items);
    }
}

/// A card that does not clip its content opens with a shared photo in it:
/// the photo moves with the card, which lifts the pane above the photo's
/// pair. The photo fades both ways in its old column; the card goes over.
#[test]
fn a_shared_view_in_an_unclipped_moving_card_fades_both_ways() {
    let mut c = core();
    let mut setup = keyed_card(10, 3, "card", 100.0, 80.0, &[]);
    setup.extend(keyed_card(11, 10, "photo", 40.0, 30.0, &[]));
    pane_scene(&mut c, Tag::View, Tag::View, setup);
    let mut ops = vec![
        Op::Remove {
            parent: 3,
            child: 10,
        },
        Op::Release { id: 11 },
        Op::Release { id: 10 },
    ];
    ops.extend(keyed_card(20, 4, "card", 140.0, 160.0, &[]));
    ops.extend(keyed_card(21, 20, "photo", 80.0, 60.0, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!fades_in(&batch, 20), "{:?}", batch.items);
    assert_eq!(fade_holder(&batch, 10), Some(2), "{:?}", batch.items);
    assert!(fades_in(&batch, 21), "{:?}", batch.items);
    assert_eq!(fade_holder(&batch, 11), Some(3), "{:?}", batch.items);
}

/// A view that clips its children keeps the old view in it, whatever
/// clips: `overflow: hidden`, a clip path or a mask.
#[test]
fn an_opaque_old_view_stays_in_what_clips_it() {
    use StyleValue::{Number, Str};
    for clip in [
        ("overflow", Str("hidden")),
        ("clipPath", Str("inset(0 0 50% 50% round 10px)")),
        ("maskImage", Str("linear-gradient(black, transparent)")),
    ] {
        let mut c = core();
        let mut setup = vec![style_op(
            3,
            &[("width", Number(150.0)), ("height", Number(200.0)), clip],
        )];
        setup.extend(opaque_card(5, 3, 60.0, 40.0));
        pane_scene(&mut c, Tag::View, Tag::View, setup);
        let batch = card_to_detail(&mut c, 3, 4);
        assert_eq!(
            fade_holder(&batch, 5),
            Some(3),
            "{clip:?} {:?}",
            batch.items
        );
        assert!(fades_in(&batch, 6), "{clip:?} {:?}", batch.items);
    }
}

/// A shader effect draws its children through it: the old view stays in
/// it. A plain shader is drawn under its children, which the old view can
/// leave.
#[test]
fn an_opaque_old_view_stays_in_a_shader_effect() {
    for (tag, holder, both_fade) in [
        (Tag::ShaderEffect, 3, true),
        (Tag::ShaderTransition, 3, true),
        (Tag::Shader, 2, false),
    ] {
        let mut c = core();
        pane_scene(&mut c, tag, Tag::View, opaque_card(5, 3, 60.0, 40.0));
        let batch = card_to_detail(&mut c, 3, 4);
        assert_eq!(
            fade_holder(&batch, 5),
            Some(holder),
            "{tag:?} {:?}",
            batch.items
        );
        assert_eq!(fades_in(&batch, 6), both_fade, "{tag:?} {:?}", batch.items);
    }
}

/// The scroll view the card was in goes with it: nothing clips the old
/// view any more, which goes over its pair.
#[test]
fn an_opaque_old_view_leaving_with_its_scroll_view_goes_over_its_pair() {
    let mut c = core();
    pane_scene(
        &mut c,
        Tag::Scroll,
        Tag::View,
        opaque_card(5, 3, 60.0, 40.0),
    );
    let mut ops = vec![
        Op::Remove {
            parent: 2,
            child: 3,
        },
        Op::Release { id: 3 },
        Op::Release { id: 5 },
    ];
    ops.extend(opaque_card(6, 4, 140.0, 120.0));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(fade_holder(&batch, 5), Some(2), "{:?}", batch.items);
    assert!(!fades_in(&batch, 6), "{:?}", batch.items);
}

/// A new view running a keyframe animation may let the back through: both
/// fade.
#[test]
fn an_animated_new_view_fades_in() {
    use StyleValue::{Number, Str};
    let mut c = core();
    pane_scene(&mut c, Tag::View, Tag::View, opaque_card(5, 3, 60.0, 40.0));
    let mut ops = vec![
        Op::Remove {
            parent: 3,
            child: 5,
        },
        Op::Release { id: 5 },
    ];
    ops.extend(keyed_card(
        6,
        4,
        "card",
        140.0,
        120.0,
        &[
            ("animationName", Str("pulse")),
            ("animationDuration", Number(1000.0)),
        ],
    ));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(fades_in(&batch, 6), "{:?}", batch.items);
}

/// Two old views going over their pairs in the same view, with nothing
/// lifted there between them: they stack as their moves lift, the larger
/// one's on top, whatever order they paired in.
#[test]
fn old_views_with_nothing_lifted_between_them_stack_as_their_moves_lift() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(2, &[("width", Number(300.0)), ("height", Number(200.0))]),
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
        // The page the new views come in, filling the box: it holds every
        // move, which lifts no more than the new views.
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(3, &[("width", Number(300.0)), ("height", Number(200.0))]),
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
    ];
    let at = |left: f32| {
        [
            ("position", Str("absolute")),
            ("left", Number(left)),
            ("top", Number(10.0)),
        ]
    };
    ops.extend(keyed_card(11, 2, "b", 20.0, 20.0, &at(100.0)));
    ops.extend(keyed_card(10, 2, "a", 60.0, 40.0, &at(10.0)));
    apply(&mut c, ops);
    play(&mut tree, &c.commit().unwrap());

    // The larger pair first: it pairs first.
    let mut ops = Vec::new();
    for id in [10, 11] {
        ops.extend([
            Op::Remove {
                parent: 2,
                child: id,
            },
            Op::Release { id },
        ]);
    }
    ops.extend(keyed_card(20, 3, "a", 200.0, 150.0, &[]));
    ops.extend(keyed_card(21, 3, "b", 40.0, 40.0, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    assert!(
        !fades_in(&batch, 20) && !fades_in(&batch, 21),
        "{:?}",
        batch.items
    );
    assert_eq!(tree[&2], vec![3, 11, 10], "{:?}", batch.items);
}

/// A translucent old view would let its pair show through from the first
/// frame: both fade.
#[test]
fn a_translucent_old_view_over_an_opaque_one_both_fade() {
    let half = StyleValue::Str("rgba(51, 102, 255, 0.5)");
    let mut c = core();
    album_box(&mut c, half);
    let batch = open_detail(&mut c, 3, OPAQUE);
    assert!(fades_in(&batch, 20), "{:?}", batch.items);
}

/// Two pairs crossfading in one commit: a card opening while the detail
/// shown closes into its own card. The one opening ends larger and goes
/// above the other, its old view too.
#[test]
fn old_views_of_one_commit_stack_as_their_moves_lift() {
    use StyleValue::{Number, Str};
    let card = |id: NodeId, key: &str| {
        vec![
            Op::Create { id, tag: Tag::View },
            style_op(
                id,
                &[
                    ("height", Number(72.0)),
                    ("flexGrow", Number(1.0)),
                    ("flexBasis", Number(0.0)),
                    ("backgroundColor", OPAQUE),
                ],
            ),
            Op::SetProp {
                id,
                prop: Prop::SharedBounds(Some(key.into())),
            },
        ]
    };
    let detail = |id: NodeId, key: &str| {
        vec![
            Op::Create { id, tag: Tag::View },
            style_op(id, &[("flex", Number(1.0)), ("backgroundColor", OPAQUE)]),
            Op::SetProp {
                id,
                prop: Prop::SharedBounds(Some(key.into())),
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]
    };
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(
            2,
            &[
                ("width", Number(324.0)),
                ("height", Number(232.0)),
                ("gap", Number(8.0)),
            ],
        ),
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        style_op(4, &[("flexDirection", Str("row")), ("gap", Number(8.0))]),
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
    ];
    ops.extend(card(10, "a"));
    ops.push(Op::Insert {
        parent: 4,
        child: 10,
        before: None,
    });
    ops.extend(detail(20, "b"));
    apply(&mut c, ops);
    play(&mut tree, &c.commit().unwrap());

    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 10,
        },
        Op::Release { id: 10 },
        Op::Remove {
            parent: 2,
            child: 20,
        },
        Op::Release { id: 20 },
    ];
    ops.extend(card(32, "b"));
    ops.push(Op::Insert {
        parent: 4,
        child: 32,
        before: None,
    });
    ops.extend(detail(30, "a"));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    assert!(
        !fades_in(&batch, 30) && !fades_in(&batch, 32),
        "{:?}",
        batch.items
    );
    // The row (with card b), the old detail b over it, the opening detail
    // a above both, and its old card a on top.
    assert_eq!(tree[&2], vec![4, 20, 30, 10], "{:?}", batch.items);
}

/// Closing the detail while it still opens: it is opaque as mounted, so it
/// fades over the card coming back, and every old view goes once its move
/// settles.
#[test]
fn closing_an_opening_detail_fades_it_over_its_card() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut deleted = Vec::new();
    let mut play_all = |tree: &mut _, batch: &MountBatch| {
        play(tree, batch);
        deleted.extend(batch.items.iter().filter_map(|m| match m {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        }));
    };
    play_all(&mut tree, &album_box(&mut c, OPAQUE));
    play_all(&mut tree, &open_detail(&mut c, 3, OPAQUE));
    c.run_component_tasks();

    let mut ops = vec![
        Op::Remove {
            parent: 2,
            child: 20,
        },
        Op::Release { id: 20 },
        Op::Release { id: 21 },
    ];
    ops.extend(album_row(30, [(32, 1), (34, 2)], OPAQUE));
    ops.extend(album_row(36, [(38, 3), (40, 4)], OPAQUE));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play_all(&mut tree, &batch);
    assert!(!fades_in(&batch, 38), "{:?}", batch.items);
    assert_eq!(fade_holder(&batch, 20), Some(2), "{:?}", batch.items);
    assert_eq!(tree[&2].last(), Some(&20), "{:?}", batch.items);

    clock.advance_to(crate::time::now() + std::time::Duration::from_secs(2));
    c.run_component_tasks();
    if let Some(batch) = c.commit() {
        play_all(&mut tree, &batch);
    }
    for id in [14, 15, 20, 21] {
        assert!(deleted.contains(&id), "{id} deleted: {deleted:?}");
    }
    assert!(c.shared.lifted.is_empty(), "{:?}", c.shared.lifted);
    assert_eq!(c.next_task_timer(), None);
}

/// A cover with an avatar in it flies into the box holding both ends, the
/// avatar on its own beside it: the old cover goes over its pair, but
/// under the new avatar, which started inside it and stays in front.
#[test]
fn an_old_view_goes_under_the_new_view_of_one_that_started_inside_it() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut setup = keyed_card(10, 3, "cover", 60.0, 40.0, &[]);
    setup.extend(keyed_card(11, 10, "avatar", 20.0, 20.0, &[]));
    pane_scene(&mut c, Tag::View, Tag::View, setup);
    let mut tree = rustc_hash::FxHashMap::default();
    tree.insert(2, vec![3, 4]);
    let mut ops = vec![
        Op::Remove {
            parent: 3,
            child: 10,
        },
        Op::Release { id: 11 },
        Op::Release { id: 10 },
    ];
    ops.extend(keyed_card(
        20,
        2,
        "cover",
        140.0,
        100.0,
        &[
            ("position", Str("absolute")),
            ("left", Number(150.0)),
            ("top", Number(0.0)),
        ],
    ));
    ops.extend(keyed_card(
        21,
        2,
        "avatar",
        10.0,
        10.0,
        &[
            ("position", Str("absolute")),
            ("left", Number(200.0)),
            ("top", Number(150.0)),
        ],
    ));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    assert_eq!(fade_holder(&batch, 10), Some(2), "{:?}", batch.items);
    let at = |v: NodeId| tree[&2].iter().position(|&k| k == v);
    assert!(
        at(10).is_some() && at(10) < at(21),
        "{:?} {:?}",
        tree[&2],
        batch.items
    );
}

/// The native views of `tree` in the order they draw, from the root: each
/// view before what is in it, siblings lowest first.
fn drawn(tree: &rustc_hash::FxHashMap<NodeId, Vec<NodeId>>) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut pending = vec![1];
    while let Some(v) = pending.pop() {
        out.push(v);
        pending.extend(tree.get(&v).into_iter().flatten().rev());
    }
    out
}

/// Card a (10) and card b (11) cross between the panes, the left one a
/// `left`: a ends 40×40 in the right one, b `b_width`×`b_height` in the
/// left one, a's old view held by a view of its own there (12) when
/// `wrapped`. The batch that moves them, and the native views in the order
/// they draw once it plays.
fn two_cards_crossing(
    left: Tag,
    wrapped: bool,
    b_width: f32,
    b_height: f32,
) -> (MountBatch, Vec<NodeId>) {
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut setup = Vec::new();
    let a_in = if wrapped {
        setup.extend(wrapper(12, 3));
        12
    } else {
        3
    };
    setup.extend(keyed_card(10, a_in, "a", 60.0, 40.0, &[]));
    setup.extend(keyed_card(11, 4, "b", 60.0, 40.0, &[]));
    play(&mut tree, &pane_scene(&mut c, left, Tag::View, setup));
    let mut ops = Vec::new();
    for (parent, id) in [(a_in, 10), (4, 11)] {
        ops.extend([Op::Remove { parent, child: id }, Op::Release { id }]);
    }
    ops.extend(keyed_card(20, 4, "a", 40.0, 40.0, &[]));
    ops.extend(keyed_card(21, 3, "b", b_width, b_height, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    (batch, drawn(&tree))
}

/// The larger pair (b) goes over the smaller one at both ends: the old
/// view of a, kept in the pane it was in (b's move lifts that pane above
/// a's), goes under b's new view there, whether or not a view of its own
/// holds it in the pane.
#[test]
fn an_old_view_kept_where_it_was_goes_under_a_larger_move_s_new_view() {
    for wrapped in [false, true] {
        let (batch, drawn) = two_cards_crossing(Tag::View, wrapped, 140.0, 100.0);
        assert!(fades_in(&batch, 20), "{wrapped} {:?}", batch.items);
        let at = |v: NodeId| drawn.iter().position(|&d| d == v);
        assert!(at(10) < at(21), "{wrapped} {drawn:?} {:?}", batch.items);
        assert!(at(11) > at(21), "{wrapped} {drawn:?}");
    }
}

/// Two pairs ending the same size stack whole in the order of their new
/// views in the tree: b's (in the left pane) under a's, so b's old view
/// stays under a's new one (whose move lifts the pane b's old view was
/// in), and a's old view goes over all of it.
#[test]
fn pairs_ending_the_same_size_stack_whole_in_tree_order() {
    let (batch, drawn) = two_cards_crossing(Tag::View, false, 40.0, 40.0);
    let at = |v: NodeId| drawn.iter().position(|&d| d == v).unwrap();
    assert!(at(21) < at(20), "{drawn:?}");
    assert!(at(11) < at(20), "{drawn:?} {:?}", batch.items);
    assert!(at(10) > at(20), "{drawn:?} {:?}", batch.items);
    assert_eq!(fade_holder(&batch, 10), Some(2), "{:?}", batch.items);
    assert!(!fades_in(&batch, 20), "{:?}", batch.items);
}

/// Two cards of the same size go over into the right pane, the first one's
/// new view deeper there (in a view of its own) yet first in the tree:
/// their old views stack as the new ones do, in tree order, not in the
/// order of their depths.
#[test]
fn old_views_of_pairs_ending_the_same_size_stack_in_tree_order() {
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let mut setup = keyed_card(10, 3, "a", 60.0, 40.0, &[]);
    setup.extend(keyed_card(11, 3, "b", 60.0, 40.0, &[]));
    play(&mut tree, &pane_scene(&mut c, Tag::View, Tag::View, setup));
    let mut ops = Vec::new();
    for id in [10, 11] {
        ops.extend([
            Op::Remove {
                parent: 3,
                child: id,
            },
            Op::Release { id },
        ]);
    }
    ops.extend(wrapper(22, 4));
    ops.extend(keyed_card(20, 22, "a", 40.0, 40.0, &[]));
    ops.extend(keyed_card(21, 4, "b", 40.0, 40.0, &[]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    play(&mut tree, &batch);
    assert_eq!(fade_holder(&batch, 10), Some(2), "{:?}", batch.items);
    assert_eq!(fade_holder(&batch, 11), Some(2), "{:?}", batch.items);
    let drawn = drawn(&tree);
    let at = |v: NodeId| drawn.iter().position(|&d| d == v).unwrap();
    assert!(at(20) < at(21), "{drawn:?}");
    assert!(at(10) < at(11), "{drawn:?} {:?}", batch.items);
}

/// The old view of a, kept in a pane that keeps what it holds apart (a
/// scroll view), goes on top there as before: such a view places its
/// children on its own.
#[test]
fn an_old_view_kept_in_a_view_keeping_it_apart_goes_on_top_there() {
    let (batch, _) = two_cards_crossing(Tag::Scroll, false, 140.0, 100.0);
    assert_eq!(fade_holder(&batch, 10), Some(3), "{:?}", batch.items);
    let before = batch.items.iter().find_map(|m| match *m {
        MountItem::Insert {
            child: 10, before, ..
        } => Some(before),
        _ => None,
    });
    assert_eq!(before, Some(None), "{:?}", batch.items);
}
