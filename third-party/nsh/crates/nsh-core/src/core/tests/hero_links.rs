//! The hero links of `animation="shared"` pages (`ScreenConfig::hero_links`)
//! and pops the platform made itself (`Core::heroes_returned`).

use super::*;
use crate::{HeroLink, ScreenAnimation, SharedResize};

/// The links of the `ScreenConfig`s `batch` sends page `page`, in order.
fn links_sent(batch: &MountBatch, page: NodeId) -> Vec<Vec<HeroLink>> {
    batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::ScreenConfig { id, config } if *id == page => {
                Some(config.hero_links.clone())
            }
            _ => None,
        })
        .collect()
}

fn configs_sent(batch: &MountBatch) -> usize {
    batch
        .items
        .iter()
        .filter(|m| matches!(m, MountItem::ScreenConfig { .. }))
        .count()
}

fn commit(c: &mut Core<FakeEngine>, ops: Vec<Op>) -> MountBatch {
    apply(c, ops);
    c.commit().unwrap_or_default()
}

fn set(id: NodeId, prop: Prop) -> Op {
    Op::SetProp { id, prop }
}

fn view(id: NodeId, parent: NodeId, style: &[(&str, StyleValue)]) -> Vec<Op> {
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

/// Pops page 5 as the app does: taken out and released with its photo.
fn pop_hero(c: &mut Core<FakeEngine>) -> MountBatch {
    commit(
        c,
        vec![
            Op::Remove {
                parent: 2,
                child: 5,
            },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ],
    )
}

/// Whether `batch` moves the thumbnail 4 back from the hero's frame: any
/// frame of it, or a layout animation running one.
fn flies_back(batch: &MountBatch) -> bool {
    !frames_of(batch, 4).is_empty()
        || animated_frames(batch)
            .iter()
            .any(|&(id, transition)| id == 4 && transition.is_some())
}

#[test]
fn a_pushed_hero_page_links_its_hero_to_the_source_below_in_one_config() {
    let mut c = core();
    hero_scene(&mut c);
    let batch = push_hero(&mut c, ScreenAnimation::Shared);
    // One config, sent after layout, with the photo linked to the
    // thumbnail on the page below.
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
    // The page below is no hero page: it has none.
    assert!(links_sent(&batch, 3).iter().all(Vec::is_empty));
}

#[test]
fn pages_without_the_hero_transition_have_no_links() {
    for animation in [ScreenAnimation::Default, ScreenAnimation::Fade] {
        let mut c = core();
        hero_scene(&mut c);
        let batch = push_hero(&mut c, animation);
        assert!(links_sent(&batch, 5).iter().all(Vec::is_empty));
    }
}

#[test]
fn leaving_the_hero_transition_drops_the_links_and_coming_back_restores_them() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    let batch = commit(
        &mut c,
        vec![set(
            5,
            Prop::Screen(ScreenProp::Animation(ScreenAnimation::Fade)),
        )],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
    let batch = commit(
        &mut c,
        vec![set(
            5,
            Prop::Screen(ScreenProp::Animation(ScreenAnimation::Shared)),
        )],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
}

#[test]
fn commits_that_change_no_key_send_no_links() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // A view on the page below changing every frame (a ticking label), and
    // the source itself moving: nothing about the pair changes.
    commit(
        &mut c,
        view(7, 3, &[("width", Number(10.0)), ("height", Number(10.0))]),
    );
    for i in 0..5 {
        let batch = commit(
            &mut c,
            vec![
                style_op(
                    7,
                    &[("width", Number(11.0 + i as f32)), ("height", Number(10.0))],
                ),
                style_op(
                    4,
                    &[
                        ("width", Number(40.0)),
                        ("height", Number(40.0)),
                        ("marginLeft", Number(10.0 + i as f32)),
                        ("marginTop", Number(20.0)),
                    ],
                ),
            ],
        );
        assert_eq!(configs_sent(&batch), 0, "commit {i}: {:?}", batch.items);
    }
    // An empty commit does nothing.
    assert!(c.commit().is_none_or(|b| configs_sent(&b) == 0));
}

#[test]
fn pages_pushed_and_popped_above_a_hero_page_send_it_nothing() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // Another page over it: what its heroes go back into is the same.
    let batch = commit(
        &mut c,
        vec![
            Op::Create {
                id: 9,
                tag: Tag::Screen,
            },
            Op::Insert {
                parent: 2,
                child: 9,
                before: None,
            },
        ],
    );
    assert!(links_sent(&batch, 5).is_empty());
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 9,
            },
            Op::Release { id: 9 },
        ],
    );
    assert!(links_sent(&batch, 5).is_empty());
}

#[test]
fn a_page_put_between_links_its_view_instead() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // A page with a view of the key goes in under the hero page: the
    // nearest page below is the one the hero goes back into.
    let mut ops = vec![Op::Create {
        id: 9,
        tag: Tag::Screen,
    }];
    ops.extend(view(
        10,
        9,
        &[("width", Number(30.0)), ("height", Number(30.0))],
    ));
    ops.extend([
        set(10, Prop::SharedElement(Some("photo".into()))),
        Op::Insert {
            parent: 2,
            child: 9,
            before: Some(5),
        },
    ]);
    let batch = commit(&mut c, ops);
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 10)]]);
    // Gone again: back to the thumbnail.
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 9,
            },
            Op::Release { id: 10 },
            Op::Release { id: 9 },
        ],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
}

#[test]
fn a_source_renamed_drops_the_link_and_named_back_restores_it() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    let batch = commit(
        &mut c,
        vec![set(4, Prop::SharedElement(Some("other".into())))],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
    let batch = commit(
        &mut c,
        vec![set(4, Prop::SharedElement(Some("photo".into())))],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
    // Let go: no source.
    let batch = commit(&mut c, vec![set(4, Prop::SharedElement(None))]);
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
}

#[test]
fn a_source_released_drops_the_link() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 3,
                child: 4,
            },
            Op::Release { id: 4 },
        ],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
}

#[test]
fn a_hero_keyed_on_a_page_already_on_top_is_linked_when_it_comes() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    // The page first, its photo later (an image that loads).
    let batch = commit(
        &mut c,
        vec![
            Op::Create {
                id: 5,
                tag: Tag::Screen,
            },
            set(
                5,
                Prop::Screen(ScreenProp::Animation(ScreenAnimation::Shared)),
            ),
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    assert!(links_sent(&batch, 5).iter().all(Vec::is_empty));
    // Keyed before it is placed, as JSX makes views.
    let batch = commit(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("width", Number(200.0)), ("height", Number(200.0))]),
            set(6, Prop::SharedElement(Some("photo".into()))),
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
        ],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
    // Its hero let go: none.
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 5,
                child: 6,
            },
            Op::Release { id: 6 },
        ],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
}

#[test]
fn a_source_in_another_scope_is_not_linked() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    let batch = commit(&mut c, vec![set(3, Prop::SharedScope(Some("a".into())))]);
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
    // The hero page names the same scope: linked again.
    let batch = commit(&mut c, vec![set(5, Prop::SharedScope(Some("a".into())))]);
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
}

#[test]
fn reduced_motion_links_nothing() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        reduce_motion: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
    c.set_class_environment(crate::tailwind::ClassEnvironment::default());
    let batch = c.commit().unwrap();
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
}

#[test]
fn a_link_carries_the_sources_bounds_and_both_resize_modes() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    let batch = commit(
        &mut c,
        vec![
            set(4, Prop::SharedBounds(Some("photo".into()))),
            set(4, Prop::SharedResize(SharedResize::Clip)),
            set(6, Prop::SharedResize(SharedResize::Scale)),
        ],
    );
    let mut link = HeroLink::new(6, 4);
    link.bounds = true;
    link.source_resize = SharedResize::Clip;
    link.hero_resize = SharedResize::Scale;
    assert_eq!(links_sent(&batch, 5), vec![vec![link]]);
    // A resize mode changing alone sends them again.
    let batch = commit(
        &mut c,
        vec![set(6, Prop::SharedResize(SharedResize::Layout))],
    );
    link.hero_resize = SharedResize::Layout;
    assert_eq!(links_sent(&batch, 5), vec![vec![link]]);
}

#[test]
fn a_hero_inside_a_linked_hero_is_left_out_and_links_stack_by_size() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    // Below: a title (100×20) inside the thumbnail, a badge (10×10).
    let mut ops = view(20, 4, &[("width", Number(30.0)), ("height", Number(5.0))]);
    ops.push(set(20, Prop::SharedElement(Some("title".into()))));
    ops.extend(view(
        21,
        3,
        &[("width", Number(10.0)), ("height", Number(10.0))],
    ));
    ops.push(set(21, Prop::SharedElement(Some("badge".into()))));
    commit(&mut c, ops);
    push_hero(&mut c, ScreenAnimation::Shared);
    // Above: the title inside the photo, the badge on its own.
    let mut ops = view(22, 6, &[("width", Number(100.0)), ("height", Number(20.0))]);
    ops.push(set(22, Prop::SharedElement(Some("title".into()))));
    ops.extend(view(
        23,
        5,
        &[("width", Number(50.0)), ("height", Number(50.0))],
    ));
    ops.push(set(23, Prop::SharedElement(Some("badge".into()))));
    let batch = commit(&mut c, ops);
    // The title moves inside the photo; the badge ends smaller than the
    // photo, so it goes under it.
    assert_eq!(
        links_sent(&batch, 5),
        vec![vec![HeroLink::new(23, 21), HeroLink::new(6, 4)]]
    );
}

#[test]
fn a_popped_page_the_platform_returned_moves_no_source_back() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // The platform followed the back gesture, moved the photo into the
    // thumbnail itself, then dismissed the page.
    c.heroes_returned(5);
    let batch = pop_hero(&mut c);
    assert!(!flies_back(&batch), "{:?}", batch.items);
    assert!(c.shared.returned.is_empty());
    // Nothing is lifted or waits to settle for it either.
    assert!(c.shared.lifted.is_empty());
    assert!(!batch.items.iter().any(|m| matches!(
        m,
        MountItem::ViewStyle { id: 4, .. }
            | MountItem::LayoutAnimation(LayoutAnimation {
                update: Some(_),
                ..
            })
    )));
}

#[test]
fn a_page_the_app_pops_still_moves_its_source_back() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    let batch = pop_hero(&mut c);
    assert!(flies_back(&batch));
    assert_eq!(
        frames_of(&batch, 4),
        vec![rect(0.0, 44.0, 200.0, 200.0), rect(10.0, 64.0, 40.0, 40.0)]
    );
}

#[test]
fn the_mark_is_spent_by_the_pop_it_was_for() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    c.heroes_returned(5);
    // Taken out but kept (a page the app holds on to), then pushed again.
    let batch = commit(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 5,
        }],
    );
    assert!(!flies_back(&batch));
    assert!(c.shared.returned.is_empty());
    commit(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 5,
            before: None,
        }],
    );
    // The app pops it this time: the thumbnail comes back from the photo.
    let batch = pop_hero(&mut c);
    assert!(flies_back(&batch));
}

#[test]
fn a_mark_outlives_commits_that_keep_the_page() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    c.heroes_returned(5);
    // Another task commits before the app takes the page out.
    commit(&mut c, vec![set(4, Prop::SharedResize(SharedResize::Clip))]);
    let batch = pop_hero(&mut c);
    assert!(!flies_back(&batch));
}

#[test]
fn a_release_drops_the_mark() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    c.heroes_returned(5);
    // Released without a removal of its own.
    commit(&mut c, vec![Op::Release { id: 6 }, Op::Release { id: 5 }]);
    assert!(c.shared.returned.is_empty());
}

#[test]
fn a_mark_for_no_live_hero_page_is_ignored() {
    let mut c = core();
    hero_scene(&mut c);
    // Not a page, not a hero page, no view at all.
    c.heroes_returned(4);
    c.heroes_returned(3);
    c.heroes_returned(999);
    assert!(c.shared.returned.is_empty());
    push_hero(&mut c, ScreenAnimation::Shared);
    // The app takes the page out while the platform still follows the
    // back gesture for it. The core does not know: it moves the source
    // back (the platform drops that), and the mark coming after the page
    // is gone is ignored.
    let batch = pop_hero(&mut c);
    assert!(flies_back(&batch));
    c.heroes_returned(5);
    assert!(c.shared.returned.is_empty());
    assert!(c.commit().is_none_or(|b| !flies_back(&b)));
}

/// Pushes hero page 9 over page 5, holding the photo 10 (100×100), keyed
/// `photo` too.
fn push_second_hero(c: &mut Core<FakeEngine>) {
    push_hero_page(c, 2, 9, 10, 100.0);
}

/// Pushes hero page `page` onto stack `stack`, holding the photo `photo`
/// (`side` square), keyed `photo`.
fn push_hero_page(c: &mut Core<FakeEngine>, stack: NodeId, page: NodeId, photo: NodeId, side: f32) {
    commit(c, hero_page_ops(stack, page, photo, side));
}

/// The ops [`push_hero_page`] commits.
fn hero_page_ops(stack: NodeId, page: NodeId, photo: NodeId, side: f32) -> Vec<Op> {
    use StyleValue::Number;
    let mut ops = vec![
        Op::Create {
            id: page,
            tag: Tag::Screen,
        },
        set(
            page,
            Prop::Screen(ScreenProp::Animation(ScreenAnimation::Shared)),
        ),
    ];
    ops.extend(view(
        photo,
        page,
        &[("width", Number(side)), ("height", Number(side))],
    ));
    ops.extend([
        set(photo, Prop::SharedElement(Some("photo".into()))),
        Op::Insert {
            parent: stack,
            child: page,
            before: None,
        },
    ]);
    ops
}

/// Pops pages 9 and 5 together, keeping the source: the top one first, or
/// the lower one first as a list of pages drops both.
fn pop_both(c: &mut Core<FakeEngine>, top_first: bool) -> MountBatch {
    let (first, second) = if top_first { (9, 5) } else { (5, 9) };
    commit(
        c,
        vec![
            Op::Remove {
                parent: 2,
                child: first,
            },
            Op::Remove {
                parent: 2,
                child: second,
            },
            Op::Release { id: 10 },
            Op::Release { id: 9 },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ],
    )
}

#[test]
fn two_hero_pages_the_platform_popped_move_nothing_back() {
    for top_first in [true, false] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        push_second_hero(&mut c);
        // One user action took both pages away: the platform marks each.
        c.heroes_returned(9);
        c.heroes_returned(5);
        let batch = pop_both(&mut c, top_first);
        assert!(!flies_back(&batch), "{top_first}: {:?}", batch.items);
        assert!(c.shared.returned.is_empty());
    }
}

#[test]
fn a_source_comes_back_from_the_page_the_platform_popped_down_to() {
    for top_first in [true, false] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        push_second_hero(&mut c);
        // Only the top page is marked: the platform popped it and showed
        // the page under it, whose photo the thumbnail comes back from,
        // never from the top page's, whichever the app takes out first.
        c.heroes_returned(9);
        let batch = pop_both(&mut c, top_first);
        assert_eq!(
            frames_of(&batch, 4),
            vec![rect(0.0, 44.0, 200.0, 200.0), rect(10.0, 64.0, 40.0, 40.0)],
            "{top_first}"
        );
    }
}

#[test]
fn only_the_page_under_the_top_marked_moves_the_source_back_from_the_top() {
    for top_first in [true, false] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        push_second_hero(&mut c);
        // The platform ran no hero transition for the top page, and marks
        // the page under it, which never showed: the thumbnail comes back
        // from the top page's photo, whichever the app takes out first.
        c.heroes_returned(5);
        let batch = pop_both(&mut c, top_first);
        assert_eq!(
            frames_of(&batch, 4),
            vec![rect(0.0, 44.0, 100.0, 100.0), rect(10.0, 64.0, 40.0, 40.0)],
            "{top_first}"
        );
    }
}

#[test]
fn a_source_found_through_marked_pages_skips_their_heroes() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    push_hero_page(&mut c, 2, 7, 8, 150.0);
    push_second_hero(&mut c);
    // The platform marks the two pages under the top one; the app takes
    // out one of them, then the top one, then the other. The top photo
    // goes back through the marked page 5 into the thumbnail, which comes
    // back from it, not from a marked page's photo taken out before it.
    c.heroes_returned(5);
    c.heroes_returned(7);
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 7,
            },
            Op::Remove {
                parent: 2,
                child: 9,
            },
            Op::Remove {
                parent: 2,
                child: 5,
            },
            Op::Release { id: 10 },
            Op::Release { id: 9 },
            Op::Release { id: 8 },
            Op::Release { id: 7 },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ],
    );
    assert_eq!(
        frames_of(&batch, 4),
        vec![rect(0.0, 44.0, 100.0, 100.0), rect(10.0, 64.0, 40.0, 40.0)]
    );
}

#[test]
fn pages_popped_together_after_an_earlier_pop_compare_where_they_are_now() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    push_second_hero(&mut c);
    // One page popped, then two pushed and popped together, as a list of
    // pages drops them (the lower one first).
    commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 9,
            },
            Op::Release { id: 10 },
            Op::Release { id: 9 },
        ],
    );
    push_hero_page(&mut c, 2, 11, 12, 200.0);
    push_hero_page(&mut c, 2, 13, 14, 100.0);
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 11,
            },
            Op::Remove {
                parent: 2,
                child: 13,
            },
            Op::Release { id: 14 },
            Op::Release { id: 13 },
            Op::Release { id: 12 },
            Op::Release { id: 11 },
        ],
    );
    // The photo of page 5 comes back from the top page's (100×100).
    assert_eq!(
        frames_of(&batch, 6).first(),
        Some(&rect(0.0, 44.0, 100.0, 100.0))
    );
}

#[test]
fn heroes_popped_from_two_stacks_return_the_source_from_its_own_stack() {
    use StyleValue::Number;
    for stack_30_first in [true, false] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        // A second stack beside the first, with a hero page of the same key.
        commit(
            &mut c,
            vec![
                Op::Create {
                    id: 30,
                    tag: Tag::Stack,
                },
                style_op(30, &[("flex", Number(1.0))]),
                Op::Insert {
                    parent: 1,
                    child: 30,
                    before: None,
                },
            ],
        );
        push_hero_page(&mut c, 30, 31, 32, 100.0);
        // Both pages go in one commit: both heroes go back into the
        // thumbnail, which comes back from the photo of its own stack's
        // page, whichever stack the app takes a page out of first.
        let mut removals = vec![
            Op::Remove {
                parent: 30,
                child: 31,
            },
            Op::Remove {
                parent: 2,
                child: 5,
            },
        ];
        if !stack_30_first {
            removals.reverse();
        }
        removals.extend([
            Op::Release { id: 32 },
            Op::Release { id: 31 },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ]);
        let batch = commit(&mut c, removals);
        let frames = frames_of(&batch, 4);
        assert_eq!(
            frames.first().map(|f| (f.size.width.0, f.size.height.0)),
            Some((200.0, 200.0)),
            "{stack_30_first} {frames:?}"
        );
    }
}

#[test]
fn hero_pages_of_two_stacks_taken_out_together_move_nothing() {
    use StyleValue::Number;
    let mut c = core();
    // A row holding two stacks, each with one hero page whose photo has
    // no view of its key under it but the other stack's photo: each goes
    // back into the other.
    let mut ops = view(
        40,
        1,
        &[
            ("flex", Number(1.0)),
            ("flexDirection", StyleValue::Str("row")),
        ],
    );
    for stack in [41, 42] {
        ops.extend([
            Op::Create {
                id: stack,
                tag: Tag::Stack,
            },
            style_op(stack, &[("flex", Number(1.0))]),
            Op::Insert {
                parent: 40,
                child: stack,
                before: None,
            },
        ]);
    }
    commit(&mut c, ops);
    push_hero_page(&mut c, 41, 43, 44, 100.0);
    push_hero_page(&mut c, 42, 45, 46, 60.0);
    // Both stacks go at once: neither photo stays to go back into.
    let batch = commit(
        &mut c,
        vec![
            Op::Remove {
                parent: 1,
                child: 40,
            },
            Op::Release { id: 46 },
            Op::Release { id: 45 },
            Op::Release { id: 44 },
            Op::Release { id: 43 },
            Op::Release { id: 42 },
            Op::Release { id: 41 },
            Op::Release { id: 40 },
        ],
    );
    assert!(frames_of(&batch, 44).is_empty() && frames_of(&batch, 46).is_empty());
}

#[test]
fn two_hero_pages_the_app_pops_move_their_source_back_once() {
    for top_first in [true, false] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        push_second_hero(&mut c);
        // Both go back into the thumbnail: it comes back once, from the
        // photo that showed (the top page's), whichever page the app takes
        // out first.
        let batch = pop_both(&mut c, top_first);
        assert_eq!(
            frames_of(&batch, 4),
            vec![rect(0.0, 44.0, 100.0, 100.0), rect(10.0, 64.0, 40.0, 40.0)],
            "{top_first}"
        );
    }
}

#[test]
fn a_mark_for_a_page_the_app_took_out_is_ignored() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // The app took the page out (kept, not released) before the
    // platform's mark came.
    commit(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 5,
        }],
    );
    c.heroes_returned(5);
    assert!(c.shared.returned.is_empty());
    // Pushed again and popped by the app: its source comes back.
    commit(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 5,
            before: None,
        }],
    );
    let batch = pop_hero(&mut c);
    assert!(flies_back(&batch));
}

#[test]
fn taking_out_another_view_keeps_the_mark() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    commit(
        &mut c,
        view(7, 3, &[("width", Number(10.0)), ("height", Number(10.0))]),
    );
    c.heroes_returned(5);
    // A view below is taken out (kept) before the app pops the page.
    commit(
        &mut c,
        vec![Op::Remove {
            parent: 3,
            child: 7,
        }],
    );
    let batch = pop_hero(&mut c);
    assert!(!flies_back(&batch), "{:?}", batch.items);
}

#[test]
fn a_source_in_a_dialog_is_not_linked() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    // The only view of the key is in a dialog: another layout root.
    let mut ops = vec![
        set(4, Prop::SharedElement(None)),
        Op::Create {
            id: 20,
            tag: Tag::Modal,
        },
    ];
    ops.extend(view(
        21,
        20,
        &[("width", Number(30.0)), ("height", Number(30.0))],
    ));
    ops.extend([
        set(21, Prop::SharedElement(Some("photo".into()))),
        Op::Insert {
            parent: 1,
            child: 20,
            before: None,
        },
    ]);
    commit(&mut c, ops);
    let batch = push_hero(&mut c, ScreenAnimation::Shared);
    assert!(
        links_sent(&batch, 5).iter().all(Vec::is_empty),
        "{:?}",
        links_sent(&batch, 5)
    );
}

#[test]
fn a_source_taken_out_drops_the_link_and_put_back_restores_it() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // Kept by the app, out of the window.
    let batch = commit(
        &mut c,
        vec![Op::Remove {
            parent: 3,
            child: 4,
        }],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
    let batch = commit(
        &mut c,
        vec![Op::Insert {
            parent: 3,
            child: 4,
            before: None,
        }],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![HeroLink::new(6, 4)]]);
}

/// [`hero_scene`] with an avatar (20, 30×5) in the page's header row, not
/// in the thumbnail, and page 5 pushed over it with an avatar (22,
/// 100×20) inside its photo: the batch that keys the photo's avatar.
fn nested_avatar(c: &mut Core<FakeEngine>) -> MountBatch {
    use StyleValue::Number;
    hero_scene(c);
    let mut ops = view(20, 3, &[("width", Number(30.0)), ("height", Number(5.0))]);
    ops.push(set(20, Prop::SharedElement(Some("avatar".into()))));
    commit(c, ops);
    push_hero(c, ScreenAnimation::Shared);
    let mut ops = view(22, 6, &[("width", Number(100.0)), ("height", Number(20.0))]);
    ops.push(set(22, Prop::SharedElement(Some("avatar".into()))));
    commit(c, ops)
}

#[test]
fn a_nested_hero_going_back_outside_the_outer_source_is_linked_above_it() {
    let mut c = core();
    let batch = nested_avatar(&mut c);
    // It flies on its own, above the photo it shows in, though its
    // source is smaller: the photo's picture leaves it out.
    assert_eq!(
        links_sent(&batch, 5),
        vec![vec![HeroLink::new(6, 4), HeroLink::new(22, 20)]]
    );
}

#[test]
fn the_app_popping_a_nested_hero_lifts_its_source_above_the_outer_one() {
    let mut c = core();
    nested_avatar(&mut c);
    // The core's own pop: the avatar comes back from inside the photo, the
    // thumbnail from the photo. The avatar starts over the thumbnail,
    // which ends larger, and stays over it.
    let batch = pop_hero(&mut c);
    for id in [4, 20] {
        assert!(
            animated_frames(&batch)
                .iter()
                .any(|&(v, t)| v == id && t.is_some()),
            "{id} moves: {:?}",
            batch.items
        );
    }
    let z = |v: NodeId| c.nodes[c.key(v).unwrap() as usize].z_index;
    assert!(z(20) > z(4), "{} {}", z(20), z(4));
}

#[test]
fn a_nested_hero_s_source_ending_as_large_still_lifts_above_the_outer_one() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    // Below: an avatar as large as the thumbnail (40×40), before it in the
    // page, so the tree alone would put it under.
    let below = vec![
        Op::Create {
            id: 20,
            tag: Tag::View,
        },
        style_op(20, &[("width", Number(40.0)), ("height", Number(40.0))]),
        set(20, Prop::SharedElement(Some("avatar".into()))),
        Op::Insert {
            parent: 3,
            child: 20,
            before: Some(4),
        },
    ];
    commit(&mut c, below);
    push_hero(&mut c, ScreenAnimation::Shared);
    let mut above = view(22, 6, &[("width", Number(100.0)), ("height", Number(20.0))]);
    above.push(set(22, Prop::SharedElement(Some("avatar".into()))));
    commit(&mut c, above);
    let batch = pop_hero(&mut c);
    assert!(
        animated_frames(&batch)
            .iter()
            .any(|&(v, t)| v == 20 && t.is_some()),
        "{:?}",
        batch.items
    );
    let z = |v: NodeId| c.nodes[c.key(v).unwrap() as usize].z_index;
    assert!(z(20) > z(4), "{} {}", z(20), z(4));
}

/// Every forest of `n` moves, each one's parent (if any) before it.
fn forests(n: usize) -> Vec<Vec<Option<usize>>> {
    fn grow(n: usize, parents: &mut Vec<Option<usize>>, out: &mut Vec<Vec<Option<usize>>>) {
        let at = parents.len();
        if at == n {
            out.push(parents.clone());
            return;
        }
        for p in std::iter::once(None).chain((0..at).map(Some)) {
            parents.push(p);
            grow(n, parents, out);
            parents.pop();
        }
    }
    let mut out = Vec::new();
    grow(n, &mut Vec::new(), &mut out);
    out
}

/// Whether move `i` is inside move `j` in the forest `parents`.
fn holds(parents: &[Option<usize>], i: usize, j: usize) -> bool {
    let mut a = parents[i];
    while let Some(p) = a {
        if p == j {
            return true;
        }
        a = parents[p];
    }
    false
}

/// Every forest of up to five moves (each one's parent before it), with
/// sizes of two values: each one stacks above all it shows inside, and
/// those inside one view (or inside none) stack by size, equal ones in
/// their given order.
#[test]
fn stacking_puts_each_one_above_what_holds_it_and_peers_by_size() {
    use super::super::shared::stacking;
    let mut cases = 0;
    for n in 1..=5 {
        for parents in forests(n) {
            let holds = |i: usize, j: usize| holds(&parents, i, j);
            for sizes in 0..1u32 << n {
                let areas: Vec<f32> = (0..n).map(|i| 1.0 + ((sizes >> i) & 1) as f32).collect();
                let order = stacking(&areas, |a, b| a.cmp(&b), holds);
                let mut at = vec![usize::MAX; n];
                for (place, &i) in order.iter().enumerate() {
                    at[i] = place;
                }
                assert!(at.iter().all(|&p| p < n), "{parents:?} {areas:?} {order:?}");
                for i in 0..n {
                    for j in 0..n {
                        if holds(i, j) {
                            assert!(at[i] > at[j], "{parents:?} {areas:?} {order:?}");
                        }
                        let peers = i < j && parents[i] == parents[j];
                        if peers {
                            assert_eq!(
                                at[i] < at[j],
                                areas[i] <= areas[j],
                                "{parents:?} {areas:?} {order:?}"
                            );
                        }
                    }
                }
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 2 + 2 * 4 + 6 * 8 + 24 * 16 + 120 * 32);
}

/// Every forest of up to five moves with sizes of two values, equal ones
/// in their given order (the tree's): the values the core lifts them to,
/// views of one value going in that order natively, stack them as
/// [`stacking`] orders them, as the hero links list them.
#[test]
fn lift_ranks_draw_moves_in_the_order_they_stack() {
    use super::super::shared::{lift_ranks, stacking};
    for n in 1..=5 {
        for parents in forests(n) {
            let holds = |i: usize, j: usize| holds(&parents, i, j);
            for sizes in 0..1u32 << n {
                let areas: Vec<f32> = (0..n).map(|i| 1.0 + ((sizes >> i) & 1) as f32).collect();
                let order = stacking(&areas, |a, b| a.cmp(&b), holds);
                let ranks = lift_ranks(&order, &areas, holds);
                let mut drawn: Vec<usize> = (0..n).collect();
                drawn.sort_by_key(|&i| (ranks[i], i));
                assert_eq!(drawn, order, "{parents:?} {areas:?} {ranks:?}");
            }
        }
    }
}

/// [`hero_scene`] with sources x (80) and y (81) on the first page, sides
/// `x` and `y`, and page 5 pushed with heroes x (82) and y (83), both
/// 30×30 inside its photo: the batch that keys them.
fn two_inside_the_photo(c: &mut Core<FakeEngine>, x: f32, y: f32) -> MountBatch {
    use StyleValue::Number;
    hero_scene(c);
    let mut ops = Vec::new();
    for (id, side, key) in [(80, x, "x"), (81, y, "y")] {
        ops.extend(view(
            id,
            3,
            &[("width", Number(side)), ("height", Number(side))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    commit(c, ops);
    push_hero(c, ScreenAnimation::Shared);
    let mut ops = Vec::new();
    for (id, key) in [(82, "x"), (83, "y")] {
        ops.extend(view(
            id,
            6,
            &[("width", Number(30.0)), ("height", Number(30.0))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    commit(c, ops)
}

#[test]
fn heroes_inside_one_hero_stack_above_it_by_their_sources_sizes() {
    // x's source the smaller, then the two the same size (x's first in the
    // tree), then y's the smaller: the smaller lower, equal ones in tree
    // order.
    for (x, y, last) in [(10.0, 20.0, 83), (15.0, 15.0, 83), (20.0, 10.0, 82)] {
        let mut c = core();
        let batch = two_inside_the_photo(&mut c, x, y);
        let first = if last == 83 { 82 } else { 83 };
        let source = |hero: NodeId| hero - 2;
        assert_eq!(
            links_sent(&batch, 5),
            vec![vec![
                HeroLink::new(6, 4),
                HeroLink::new(first, source(first)),
                HeroLink::new(last, source(last)),
            ]],
            "{x} {y}"
        );
    }
}

#[test]
fn the_app_popping_heroes_inside_one_lifts_their_sources_by_size() {
    for (x, y) in [(10.0, 20.0), (15.0, 15.0), (20.0, 10.0)] {
        let mut c = core();
        two_inside_the_photo(&mut c, x, y);
        let batch = pop_hero(&mut c);
        let z = |v: NodeId| c.nodes[c.key(v).unwrap() as usize].z_index;
        // Both over the thumbnail they started in; the one ending larger
        // over the other, equal ones in one value (the tree's order, as
        // their links).
        assert!(z(80) > z(4) && z(81) > z(4), "{x} {y} {:?}", batch.items);
        match x.total_cmp(&y) {
            std::cmp::Ordering::Less => assert!(z(81) > z(80), "{x} {y}"),
            std::cmp::Ordering::Equal => assert_eq!(z(81), z(80), "{x} {y}"),
            std::cmp::Ordering::Greater => assert!(z(80) > z(81), "{x} {y}"),
        }
    }
}

/// The photo (6, from the thumbnail 4) holds a panel (84, its source 85
/// elsewhere on page 3, `panel` on a side) that holds an avatar (86, its
/// source 87 inside the thumbnail, `avatar` on a side).
fn a_panel_moving_out_of_the_photo(
    c: &mut Core<FakeEngine>,
    panel: f32,
    avatar: f32,
) -> MountBatch {
    use StyleValue::Number;
    hero_scene(c);
    let mut ops = view(
        85,
        3,
        &[("width", Number(panel)), ("height", Number(panel))],
    );
    ops.push(set(85, Prop::SharedElement(Some("panel".into()))));
    ops.extend(view(
        87,
        4,
        &[("width", Number(avatar)), ("height", Number(avatar))],
    ));
    ops.push(set(87, Prop::SharedElement(Some("avatar".into()))));
    commit(c, ops);
    push_hero(c, ScreenAnimation::Shared);
    let mut ops = view(84, 6, &[("width", Number(50.0)), ("height", Number(50.0))]);
    ops.push(set(84, Prop::SharedElement(Some("panel".into()))));
    ops.extend(view(
        86,
        84,
        &[("width", Number(20.0)), ("height", Number(20.0))],
    ));
    ops.push(set(86, Prop::SharedElement(Some("avatar".into()))));
    commit(c, ops)
}

/// An avatar going back inside the photo that holds it is carried by it,
/// though it showed in a panel that leaves the photo: the links leave it
/// out, and the core lifts the panel's source above the thumbnail and not
/// the avatar's, as the links stack them.
#[test]
fn an_avatar_carried_back_in_the_photo_stays_out_of_the_panel_leaving_it() {
    use super::super::shared::is_lifted as lifted;
    // The panel's source the smallest, between or the largest of the
    // three.
    for (panel, avatar) in [(8.0, 10.0), (12.0, 10.0), (30.0, 10.0)] {
        let mut c = core();
        let batch = a_panel_moving_out_of_the_photo(&mut c, panel, avatar);
        assert_eq!(
            links_sent(&batch, 5),
            vec![vec![HeroLink::new(6, 4), HeroLink::new(84, 85)]],
            "{panel}"
        );
        let batch = pop_hero(&mut c);
        let z = |v: NodeId| c.nodes[c.key(v).unwrap() as usize].z_index;
        assert!(z(85) > z(4) && lifted(z(4)), "{panel} {:?}", batch.items);
        assert!(!lifted(z(87)), "{panel} {:?}", batch.items);
    }
}

/// The nesting the core stacks its moves by: one carried by another (in
/// that one at both ends) stays out of it, so that the photo, the panel
/// leaving it and the avatar it carries stack as the links do, whatever
/// their sizes, and every one starting inside another is above it.
#[test]
fn a_view_carried_by_one_stays_out_of_the_nesting_of_the_others() {
    use super::super::shared::{stacking, starting_inside};
    // The photo, the panel that showed in it, the avatar that showed in
    // the panel and ends in the photo.
    let (photo, panel, avatar) = (0, 1, 2);
    let showed_in = |i, j| matches!((i, j), (1, 0) | (2, 1) | (2, 0));
    let ends_in = |i, j| (i, j) == (avatar, photo);
    for sizes in 0..27 {
        let areas: Vec<f32> = (0..3).map(|i| (sizes / 3usize.pow(i) % 3) as f32).collect();
        let inside = starting_inside(3, showed_in, ends_in);
        let order = stacking(&areas, |a, b| a.cmp(&b), &inside);
        let at = |v: usize| order.iter().position(|&o| o == v).unwrap();
        for i in 0..3 {
            for j in 0..3 {
                assert!(!inside(i, j) || at(i) > at(j), "{areas:?} {order:?}");
            }
        }
        assert!(!inside(avatar, panel) && !inside(avatar, photo));
        assert!(at(panel) > at(photo), "{areas:?} {order:?}");
    }
}

#[test]
fn heroes_nested_in_heroes_stack_above_them_and_others_keep_their_order() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    // Below, side by side in the page: sources a (60×60), b (40×40), c
    // (20×20) and d (30×30), none inside another.
    let mut ops = Vec::new();
    for (id, side, key) in [
        (60, 60.0, "a"),
        (61, 40.0, "b"),
        (62, 20.0, "c"),
        (63, 30.0, "d"),
    ] {
        ops.extend(view(
            id,
            3,
            &[("width", Number(side)), ("height", Number(side))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    commit(&mut c, ops);
    push_hero(&mut c, ScreenAnimation::Shared);
    // Above: c inside b inside a, in the photo; d on its own.
    let mut ops = Vec::new();
    for (id, parent, side, key) in [
        (70, 6, 150.0, "a"),
        (71, 70, 100.0, "b"),
        (72, 71, 50.0, "c"),
        (73, 5, 30.0, "d"),
    ] {
        ops.extend(view(
            id,
            parent,
            &[("width", Number(side)), ("height", Number(side))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    let batch = commit(&mut c, ops);
    // By their sources' sizes: c, d, the thumbnail and b (40×40 both, the
    // first in the tree first), a. Each one inside another goes above it, the rest
    // keep their order: d, the photo, then a, b and c in it (a is in the
    // photo, its source not in the thumbnail).
    assert_eq!(
        links_sent(&batch, 5),
        vec![vec![
            HeroLink::new(73, 63),
            HeroLink::new(6, 4),
            HeroLink::new(70, 60),
            HeroLink::new(71, 61),
            HeroLink::new(72, 62),
        ]]
    );
}

#[test]
fn a_hero_page_put_back_with_its_stack_looks_for_its_links_again() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    // The whole stack is taken out (kept), and the source renamed while
    // it is out.
    commit(
        &mut c,
        vec![Op::Remove {
            parent: 1,
            child: 2,
        }],
    );
    let batch = commit(
        &mut c,
        vec![set(4, Prop::SharedElement(Some("other".into())))],
    );
    assert!(links_sent(&batch, 5).is_empty());
    // Back: the page sends what changed meanwhile.
    let batch = commit(
        &mut c,
        vec![Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        }],
    );
    assert_eq!(links_sent(&batch, 5), vec![vec![]]);
}

/// Whether `a` draws over `b` natively: in the view holding both, by
/// `zIndex`, then in tree order.
fn draws_over(c: &Core<FakeEngine>, a: NodeId, b: NodeId) -> bool {
    let chain = |v: NodeId| {
        let mut k = c.key(v).unwrap();
        let mut out = vec![k];
        while c.nodes[k as usize].parent != NO_KEY {
            k = c.nodes[k as usize].parent;
            out.push(k);
        }
        out.reverse();
        out
    };
    let (ca, cb) = (chain(a), chain(b));
    let at = ca.iter().zip(&cb).take_while(|(x, y)| x == y).count();
    let siblings = &c.nodes[ca[at - 1] as usize].children;
    let rank = |k: Key| {
        (
            c.nodes[k as usize].z_index,
            siblings.iter().position(|&s| s == k),
        )
    };
    rank(ca[at]) > rank(cb[at])
}

/// Sources of one size whose keys run against the tree (b, made after a,
/// is put before it): their heroes are linked in tree order, the order the
/// core's own pop draws them in.
#[test]
fn heroes_of_sources_the_same_size_stack_in_tree_order_not_key_order() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    let mut ops = view(90, 3, &[("width", Number(20.0)), ("height", Number(20.0))]);
    ops.push(set(90, Prop::SharedElement(Some("a".into()))));
    ops.extend([
        Op::Create {
            id: 91,
            tag: Tag::View,
        },
        style_op(91, &[("width", Number(20.0)), ("height", Number(20.0))]),
        set(91, Prop::SharedElement(Some("b".into()))),
        Op::Insert {
            parent: 3,
            child: 91,
            before: Some(90),
        },
    ]);
    commit(&mut c, ops);
    assert!(c.key(90).unwrap() < c.key(91).unwrap());
    push_hero(&mut c, ScreenAnimation::Shared);
    let mut ops = Vec::new();
    for (id, key) in [(92, "a"), (93, "b")] {
        ops.extend(view(
            id,
            5,
            &[("width", Number(30.0)), ("height", Number(30.0))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    let batch = commit(&mut c, ops);
    assert_eq!(
        links_sent(&batch, 5),
        vec![vec![
            HeroLink::new(93, 91),
            HeroLink::new(92, 90),
            HeroLink::new(6, 4),
        ]]
    );
    let batch = pop_hero(&mut c);
    assert!(draws_over(&c, 90, 91), "{:?}", batch.items);
    assert!(draws_over(&c, 4, 90), "{:?}", batch.items);
}

/// Sources u and j of one size, i smaller, on the first page, u first in
/// the tree and one of u and j deeper (in a view of its own, 99); page 5
/// pushed with heroes j (95, holding i, 96) and u (97). The batch that keys
/// the heroes.
fn equal_sizes_and_one_inside(c: &mut Core<FakeEngine>, u_deeper: bool) -> MountBatch {
    use StyleValue::Number;
    hero_scene(c);
    let mut ops = Vec::new();
    let (u_in, j_in) = if u_deeper { (99, 3) } else { (3, 99) };
    for (id, parent, key) in [(98, u_in, "u"), (94, j_in, "j")] {
        if parent == 99 {
            ops.extend(view(99, 3, &[]));
        }
        ops.extend(view(
            id,
            parent,
            &[("width", Number(30.0)), ("height", Number(30.0))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    ops.extend(view(
        89,
        3,
        &[("width", Number(10.0)), ("height", Number(10.0))],
    ));
    ops.push(set(89, Prop::SharedElement(Some("i".into()))));
    commit(c, ops);
    push_hero(c, ScreenAnimation::Shared);
    let mut ops = Vec::new();
    for (id, parent, side, key) in [(95, 5, 50.0, "j"), (96, 95, 20.0, "i"), (97, 5, 50.0, "u")] {
        ops.extend(view(
            id,
            parent,
            &[("width", Number(side)), ("height", Number(side))],
        ));
        ops.push(set(id, Prop::SharedElement(Some(key.into()))));
    }
    commit(c, ops)
}

/// With i starting inside j and moving on its own, j and u, of one size,
/// still stack in tree order (u first), in the links and in the core's own
/// pop, whichever of them is deeper.
#[test]
fn heroes_the_same_size_keep_tree_order_with_one_inside_another() {
    for u_deeper in [true, false] {
        let mut c = core();
        let batch = equal_sizes_and_one_inside(&mut c, u_deeper);
        assert_eq!(
            links_sent(&batch, 5),
            vec![vec![
                HeroLink::new(97, 98),
                HeroLink::new(95, 94),
                HeroLink::new(96, 89),
                HeroLink::new(6, 4),
            ]],
            "{u_deeper}"
        );
        let batch = pop_hero(&mut c);
        assert!(draws_over(&c, 94, 98), "{u_deeper} {:?}", batch.items);
        assert!(draws_over(&c, 89, 94), "{u_deeper} {:?}", batch.items);
    }
}

#[test]
fn a_mark_is_spent_by_taking_the_page_out_while_no_view_has_a_key() {
    let mut c = core();
    hero_scene(&mut c);
    push_hero(&mut c, ScreenAnimation::Shared);
    c.heroes_returned(5);
    // Every key goes, then the page is taken out (kept): the pop the mark
    // was for.
    commit(
        &mut c,
        vec![
            set(4, Prop::SharedElement(None)),
            set(6, Prop::SharedElement(None)),
        ],
    );
    commit(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 5,
        }],
    );
    assert!(c.shared.returned.is_empty());
    // Pushed again with its keys back, then popped by the app: the
    // thumbnail comes back from the photo.
    commit(
        &mut c,
        vec![
            set(4, Prop::SharedElement(Some("photo".into()))),
            set(6, Prop::SharedElement(Some("photo".into()))),
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    let batch = pop_hero(&mut c);
    assert!(flies_back(&batch), "{:?}", batch.items);
}

/// Pushes page 9 over page 5 with a view 10 (100×100): on a hero page
/// keyed `key`, or on a plain page without a key.
fn push_page_over_the_hero(c: &mut Core<FakeEngine>, key: Option<&str>) {
    use StyleValue::Number;
    let mut ops = vec![Op::Create {
        id: 9,
        tag: Tag::Screen,
    }];
    ops.extend(view(
        10,
        9,
        &[("width", Number(100.0)), ("height", Number(100.0))],
    ));
    if let Some(key) = key {
        ops.extend([
            set(
                9,
                Prop::Screen(ScreenProp::Animation(ScreenAnimation::Shared)),
            ),
            set(10, Prop::SharedElement(Some(key.into()))),
        ]);
    }
    ops.push(Op::Insert {
        parent: 2,
        child: 9,
        before: None,
    });
    commit(c, ops);
}

/// The photo of page 5 never showed under the page on top, which has no
/// hero of its key: the thumbnail comes back from nowhere when the app
/// pops both (whichever first), or page 5 alone, as when the platform
/// pops them.
#[test]
fn a_source_comes_back_from_no_hero_of_a_page_that_did_not_show() {
    for top in [None, Some("other"), Some("photo")] {
        for first in [Some(9), Some(5), None] {
            if top == Some("photo") && first.is_some() {
                continue;
            }
            let mut c = core();
            hero_scene(&mut c);
            push_hero(&mut c, ScreenAnimation::Shared);
            push_page_over_the_hero(&mut c, top);
            let batch = match first {
                Some(first) => pop_both(&mut c, first == 9),
                None => commit(
                    &mut c,
                    vec![
                        Op::Remove {
                            parent: 2,
                            child: 5,
                        },
                        Op::Release { id: 6 },
                        Op::Release { id: 5 },
                    ],
                ),
            };
            assert!(!flies_back(&batch), "{top:?} {first:?} {:?}", batch.items);
        }
    }
}

/// Pushes plain page 20 onto stack 2, holding stack 21 with hero page 22
/// and its photo 23 (200×200), keyed `photo`; with `covered`, plain page 24
/// goes on top of page 20.
fn hero_page_in_a_page(c: &mut Core<FakeEngine>, covered: bool) {
    use StyleValue::Number;
    let mut ops = vec![
        Op::Create {
            id: 20,
            tag: Tag::Screen,
        },
        Op::Create {
            id: 21,
            tag: Tag::Stack,
        },
        style_op(21, &[("flex", Number(1.0))]),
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
    ];
    if covered {
        ops.extend([
            Op::Create {
                id: 24,
                tag: Tag::Screen,
            },
            Op::Insert {
                parent: 2,
                child: 24,
                before: None,
            },
        ]);
    }
    commit(c, ops);
    push_hero_page(c, 21, 22, 23, 200.0);
}

/// A hero page on top of its own stack shows only while the page that
/// stack is on shows too: the app taking out the outer page, or the hero
/// page alone, moves the thumbnail back only when nothing covers the outer
/// page.
#[test]
fn a_hero_page_in_a_covered_page_moves_no_source_back() {
    for covered in [true, false] {
        for outer in [true, false] {
            let mut c = core();
            hero_scene(&mut c);
            hero_page_in_a_page(&mut c, covered);
            let (parent, child) = if outer { (2, 20) } else { (21, 22) };
            let mut ops = vec![Op::Remove { parent, child }];
            ops.extend([Op::Release { id: 23 }, Op::Release { id: 22 }]);
            if outer {
                ops.extend([Op::Release { id: 21 }, Op::Release { id: 20 }]);
            }
            let batch = commit(&mut c, ops);
            assert_eq!(
                flies_back(&batch),
                !covered,
                "{covered} {outer}: {:?}",
                batch.items
            );
        }
    }
}

/// Every page of stack 30 came in with the update that pops the hero page:
/// none showed, and the thumbnail stays.
#[test]
fn a_hero_page_put_back_and_popped_in_one_update_moves_no_source_back() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    commit(
        &mut c,
        vec![
            Op::Create {
                id: 30,
                tag: Tag::Stack,
            },
            style_op(30, &[("flex", Number(1.0))]),
            Op::Insert {
                parent: 1,
                child: 30,
                before: None,
            },
        ],
    );
    push_hero_page(&mut c, 30, 31, 32, 100.0);
    // Taken out and kept, then put back and popped in one update.
    commit(
        &mut c,
        vec![Op::Remove {
            parent: 30,
            child: 31,
        }],
    );
    let batch = commit(
        &mut c,
        vec![
            Op::Insert {
                parent: 30,
                child: 31,
                before: None,
            },
            Op::Remove {
                parent: 30,
                child: 31,
            },
            Op::Release { id: 32 },
            Op::Release { id: 31 },
        ],
    );
    assert!(!flies_back(&batch), "{:?}", batch.items);
}

/// The thumbnail is made again in the update that takes out a hero page
/// that moves nothing back (covered, or popped by the platform): the new
/// one pairs with the old thumbnail, never with that page's photo.
#[test]
fn a_source_made_again_pairs_with_no_hero_that_moves_nothing_back() {
    use StyleValue::Number;
    for marked in [false, true] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        if marked {
            c.heroes_returned(5);
        } else {
            push_page_over_the_hero(&mut c, None);
        }
        let mut ops = vec![
            Op::Remove {
                parent: 2,
                child: 5,
            },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
            Op::Remove {
                parent: 3,
                child: 4,
            },
            Op::Release { id: 4 },
        ];
        ops.extend(view(
            7,
            3,
            &[
                ("width", Number(40.0)),
                ("height", Number(40.0)),
                ("marginLeft", Number(10.0)),
                ("marginTop", Number(20.0)),
            ],
        ));
        ops.push(set(7, Prop::SharedElement(Some("photo".into()))));
        let batch = commit(&mut c, ops);
        assert!(
            !frames_of(&batch, 7).contains(&rect(0.0, 44.0, 200.0, 200.0)),
            "{marked}: {:?}",
            batch.items
        );
    }
}

/// The update that takes out a hero page that moves nothing back (covered
/// by page 9, or popped by the platform) pushes hero page 30 too: its photo
/// 31 grows out of the source the user sees under it (view 10 on page 9,
/// or the thumbnail), never stays put for the hero taken out. With
/// `dialog`, a view of the key also leaves a dialog on page 9, another
/// root, which pairs with nothing on the page either.
#[test]
fn a_pushed_hero_grows_from_its_source_past_a_hero_that_moves_nothing_back() {
    use StyleValue::Number;
    for (marked, dialog) in [(false, false), (true, false), (false, true)] {
        let mut c = core();
        hero_scene(&mut c);
        push_hero(&mut c, ScreenAnimation::Shared);
        let from = if marked {
            c.heroes_returned(5);
            rect(10.0, 64.0, 40.0, 40.0)
        } else {
            push_page_over_the_hero(&mut c, Some("photo"));
            rect(0.0, 44.0, 100.0, 100.0)
        };
        let mut ops = Vec::new();
        if dialog {
            let mut made = vec![Op::Create {
                id: 50,
                tag: Tag::Modal,
            }];
            made.extend(view(
                51,
                50,
                &[("width", Number(30.0)), ("height", Number(30.0))],
            ));
            made.extend([
                set(51, Prop::SharedElement(Some("photo".into()))),
                Op::Insert {
                    parent: 9,
                    child: 50,
                    before: None,
                },
            ]);
            commit(&mut c, made);
            ops.extend([
                Op::Remove {
                    parent: 50,
                    child: 51,
                },
                Op::Release { id: 51 },
            ]);
        }
        ops.extend([
            Op::Remove {
                parent: 2,
                child: 5,
            },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ]);
        ops.extend(hero_page_ops(2, 30, 31, 50.0));
        let batch = commit(&mut c, ops);
        assert_eq!(
            frames_of(&batch, 31).first(),
            Some(&from),
            "{marked} {dialog}: {:?}",
            batch.items
        );
    }
}

/// Three pages deep: page 20 on stack 2 holds stack 21, whose page 22
/// holds stack 25 with hero page 26 and its photo 27 (200×200). `cover`
/// puts a plain page over page 20 (on stack 2) or over page 22 (on stack
/// 21).
fn hero_page_two_pages_in(c: &mut Core<FakeEngine>, cover: Option<NodeId>) {
    use StyleValue::Number;
    let mut ops = Vec::new();
    for (stack, page, inner) in [(2, 20, 21), (21, 22, 25)] {
        ops.extend([
            Op::Create {
                id: page,
                tag: Tag::Screen,
            },
            Op::Create {
                id: inner,
                tag: Tag::Stack,
            },
            style_op(inner, &[("flex", Number(1.0))]),
            Op::Insert {
                parent: page,
                child: inner,
                before: None,
            },
            Op::Insert {
                parent: stack,
                child: page,
                before: None,
            },
        ]);
    }
    if let Some(stack) = cover {
        ops.extend([
            Op::Create {
                id: 24,
                tag: Tag::Screen,
            },
            Op::Insert {
                parent: stack,
                child: 24,
                before: None,
            },
        ]);
    }
    commit(c, ops);
    push_hero_page(c, 25, 26, 27, 200.0);
}

/// A hero page shows only while every page holding its stack does, however
/// deep: covering the outermost page alone, or the middle one, keeps the
/// thumbnail where it is when the app pops the hero page.
#[test]
fn a_hero_page_two_pages_in_shows_only_while_both_do() {
    for cover in [None, Some(2), Some(21)] {
        let mut c = core();
        hero_scene(&mut c);
        hero_page_two_pages_in(&mut c, cover);
        let batch = commit(
            &mut c,
            vec![
                Op::Remove {
                    parent: 25,
                    child: 26,
                },
                Op::Release { id: 27 },
                Op::Release { id: 26 },
            ],
        );
        assert_eq!(
            flies_back(&batch),
            cover.is_none(),
            "{cover:?}: {:?}",
            batch.items
        );
    }
}

/// Outer page 20, a hero page itself, is popped by the platform; the app
/// then takes it out with the hero page in it: that one never showed
/// after the pop, and the thumbnail stays.
#[test]
fn a_hero_page_in_a_page_the_platform_popped_moves_no_source_back() {
    for marked in [false, true] {
        let mut c = core();
        hero_scene(&mut c);
        hero_page_in_a_page(&mut c, false);
        commit(
            &mut c,
            vec![set(
                20,
                Prop::Screen(ScreenProp::Animation(ScreenAnimation::Shared)),
            )],
        );
        if marked {
            c.heroes_returned(20);
            assert_eq!(c.shared.returned, vec![20]);
        }
        let batch = commit(
            &mut c,
            vec![
                Op::Remove {
                    parent: 2,
                    child: 20,
                },
                Op::Release { id: 23 },
                Op::Release { id: 22 },
                Op::Release { id: 21 },
                Op::Release { id: 20 },
            ],
        );
        assert_eq!(flies_back(&batch), !marked, "{marked}: {:?}", batch.items);
    }
}

/// A dialog, or a `position: fixed` panel, on page 3 holds stack 41, with
/// page 42 and its thumbnail 43 (40×40), and hero page 44 pushed over it:
/// popping the hero page moves the thumbnail back even with page 3
/// covered, as either shows over every page.
#[test]
fn a_hero_page_in_a_dialog_or_a_fixed_panel_shows_with_the_page_under_it_covered() {
    use StyleValue::{Number, Str};
    for (fixed, covered) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut c = core();
        hero_scene(&mut c);
        let mut ops = if fixed {
            vec![
                Op::Create {
                    id: 40,
                    tag: Tag::View,
                },
                style_op(
                    40,
                    &[
                        ("position", Str("fixed")),
                        ("top", Number(0.0)),
                        ("left", Number(0.0)),
                        ("width", Number(320.0)),
                        ("height", Number(480.0)),
                    ],
                ),
            ]
        } else {
            vec![Op::Create {
                id: 40,
                tag: Tag::Modal,
            }]
        };
        ops.extend([
            Op::Create {
                id: 41,
                tag: Tag::Stack,
            },
            style_op(41, &[("flex", Number(1.0))]),
            Op::Insert {
                parent: 40,
                child: 41,
                before: None,
            },
            Op::Create {
                id: 42,
                tag: Tag::Screen,
            },
        ]);
        ops.extend(view(
            43,
            42,
            &[("width", Number(40.0)), ("height", Number(40.0))],
        ));
        ops.extend([
            set(43, Prop::SharedElement(Some("photo".into()))),
            Op::Insert {
                parent: 41,
                child: 42,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 40,
                before: None,
            },
        ]);
        commit(&mut c, ops);
        push_hero_page(&mut c, 41, 44, 45, 200.0);
        if covered {
            push_page_over_the_hero(&mut c, None);
        }
        let batch = commit(
            &mut c,
            vec![
                Op::Remove {
                    parent: 41,
                    child: 44,
                },
                Op::Release { id: 45 },
                Op::Release { id: 44 },
            ],
        );
        assert_eq!(
            frames_of(&batch, 43),
            vec![rect(0.0, 44.0, 200.0, 200.0), rect(0.0, 44.0, 40.0, 40.0)],
            "{fixed} {covered}: {:?}",
            batch.items
        );
    }
}
