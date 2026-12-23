use super::*;

const CLASSES: &str = "w-10 h-4 bg-red-500 first:bg-green-500 last:bg-blue-500 odd:pt-1 even:pb-2 only:px-3 last:text-white first:z-10 odd:pointer-events-none last:max-w-prose";

fn snapshot(c: &Core<FakeEngine>, children: &[Key]) -> Vec<String> {
    children
        .iter()
        .map(|&key| {
            let n = &c.nodes[key as usize];
            format!(
                "{:?}",
                (
                    n.id,
                    &n.view_style,
                    &n.text_style,
                    &n.class_props,
                    &n.rare().base_layout,
                    n.direction,
                    n.rtl,
                    n.z_index,
                    n.wants_fixed,
                )
            )
        })
        .collect()
}

// The ordinary resolver counts the actual sibling list while the
// parent's children moved (otherwise it takes the bits each child was
// last styled at). Compare the shared-position pass with that
// independent path.
fn check(c: &mut Core<FakeEngine>, parent: NodeId) {
    let parent = c.key(parent).unwrap();
    c.positions_changed(parent);
    let children = c.nodes[parent as usize].children.clone();
    let expected = snapshot(c, &children);
    let flags = c.nodes[parent as usize].positional;
    c.nodes[parent as usize].positional |= super::Positional::QUEUED;
    for &key in &children {
        if c.nodes[key as usize]
            .classes
            .as_ref()
            .is_some_and(|classes| classes.deps() & crate::tailwind::deps::POSITION != 0)
        {
            c.restyle(key);
        }
    }
    c.nodes[parent as usize].positional = flags;
    assert_eq!(snapshot(c, &children), expected);
}

/// What restyling each of `parent`'s children on its own (a hover, a
/// press) gives, taking the bits each was last styled at, is what
/// counting its siblings gives.
fn kept_positions_match_counted(c: &mut Core<FakeEngine>, parent: NodeId) {
    let parent = c.key(parent).unwrap();
    let children = c.nodes[parent as usize].children.clone();
    for &key in &children {
        c.restyle(key);
    }
    let kept = snapshot(c, &children);
    let flags = c.nodes[parent as usize].positional;
    c.nodes[parent as usize].positional |= super::Positional::QUEUED;
    for &key in &children {
        c.restyle(key);
    }
    c.nodes[parent as usize].positional = flags;
    assert_eq!(kept, snapshot(c, &children));
}

/// A child restyled on its own after its siblings moved takes the bits
/// its last styling counted: also one whose classes were cleared while
/// they moved, and given back after.
#[test]
fn a_child_restyled_on_its_own_keeps_its_counted_position() {
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    for id in [4, 6, 8] {
        child(&mut c, id, 2);
    }
    c.commit();
    c.apply(Op::Insert {
        parent: 2,
        child: 4,
        before: None,
    })
    .unwrap();
    c.commit();
    kept_positions_match_counted(&mut c, 2);
    // 6, first, loses its classes; a row comes before it; it gets them
    // back: second.
    c.apply(class_op(6, "")).unwrap();
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            class_op(10, CLASSES),
            Op::Insert {
                parent: 2,
                child: 10,
                before: Some(6),
            },
        ],
    );
    c.commit();
    c.apply(class_op(6, CLASSES)).unwrap();
    c.commit();
    kept_positions_match_counted(&mut c, 2);
}

/// An overlay given a hint becomes a tooltip's, which counts among no
/// siblings: the rows after it move up a place.
#[test]
fn an_overlay_given_a_hint_moves_its_siblings_up() {
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    child(&mut c, 4, 2);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::Overlay,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    child(&mut c, 8, 2);
    c.commit();
    let third = c.nodes[c.key(8).unwrap() as usize].position_used;
    c.apply(overlay_prop(
        6,
        crate::OverlayProp::Hint(Some(std::time::Duration::from_millis(300))),
    ))
    .unwrap();
    c.commit();
    assert_ne!(c.nodes[c.key(8).unwrap() as usize].position_used, third);
    kept_positions_match_counted(&mut c, 2);
}

/// Rows mounted one insert at a time have their positions looked at
/// once per parent before the commit styles them: the siblings looked
/// at grow with the rows, not with their square.
#[test]
fn positions_are_looked_at_once_per_parent_as_rows_mount() {
    let work = |rows: NodeId| {
        let mut c = core();
        view_with_classes(&mut c, 2, "");
        for i in 0..rows {
            let id = 10 + 2 * i;
            apply(
                &mut c,
                vec![
                    Op::Create { id, tag: Tag::View },
                    class_op(id, "w-10 h-4 odd:bg-red-500 last:bg-blue-500"),
                    Op::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    },
                ],
            );
        }
        c.commit();
        c.components.position_work.get()
    };
    let (few, many) = (work(400), work(1_600));
    // Four times the rows: about four times the work (sixteen before).
    assert!(
        many <= few * 6,
        "{few} siblings looked at for 400 rows, {many} for 1,600"
    );
}

fn child(c: &mut Core<FakeEngine>, id: NodeId, parent: NodeId) {
    apply(
        c,
        vec![
            Op::Create { id, tag: Tag::View },
            class_op(id, CLASSES),
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ],
    );
    check(c, parent);
}

#[test]
fn shared_positions_match_individual_resolution_after_tree_edits() {
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    view_with_classes(&mut c, 100, "");
    for id in [4, 6, 8, 10] {
        child(&mut c, id, 2);
    }

    // Text markers do not consume the first, last or odd/even positions.
    for (id, before) in [(40, Some(4)), (42, Some(8)), (44, None)] {
        apply(
            &mut c,
            vec![
                Op::CreateText {
                    id,
                    text: "".into(),
                },
                Op::Insert {
                    parent: 2,
                    child: id,
                    before,
                },
            ],
        );
        check(&mut c, 2);
    }

    // An ordinary sibling still consumes an element position.
    c.apply(Op::Create {
        id: 52,
        tag: Tag::View,
    })
    .unwrap();
    c.apply(class_op(52, "w-10 h-4")).unwrap();
    c.apply(Op::Insert {
        parent: 2,
        child: 52,
        before: Some(8),
    })
    .unwrap();
    check(&mut c, 2);

    // The core's own decorations are excluded too. A decoration with
    // structural classes keeps the resolver's existing index-0 fallback.
    c.apply(Op::Create {
        id: 46,
        tag: Tag::View,
    })
    .unwrap();
    let decoration = c.key(46).unwrap();
    c.nodes[decoration as usize].decoration = true;
    c.apply(class_op(46, CLASSES)).unwrap();
    c.apply(Op::Insert {
        parent: 2,
        child: 46,
        before: Some(6),
    })
    .unwrap();
    check(&mut c, 2);

    // Setting classes after insertion must register the parent's
    // positional children before the next append.
    c.apply(Op::Create {
        id: 48,
        tag: Tag::View,
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: 100,
        child: 48,
        before: None,
    })
    .unwrap();
    c.apply(class_op(48, CLASSES)).unwrap();
    assert!(
        c.nodes[c.key(100).unwrap() as usize]
            .positional
            .has(super::Positional::CHILDREN)
    );
    child(&mut c, 50, 100);

    for op in [
        Op::Insert {
            parent: 2,
            child: 10,
            before: Some(4),
        },
        Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        },
        Op::Insert {
            parent: 100,
            child: 6,
            before: Some(48),
        },
        Op::Remove {
            parent: 2,
            child: 8,
        },
        Op::Remove {
            parent: 100,
            child: 50,
        },
        Op::Remove {
            parent: 100,
            child: 48,
        },
    ] {
        c.apply(op).unwrap();
        check(&mut c, 2);
        check(&mut c, 100);
    }

    // A real tooltip overlay also does not count among the rows.
    c.apply(Op::Create {
        id: 60,
        tag: Tag::View,
    })
    .unwrap();
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Tooltip(crate::overlay::TooltipContent::Node(60)),
    })
    .unwrap();
    let overlay = c.overlay_state.tooltips[&2].overlay;
    c.apply(class_op(overlay, CLASSES)).unwrap();
    check(&mut c, 2);
    child(&mut c, 62, 2);
    c.commit();
    check(&mut c, 2);
    check(&mut c, 100);

    // The sole element in the second parent is still both first and last.
    let only = &c.nodes[c.key(6).unwrap() as usize];
    assert_eq!(only.view_style.background_color, Color(0x2b7f_ffff));
    assert_eq!(only.text_style.color, Some(Color(0xffff_ffff)));
}

#[test]
fn positional_fixed_style_still_settles_after_reordering() {
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    for id in [4, 6, 8] {
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::View },
                class_op(id, "w-10 h-4 last:fixed"),
                Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    c.commit();
    for id in [4, 6, 8] {
        assert_eq!(c.nodes[c.key(id).unwrap() as usize].fixed_view, id == 8);
    }
    c.apply(Op::Insert {
        parent: 2,
        child: 4,
        before: None,
    })
    .unwrap();
    c.commit();
    for id in [4, 6, 8] {
        assert_eq!(c.nodes[c.key(id).unwrap() as usize].fixed_view, id == 4);
    }
    check(&mut c, 2);
}
