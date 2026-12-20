//! `sharedScope`: shared element keys pair, and hero and zoom pages find
//! their sources, only within one scope.

use super::*;

fn scope_op(id: NodeId, scope: Option<&str>) -> Op {
    Op::SetProp {
        id,
        prop: Prop::SharedScope(scope.map(Into::into)),
    }
}

/// [`shared_scene`] with a second keyed box (9, 20×20) in the second
/// cell, at (50, 30) in the window, and the cells in scopes `a` (4) and
/// `b` (6).
fn scoped_scene(c: &mut Core<FakeEngine>) {
    use StyleValue::Number;
    shared_scene(c);
    apply(
        c,
        vec![
            Op::Create {
                id: 9,
                tag: Tag::View,
            },
            style_op(9, &[("width", Number(20.0)), ("height", Number(20.0))]),
            Op::SetProp {
                id: 9,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 6,
                child: 9,
                before: None,
            },
            scope_op(4, Some("a")),
            scope_op(6, Some("b")),
        ],
    );
    c.commit().unwrap();
}

/// Both boxes go; a new box (10, 40×40) keyed `photo` comes into the
/// second cell, its own scope `own`.
fn replace_both(c: &mut Core<FakeEngine>, own: Option<&str>) -> MountBatch {
    use StyleValue::Number;
    let mut ops = vec![
        Op::Remove {
            parent: 4,
            child: 8,
        },
        Op::Release { id: 8 },
        Op::Remove {
            parent: 6,
            child: 9,
        },
        Op::Release { id: 9 },
        Op::Create {
            id: 10,
            tag: Tag::View,
        },
        style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
        Op::SetProp {
            id: 10,
            prop: Prop::SharedElement(Some("photo".into())),
        },
    ];
    if own.is_some() {
        ops.push(scope_op(10, own));
    }
    ops.push(Op::Insert {
        parent: 6,
        child: 10,
        before: None,
    });
    apply(c, ops);
    c.commit().unwrap()
}

#[test]
fn a_shared_element_pairs_with_the_view_of_its_key_in_its_scope() {
    // In the second cell's scope (`b`): it starts where box 9 showed
    // (50, 30 in the window, so 0, 30 in the cell), whatever the order of
    // the views leaving.
    let mut c = core();
    scoped_scene(&mut c);
    let batch = replace_both(&mut c, None);
    assert_eq!(
        frames_of(&batch, 10),
        vec![rect(0.0, 30.0, 20.0, 20.0), rect(0.0, 30.0, 40.0, 40.0)]
    );
    // Its own scope wins over the cell's: it starts where box 8 showed
    // (0, 10 in the window).
    let mut c = core();
    scoped_scene(&mut c);
    let batch = replace_both(&mut c, Some("a"));
    assert_eq!(
        frames_of(&batch, 10),
        vec![rect(-50.0, 10.0, 20.0, 20.0), rect(0.0, 30.0, 40.0, 40.0)]
    );
    // A scope neither box is in: it pairs with none, and is placed at
    // once.
    let mut c = core();
    scoped_scene(&mut c);
    let batch = replace_both(&mut c, Some("c"));
    assert_eq!(frames_of(&batch, 10), vec![rect(0.0, 30.0, 40.0, 40.0)]);
}

#[test]
fn a_shared_element_with_no_scope_does_not_pair_with_a_scoped_one() {
    let mut c = core();
    shared_scene(&mut c);
    apply(&mut c, vec![scope_op(4, Some("a"))]);
    c.commit().unwrap();
    let batch = move_shared(&mut c, Some("photo"));
    assert_eq!(frames_of(&batch, 10), vec![rect(0.0, 30.0, 40.0, 40.0)]);
}

/// Changing a scope moves nothing, mounts nothing, and only the key's
/// next pairing sees it.
#[test]
fn setting_a_scope_mounts_and_moves_nothing() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    for scope in [Some("a"), Some("b"), None] {
        apply(&mut c, vec![scope_op(8, scope), scope_op(4, scope)]);
        let items = c.commit().map(|b| b.items).unwrap_or_default();
        assert!(items.is_empty(), "{scope:?}: {items:?}");
    }
    // Let go: it pairs as before.
    let batch = move_shared(&mut c, Some("photo"));
    assert_eq!(
        frames_of(&batch, 10),
        vec![rect(-50.0, 10.0, 20.0, 20.0), rect(0.0, 30.0, 40.0, 40.0)]
    );
    assert!(c.shared.scopes.is_empty());
}

/// Without scopes nothing changes: a move mounts the same items whether
/// no scope is set or one holds both ends, and a released scope is
/// forgotten.
#[test]
fn a_scope_around_both_ends_mounts_what_no_scope_does() {
    let plain = {
        let mut c = core();
        shared_scene(&mut c);
        c.commit().unwrap();
        move_shared(&mut c, Some("photo"))
    };
    let scoped = {
        let mut c = core();
        shared_scene(&mut c);
        apply(&mut c, vec![scope_op(2, Some("row"))]);
        let first = c.commit().unwrap();
        // The same first batch as without it: a scope sends nothing.
        let mut bare = core();
        shared_scene(&mut bare);
        assert_eq!(
            format!("{:?}", first.items),
            format!("{:?}", bare.commit().unwrap().items)
        );
        let batch = move_shared(&mut c, Some("photo"));
        apply(
            &mut c,
            vec![
                Op::Remove {
                    parent: 1,
                    child: 2,
                },
                Op::Release { id: 2 },
            ],
        );
        c.commit().unwrap();
        assert!(c.shared.scopes.is_empty(), "{:?}", c.shared.scopes);
        batch
    };
    assert_eq!(format!("{:?}", plain.items), format!("{:?}", scoped.items));
}

/// A stack (2) whose page 3 holds two groups, `recent` (30) and
/// `favorites` (31), each with a thumbnail keyed `photo` (4 and 7, 40×40),
/// one under the other.
fn two_groups_scene(c: &mut Core<FakeEngine>) {
    use StyleValue::Number;
    let thumb = [
        ("width", Number(40.0)),
        ("height", Number(40.0)),
        ("marginLeft", Number(10.0)),
        ("marginTop", Number(20.0)),
    ];
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Stack,
        },
        style_op(2, &[("flex", Number(1.0))]),
        Op::Create {
            id: 3,
            tag: Tag::Screen,
        },
    ];
    for (group, scope, view) in [(30, "recent", 4), (31, "favorites", 7)] {
        ops.extend([
            Op::Create {
                id: group,
                tag: Tag::View,
            },
            scope_op(group, Some(scope)),
            Op::Create {
                id: view,
                tag: Tag::View,
            },
            style_op(view, &thumb),
            Op::SetProp {
                id: view,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: group,
                child: view,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: group,
                before: None,
            },
        ]);
    }
    ops.extend([
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
    ]);
    apply(c, ops);
    c.commit().unwrap();
}

/// Pushes page 5 (`animation="shared"`, scope `scope`) holding the photo
/// 6 (200×200) keyed `photo`.
fn push_scoped_hero(c: &mut Core<FakeEngine>, scope: Option<&str>) -> MountBatch {
    use StyleValue::Number;
    apply(
        c,
        vec![
            Op::Create {
                id: 5,
                tag: Tag::Screen,
            },
            Op::SetProp {
                id: 5,
                prop: Prop::Screen(ScreenProp::Animation(crate::ScreenAnimation::Shared)),
            },
            scope_op(5, scope),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("width", Number(200.0)), ("height", Number(200.0))]),
            Op::SetProp {
                id: 6,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    c.commit().unwrap()
}

fn window_frame_of(c: &Core<FakeEngine>, id: NodeId) -> Bounds<Points> {
    c.window_frame_unclipped(c.key(id).unwrap()).unwrap()
}

#[test]
fn a_hero_grows_out_of_and_back_into_the_source_in_its_pages_scope() {
    let mut c = core();
    two_groups_scene(&mut c);
    let recent = window_frame_of(&c, 4);
    let favorites = window_frame_of(&c, 7);
    assert_ne!(recent, favorites);
    let batch = push_scoped_hero(&mut c, Some("favorites"));
    // It starts where the favorite shows (the page is at the window's
    // origin), whichever of the two the key table lists first.
    assert_eq!(
        frames_of(&batch, 6),
        vec![favorites, rect(0.0, 44.0, 200.0, 200.0)]
    );
    // Popped: the favorite comes back from where the photo showed; the
    // recent one does not move.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 5,
            },
            Op::Release { id: 6 },
            Op::Release { id: 5 },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frames_of(&batch, 7).len(), 2, "{:?}", batch.items);
    assert_eq!(
        frames_of(&batch, 7)[0].size,
        rect(0.0, 0.0, 200.0, 200.0).size
    );
    assert!(frames_of(&batch, 4).is_empty(), "{:?}", batch.items);
}

#[test]
fn a_hero_in_a_scope_nothing_below_has_fades_in_with_its_page() {
    for scope in [None, Some("other")] {
        let mut c = core();
        two_groups_scene(&mut c);
        let batch = push_scoped_hero(&mut c, scope);
        assert_eq!(
            frames_of(&batch, 6),
            vec![rect(0.0, 44.0, 200.0, 200.0)],
            "{scope:?}"
        );
    }
}

/// A view of the hero's key leaving another layout root (a dialog closing)
/// in the commit that pushes the hero page does not take the hero's
/// source from it: the hero still grows out of the view below.
#[test]
fn a_view_of_its_key_leaving_a_dialog_leaves_a_hero_its_source() {
    use StyleValue::Number;
    let mut c = core();
    hero_scene(&mut c);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 20,
                tag: Tag::Modal,
            },
            Op::Create {
                id: 21,
                tag: Tag::View,
            },
            style_op(21, &[("width", Number(30.0)), ("height", Number(30.0))]),
            Op::SetProp {
                id: 21,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 20,
                child: 21,
                before: None,
            },
            Op::Insert {
                parent: 1,
                child: 20,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert!(c.window_frame_unclipped(c.key(21).unwrap()).is_some());
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 1,
                child: 20,
            },
            Op::Release { id: 21 },
            Op::Release { id: 20 },
        ],
    );
    let batch = push_hero(&mut c, crate::ScreenAnimation::Shared);
    assert_eq!(
        frames_of(&batch, 6),
        vec![rect(10.0, 64.0, 40.0, 40.0), rect(0.0, 44.0, 200.0, 200.0)]
    );
}

#[test]
fn a_page_zooms_from_the_shared_element_in_its_scope() {
    let mut c = core();
    two_groups_scene(&mut c);
    let zoom_of = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ScreenConfig { id: 5, config } => Some(config.zoom_source),
            _ => None,
        })
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 5,
                tag: Tag::Screen,
            },
            Op::SetProp {
                id: 5,
                prop: Prop::Screen(ScreenProp::ZoomTransition(Some("photo".into()))),
            },
            scope_op(5, Some("favorites")),
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(zoom_of(&batch), Some(Some(7)));
    // The page's scope changes: it zooms from the other group's.
    apply(&mut c, vec![scope_op(5, Some("recent"))]);
    let batch = c.commit().unwrap();
    assert_eq!(zoom_of(&batch), Some(Some(4)));
    // A group's scope changes: no source is in the page's any more.
    apply(&mut c, vec![scope_op(30, Some("archive"))]);
    let batch = c.commit().unwrap();
    assert_eq!(zoom_of(&batch), Some(None));
    // No scope on the page: the keys in scopes are not its.
    apply(&mut c, vec![scope_op(5, None)]);
    let batch = c.commit().unwrap();
    assert_eq!(zoom_of(&batch), Some(None));
}
