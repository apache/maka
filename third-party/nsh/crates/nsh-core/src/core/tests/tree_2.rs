use super::*;

/// Moving a span that only contains a hint's anchor still moves the
/// anchor's watch to the text block it is in now.
#[test]
fn moving_a_parent_span_rewatches_its_nested_hint_anchor_block() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        idiom: crate::platform::Idiom::Desktop,
        ..crate::element::Environment::default()
    });
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            Op::Create {
                id: 12,
                tag: Tag::Text,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 12,
                before: None,
            },
            Op::Create {
                id: 16,
                tag: Tag::Text,
            },
            Op::Create {
                id: 14,
                tag: Tag::Text,
            },
            Op::Insert {
                parent: 10,
                child: 16,
                before: None,
            },
            Op::Insert {
                parent: 16,
                child: 14,
                before: None,
            },
            Op::Create {
                id: 20,
                tag: Tag::Overlay,
            },
            overlay_prop(
                20,
                crate::OverlayProp::Hint(Some(std::time::Duration::from_millis(300))),
            ),
            overlay_prop(
                20,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(14)),
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 20,
                before: None,
            },
        ],
    );
    c.commit();
    assert_eq!(hint_watched(&c, &[10, 12, 14, 16]), [10, 14]);

    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 10,
                child: 16,
            },
            Op::Insert {
                parent: 12,
                child: 16,
                before: None,
            },
        ],
    );
    c.commit();
    assert_eq!(hint_watched(&c, &[10, 12, 14, 16]), [12, 14]);
}

#[test]
fn frames_moved_by_whole_pixels_are_not_sent_again() {
    // Rows of 28 points at 2.625 (73.5 pixels, every other edge on a half
    // pixel) in a box a scroll moves by one pixel at a time, as DataTable's
    // body moves: the rows keep their pixels, so only the box's frame is
    // sent, never the rows' again with another last bit or the other pixel.
    let ratio = 2.625;
    let mut c = core();
    at_ratio(&mut c, ratio);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for id in 3..43 {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
        ops.push(style_op(id, &[("height", StyleValue::Number(28.0))]));
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    for pixel in 1..400 {
        let top = (f64::from(pixel) / f64::from(ratio)) as f32;
        apply(
            &mut c,
            vec![style_op(2, &[("marginTop", StyleValue::Number(top))])],
        );
        let batch = c.commit().unwrap();
        let rows = batch
            .items
            .iter()
            .filter(|i| matches!(i, MountItem::Frame { id, .. } if *id != 2))
            .count();
        assert_eq!(rows, 0, "{pixel} pixels down: {:?}", batch.items);
    }
}

#[test]
fn a_rule_that_grows_a_pixel_thick_moves_its_child_back_onto_it() {
    // A rule 0.5 tall 10.5 down at one pixel per point is on the pixel
    // before, and its child of its height with it. Grown to a point, it is
    // on its own pixels: its child, laid out as before, is a pixel above
    // it, as it is in the layout, though nothing moved it.
    let mut c = core();
    let mut ops = Vec::new();
    for (id, parent) in [(3, ROOT_ID), (4, 3), (5, 3), (6, 5)] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.push(style_op(4, &[("height", StyleValue::Number(10.5))]));
    ops.push(style_op(5, &[("height", StyleValue::Number(0.5))]));
    ops.push(style_op(6, &[("height", StyleValue::Number(0.5))]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5), Some(rect(0.0, 10.0, 320.0, 1.0)));
    assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 0.0, 320.0, 1.0)));
    apply(
        &mut c,
        vec![style_op(5, &[("height", StyleValue::Number(1.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5), Some(rect(0.0, 11.0, 320.0, 1.0)));
    assert_eq!(frame_of(&batch, 6), Some(rect(0.0, -1.0, 320.0, 1.0)));
}

/// A view (or a text) moved into a container inside a `display: none`
/// view, absolutely positioned or not, loses its old frame: its native
/// view is not left showing at its former size in a parent of no size.
#[test]
fn views_moved_into_a_hidden_subtree_lose_their_frames() {
    for (tag, position) in [
        (Tag::View, "relative"),
        (Tag::Text, "relative"),
        (Tag::View, "absolute"),
        (Tag::Text, "absolute"),
    ] {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("display", StyleValue::Str("none"))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("position", StyleValue::Str(position))]),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Create { id: 6, tag },
            style_op(6, &[("height", StyleValue::Number(20.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 6,
                before: None,
            },
        ];
        if tag == Tag::Text {
            ops.push(Op::CreateText {
                id: 8,
                text: "hello".into(),
            });
            ops.push(Op::Insert {
                parent: 6,
                child: 8,
                before: None,
            });
        }
        apply(&mut c, ops);
        let shown = c.commit().unwrap();
        assert_eq!(frame_of(&shown, 6).unwrap().size, size_pt(320.0, 20.0));
        apply(
            &mut c,
            vec![
                Op::Remove {
                    parent: ROOT_ID,
                    child: 6,
                },
                Op::Insert {
                    parent: 4,
                    child: 6,
                    before: None,
                },
            ],
        );
        let hidden = c.commit().unwrap();
        assert_eq!(
            frame_of(&hidden, 6),
            Some(Bounds::default()),
            "{tag:?} in a {position} container"
        );
    }
}

#[test]
fn space_important_margins_win_over_normal_child_styles() {
    for (space, child, expected) in [
        ("space-x-[20px]", "mr-0", 30.0),
        ("space-x-[20px]!", "mr-0", 50.0),
        ("space-x-[20px]!", "mr-0!", 30.0),
    ] {
        let mut c = core();
        view_with_classes(
            &mut c,
            2,
            &format!("flex flex-row w-[200px] h-[40px] {space}"),
        );
        for id in [3, 4] {
            c.apply(Op::Create { id, tag: Tag::View }).unwrap();
            c.apply(class_op(
                id,
                &format!("w-[30px] h-[20px] {}", if id == 3 { child } else { "" }),
            ))
            .unwrap();
            c.apply(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            })
            .unwrap();
        }
        c.commit().unwrap();
        assert_eq!(
            c.measure(4).unwrap().frame.origin.x,
            px(expected),
            "{space} {child}"
        );
    }
}

#[test]
fn fixed_elements_keep_their_kind_and_mount_in_the_root() {
    for tag in [Tag::View, Tag::Text, Tag::Image, Tag::Input, Tag::Scroll] {
        let mut c = core();
        view_with_classes(&mut c, 2, "p-[40px] h-[200px]");
        c.apply(Op::Create { id: 3, tag }).unwrap();
        c.apply(class_op(3, "fixed top-0 left-0 w-[80px] h-[20px]"))
            .unwrap();
        c.apply(Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        })
        .unwrap();
        let batch = c.commit().unwrap();
        assert!(inserts(&batch).contains(&(ROOT_ID, 3, None)), "{tag:?}");
        assert_eq!(
            c.measure(3).unwrap().page,
            point(px(0.0), px(0.0)),
            "{tag:?}"
        );
        assert_eq!(c.nodes[c.key(3).unwrap() as usize].kind, Kind::of(tag));
        c.apply(class_op(3, "relative w-[80px] h-[20px]")).unwrap();
        c.commit().unwrap();
        assert_eq!(
            c.measure(3).unwrap().page,
            point(px(40.0), px(40.0)),
            "{tag:?}"
        );
    }
}

#[test]
fn the_content_of_an_attachment_in_a_scroll_view_is_made_with_it() {
    // A view inside a text is placed by the text, not where the scroll
    // view's culling looks for views: what it holds is made with it (a
    // `RichEditor`'s image in its paragraph), on the first layout or on a
    // later one, and never waits as culled content.
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    let attached = |text: NodeId, view: NodeId, image: NodeId| {
        vec![
            Op::Create {
                id: text,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: text + 1,
                text: "ab".into(),
            },
            Op::Insert {
                parent: text,
                child: text + 1,
                before: None,
            },
            Op::Create {
                id: view,
                tag: Tag::View,
            },
            Op::Create {
                id: image,
                tag: Tag::Image,
            },
            style_op(
                image,
                &[
                    ("width", StyleValue::Number(40.0)),
                    ("height", StyleValue::Number(20.0)),
                ],
            ),
            Op::Insert {
                parent: view,
                child: image,
                before: None,
            },
            Op::Insert {
                parent: text,
                child: view,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: text,
                before: None,
            },
        ]
    };
    ops.extend(attached(4, 6, 8));
    apply(&mut c, ops);
    let mut items = Vec::new();
    while let Some(batch) = c.commit() {
        items.extend(batch.items);
    }
    let inserted = |items: &[MountItem], parent: NodeId, child: NodeId| {
        items.iter().any(|i| {
            matches!(i, MountItem::Insert { parent: p, child: ch, .. } if *p == parent && *ch == child)
        })
    };
    let created = |items: &[MountItem], id: NodeId| {
        items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id: c, .. } if *c == id))
    };
    assert!(inserted(&items, 4, 6), "the attachment is in its text");
    assert!(created(&items, 8), "the image in the attachment is made");
    assert!(inserted(&items, 6, 8), "and inside the attachment");
    // A text added to the placed scroll view later, as an editor's
    // paragraphs are.
    apply(&mut c, attached(10, 12, 14));
    let mut items = Vec::new();
    while let Some(batch) = c.commit() {
        items.extend(batch.items);
    }
    assert!(inserted(&items, 10, 12));
    assert!(created(&items, 14));
    assert!(inserted(&items, 12, 14));
}

#[test]
fn the_content_of_attachments_made_past_the_pace_comes_too() {
    // A long document of paragraphs, each with a view holding an image:
    // past the views a turn makes at once, what attachments hold waits for
    // later turns, and comes, in sight and as the content scrolls.
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(400.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    let paragraphs = 120u32;
    let ids = |i: u32| (10 + 4 * i, 11 + 4 * i, 12 + 4 * i, 13 + 4 * i);
    for i in 0..paragraphs {
        let (text, raw, view, image) = ids(i);
        ops.extend([
            Op::Create {
                id: text,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: raw,
                text: "ab".into(),
            },
            Op::Insert {
                parent: text,
                child: raw,
                before: None,
            },
            Op::Create {
                id: view,
                tag: Tag::View,
            },
            Op::Create {
                id: image,
                tag: Tag::Image,
            },
            style_op(
                image,
                &[
                    ("width", StyleValue::Number(40.0)),
                    ("height", StyleValue::Number(20.0)),
                ],
            ),
            Op::Insert {
                parent: view,
                child: image,
                before: None,
            },
            Op::Insert {
                parent: text,
                child: view,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: text,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    let mut items = Vec::new();
    let mut drain = |c: &mut Core<FakeEngine>| {
        for _ in 0..200 {
            let Some(batch) = c.commit() else { break };
            items.extend(batch.items);
        }
    };
    drain(&mut c);
    for y in [1000.0, 2000.0, 3000.0, 100_000.0] {
        c.set_scroll_offset(2, point(Points::ZERO, Points(y)), 0);
        drain(&mut c);
    }
    let inserted = |parent: NodeId, child: NodeId| {
        items.iter().any(|i| {
            matches!(i, MountItem::Insert { parent: p, child: ch, .. } if *p == parent && *ch == child)
        })
    };
    let attached: Vec<u32> = (0..paragraphs)
        .filter(|&i| inserted(ids(i).0, ids(i).2))
        .collect();
    assert!(
        attached.len() > super::pace::PACE_AFTER,
        "{}",
        attached.len()
    );
    for i in attached {
        let (_, _, view, image) = ids(i);
        assert!(inserted(view, image), "paragraph {i}'s image");
    }
}

#[test]
fn a_waiting_view_taken_out_of_its_parent_is_not_made() {
    // A view that waits, out of sight, is taken out of its parent and kept
    // (a kept screen, a view moved later): it has no parent when the
    // waiting views are made. It stays unmade, and the engine goes on
    // (indexing its parent panicked the engine thread, every handler of
    // the app with it).
    let (mut c, view, parent) = paced_cells();
    c.apply(Op::Remove {
        parent,
        child: view,
    })
    .unwrap();
    drain_paced_without(&mut c, view);
    // Put back, it is made.
    c.apply(Op::Insert {
        parent,
        child: view,
        before: None,
    })
    .unwrap();
    let mut made = false;
    for _ in 0..20 {
        let Some(batch) = c.commit() else { break };
        made |= created_in(&batch).contains(&view);
    }
    assert!(made);
}

#[test]
fn a_waiting_view_whose_parent_is_released_is_not_made() {
    // Its parent goes, released before it: the view is an orphan until its
    // own release comes.
    let (mut c, view, parent) = paced_cells();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: parent,
            },
            Op::Release { id: parent },
        ],
    );
    drain_paced_without(&mut c, view);
}

#[test]
fn content_culling_turned_back_on_gives_up_far_rows() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    // Rows of 50 in a wrapper: 0..2000.
    ops.extend(child_view(4, 2, 2000.0, &[]));
    for i in 0..40u32 {
        ops.extend(child_view(10 + 2 * i, 4, 50.0, &[]));
    }
    apply(&mut c, ops);
    let made = created_in(&c.commit().unwrap());
    assert!(!made.contains(&(10 + 2 * 39)), "{made:?}");
    // Off (a long screenshot): every row is made.
    c.set_content_culling(false);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&(10 + 2 * 39)), "{made:?}");
    // On again, still at the top: the rows more than three viewports
    // below (from 400) go, those near stay.
    c.set_content_culling(true);
    let batch = c.commit().unwrap();
    let deleted: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Delete { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert!(deleted.contains(&(10 + 2 * 39)), "{deleted:?}");
    assert!(!deleted.contains(&(10 + 2 * 7)), "{deleted:?}");
    // And come back as it scrolls to them.
    c.set_scroll_offset(2, point(Points::ZERO, Points(1900.0)), 0);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&(10 + 2 * 39)), "{made:?}");
}

#[test]
fn a_hidden_scroll_view_makes_none_of_what_it_culls() {
    let row = |i: u32| 10 + 2 * i;
    // Rows of 50 under a viewport of 100: the far ones wait.
    let mut c = culled_rows(80, 50.0);
    // Hidden (`display: none`): it and its rows are laid out at zero
    // frames, and a zero frame must not count as showing. Every row would
    // be made at once (a sidebar of conversations hidden as it slides
    // shut made thousands of views in one batch).
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("display", StyleValue::Str("none")),
                ("height", StyleValue::Number(100.0)),
            ],
        )],
    );
    let made = created_in(&c.commit().unwrap());
    assert!(made.is_empty(), "{made:?}");
    // Shown again: what is near its viewport is made, the far rows wait.
    apply(
        &mut c,
        vec![style_op(2, &[("height", StyleValue::Number(100.0))])],
    );
    let mut made = Vec::new();
    for _ in 0..200 {
        made.extend(created_in(&c.commit().unwrap()));
        if !c.has_paced_mounts() {
            break;
        }
    }
    assert!(!made.contains(&row(79)), "{made:?}");
    // And they come as it scrolls to them.
    c.set_scroll_offset(2, point(Points::ZERO, Points(3900.0)), 0);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&row(79)), "{made:?}");
}

#[test]
fn a_culled_view_reports_its_layout_and_is_made_for_a_command() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    ops.extend(child_view(4, 2, 1000.0, &[]));
    ops.extend(child_view(6, 2, 50.0, &[]));
    ops.push(Op::Listen {
        id: 6,
        event: EventKind::Layout,
        enabled: true,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&6));
    assert_eq!(
        js_events(&mut c),
        vec![(
            6,
            EventKind::Layout,
            EventPayload::Layout(rect(0.0, 1000.0, 320.0, 50.0))
        )]
    );
    c.apply(Op::Command {
        id: 6,
        command: Command::Focus,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&6));
    assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 1000.0, 320.0, 50.0)));
}

#[test]
fn a_view_sliding_in_a_little_waits_out_of_reach_like_any_other() {
    // A page whose rows slide 14pt up into place as they appear (a
    // gallery section's `Appear`): only the rows near the viewport, their
    // rectangles widened by the slide, are made, not the whole page.
    let mut c = core();
    let mut ops = animated_rows(40, true);
    for i in 0..40 {
        ops.push(start(100 + i, timing_to(14.0)));
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    // The window is the viewport (0..100) and one around it (to 200): row
    // 4 (200..250) slides as high as 186, row 5 (250..) never reaches it.
    assert!(made.contains(&(10 + 2 * 4)), "{made:?}");
    assert!(!made.contains(&(10 + 2 * 5)), "{made:?}");
    assert!(!made.contains(&(10 + 2 * 39)));
    // The page keeps its whole length all the same.
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::ScrollContent { id: 2, size } if size.height == px(2000.0)
    )));
    assert_eq!(
        c.measure(10 + 2 * 30).unwrap().frame.origin.y,
        Points(1500.0)
    );
    // Scrolled down, the rows there come.
    c.set_scroll_offset(2, point(Points::ZERO, Points(1000.0)), 0);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    assert!(made.contains(&(10 + 2 * 20)), "{made:?}");
    assert!(made.contains(&(10 + 2 * 23)), "{made:?}");
}

#[test]
fn a_culled_view_comes_when_its_animation_reaches_further() {
    let mut c = core();
    let mut ops = animated_rows(40, true);
    ops.push(start(100 + 10, timing_to(14.0)));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&(10 + 2 * 10)));
    // Row 10 (500..550) is sent 400pt up, into the viewport: it is made in
    // the commit that starts the animation, before it can show.
    apply(&mut c, vec![start(100 + 10, timing_to(-400.0))]);
    let batch = c.commit().unwrap();
    let made = created_in(&batch);
    assert!(made.contains(&(10 + 2 * 10)), "{made:?}");
    assert!(!made.contains(&(10 + 2 * 11)), "{made:?}");
}

#[test]
fn a_view_moved_without_a_bound_is_made_with_its_parent() {
    // A fling with no bounds may take a row anywhere: it is made wherever
    // it is, as every transformed view used to be.
    let mut c = core();
    let mut ops = animated_rows(40, true);
    ops.push(start(
        100 + 30,
        crate::animation::Driver::Decay {
            velocity: Some(2000.0),
            deceleration: 0.998,
            clamp: None,
            bounce: 0.0,
            frame_rate: None,
        },
    ));
    apply(&mut c, ops);
    let made = created_in(&c.commit().unwrap());
    assert!(made.contains(&(10 + 2 * 30)), "{made:?}");
    assert!(!made.contains(&(10 + 2 * 29)), "{made:?}");
}

#[test]
fn a_fading_view_is_culled_as_a_still_one() {
    // An animated opacity moves nothing.
    let mut c = core();
    apply(&mut c, animated_rows(40, false));
    let mut made = created_in(&c.commit().unwrap());
    assert!(made.contains(&(10 + 2 * 3)), "{made:?}");
    assert!(!made.contains(&(10 + 2 * 4)), "{made:?}");
    // Every row comes once culling is off (a test driver): the rest in the
    // commits after.
    c.set_content_culling(false);
    while let Some(batch) = c.commit() {
        made.extend(created_in(&batch));
    }
    assert!((0..40).all(|i| made.contains(&(10 + 2 * i))), "{made:?}");
}

#[test]
fn a_relayout_boundary_that_overflows_more_lays_its_parent_out_again() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            // A size of fixed points that does not shrink: a change inside
            // cannot change it.
            style_op(
                3,
                &[
                    ("width", StyleValue::Number(100.0)),
                    ("height", StyleValue::Number(50.0)),
                    ("flexShrink", StyleValue::Number(0.0)),
                ],
            ),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    // Within the box: its parent's layout stands.
    apply(
        &mut c,
        vec![style_op(4, &[("height", StyleValue::Number(40.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().size.height, px(40.0));
    assert!(frame_of(&batch, 3).is_none());
    // Out of it: the scroll view's content takes the overflow.
    apply(
        &mut c,
        vec![style_op(4, &[("height", StyleValue::Number(500.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().size.height, px(500.0));
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::ScrollContent { id: 2, size } => Some(size.height.0),
        _ => None,
    });
    assert_eq!(content, Some(500.0));
}

/// Layouts are cached without the sides of their parent's size they do not
/// read (`layout_tree::reads_parent`), and follow those they do: a box at
/// most, and one at least, half the height of its block parent as only that
/// height changes (a block gives its children no height of their own), and
/// a box padded by a tenth of its parent's width, at a width of its own, as
/// only that width does.
#[test]
fn layouts_follow_the_parent_sizes_their_percentages_read() {
    use StyleValue::{Number, Str};
    let mut c = core();
    let block = |height: f32| style_op(2, &[("display", Str("block")), ("height", Number(height))]);
    let column = |width: f32| {
        style_op(
            6,
            &[("width", Number(width)), ("alignItems", Str("flex-start"))],
        )
    };
    let mut ops = styled_view(2, ROOT_ID, &[]);
    ops.push(block(100.0));
    ops.extend(styled_view(3, 2, &[("maxHeight", Str("50%"))]));
    ops.extend(styled_view(4, 3, &[("height", Number(150.0))]));
    ops.extend(styled_view(5, 2, &[("minHeight", Str("50%"))]));
    ops.extend(styled_view(6, ROOT_ID, &[]));
    ops.push(column(300.0));
    ops.extend(styled_view(
        7,
        6,
        &[
            ("width", Number(100.0)),
            ("height", Number(20.0)),
            ("paddingLeft", Str("10%")),
        ],
    ));
    ops.extend(styled_view(8, 7, &[("height", Number(10.0))]));
    apply(&mut c, ops);
    c.commit();
    let frame = |c: &Core<FakeEngine>, id: NodeId| c.nodes[c.key(id).unwrap() as usize].frame;
    assert_eq!(frame(&c, 3).size.height, px(50.0));
    assert_eq!(frame(&c, 5).size.height, px(50.0));
    assert_eq!(frame(&c, 8).origin.x, px(30.0));
    apply(&mut c, vec![block(200.0), column(400.0)]);
    c.commit();
    assert_eq!(frame(&c, 3).size.height, px(100.0));
    assert_eq!(frame(&c, 5).size.height, px(100.0));
    assert_eq!(frame(&c, 8).origin.x, px(40.0));
}

#[test]
fn static_value_hidden_while_bound() {
    let mut c = core();
    native_with_animated_prop(&mut c, None);
    apply(
        &mut c,
        vec![component_prop_op("progress", Some(serde_json::json!(0.5)))],
    );
    c.commit().unwrap();
    apply(&mut c, vec![animated_prop_op("progress", Some(7))]);
    c.commit().unwrap();
    // Set while bound: kept, not sent.
    apply(
        &mut c,
        vec![component_prop_op("progress", Some(serde_json::json!(0.7)))],
    );
    // Nothing to send at all.
    if let Some(batch) = c.commit() {
        assert!(
            component_props_of(&batch)
                .iter()
                .all(|(k, _)| &**k != "progress")
        );
    }
    // Unbound: the kept value comes back.
    apply(&mut c, vec![animated_prop_op("progress", None)]);
    let batch = c.commit().unwrap();
    assert_eq!(
        component_props_of(&batch),
        vec![("progress".into(), Some(serde_json::json!(0.7)))]
    );
    assert_eq!(animation_bindings_of(&batch), Some(vec![]));
}

#[test]
fn frames_of_a_subtree_moved_by_whole_points_are_not_walked_again() {
    let mut c = core();
    let at = |top: f32, left: f32, width: f32, height: f32| {
        vec![
            ("position", StyleValue::Str("absolute")),
            ("top", StyleValue::Number(top)),
            ("left", StyleValue::Number(left)),
            ("width", StyleValue::Number(width)),
            ("height", StyleValue::Number(height)),
        ]
    };
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (2, ROOT_ID, at(0.0, 0.0, 200.0, 200.0)),
        (4, 2, at(5.0, 10.0, 50.0, 20.0)),
        (6, 4, at(2.0, 3.0, 10.0, 10.0)),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &style));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    let first = c.commit().unwrap();
    assert_eq!(frame_of(&first, 6), Some(rect(3.0, 2.0, 10.0, 10.0)));
    // The rows' origin of a table, scrolled: it moves, what is in it does
    // not, relative to it.
    apply(&mut c, vec![style_op(2, &at(-37.0, 0.0, 200.0, 200.0))]);
    let moved = c.commit().unwrap();
    assert_eq!(frame_of(&moved, 2), Some(rect(0.0, -37.0, 200.0, 200.0)));
    assert_eq!(frame_of(&moved, 4), None);
    assert_eq!(frame_of(&moved, 6), None);
    // A change deep inside is still sent, and so is a view added there.
    apply(
        &mut c,
        vec![
            style_op(6, &at(2.0, 3.0, 12.0, 10.0)),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(8, &at(1.0, 1.0, 4.0, 4.0)),
            Op::Insert {
                parent: 4,
                child: 8,
                before: None,
            },
        ],
    );
    let changed = c.commit().unwrap();
    assert_eq!(frame_of(&changed, 6), Some(rect(3.0, 2.0, 12.0, 10.0)));
    assert_eq!(frame_of(&changed, 8), Some(rect(1.0, 1.0, 4.0, 4.0)));
    assert_eq!(frame_of(&changed, 4), None);
    // A view shown again gets its frame back though nothing in it changed.
    apply(
        &mut c,
        vec![style_op(4, &[("display", StyleValue::Str("none"))])],
    );
    let hidden = c.commit().unwrap();
    assert_eq!(frame_of(&hidden, 6), Some(Bounds::default()));
    apply(&mut c, vec![style_op(4, &at(5.0, 10.0, 50.0, 20.0))]);
    let shown = c.commit().unwrap();
    assert_eq!(frame_of(&shown, 6), Some(rect(3.0, 2.0, 12.0, 10.0)));
}

#[test]
fn following_another_view_moves_its_frame_alone_with_its_transition() {
    let mut c = core();
    follow_row(&mut c, false);
    c.commit().unwrap();
    let spring = crate::LayoutTransition::new(
        crate::LayoutCurve::FittedSpring {
            damping_ratio: 0.85,
        },
        362.0,
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 8,
                prop: Prop::FollowTransition(Some(spring)),
            },
            Op::SetProp {
                id: 8,
                prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(4))),
            },
            // The content after the row changes in the same commit.
            style_op(10, &[("height", StyleValue::Number(20.0))]),
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(10.0, 28.0, 50.0, 2.0)));
    let frames = animated_frames(&batch);
    assert!(frames.contains(&(8, Some(spring))), "{frames:?}");
    assert!(
        frames.contains(&(10, None)),
        "what changes around it changes at once: {frames:?}"
    );
    assert_eq!(frames.len(), 2, "no tab moves: {frames:?}");
}

#[test]
fn a_follower_moves_at_once_with_the_layout_that_moves_its_target() {
    let mut c = core();
    follow_row(&mut c, false);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 8,
            prop: Prop::FollowTransition(Some(crate::LayoutTransition::new(
                crate::LayoutCurve::EaseOut,
                160.0,
            ))),
        }],
    );
    c.commit().unwrap();
    // The first tab grows: the second moves, and its follower with it, in
    // the same batch and without the transition.
    apply(
        &mut c,
        vec![style_op(
            4,
            &[
                ("width", StyleValue::Number(60.0)),
                ("height", StyleValue::Number(30.0)),
            ],
        )],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6), Some(rect(70.0, 0.0, 70.0, 30.0)));
    assert_eq!(frame_of(&batch, 8), Some(rect(70.0, 28.0, 70.0, 2.0)));
    assert!(
        animated_frames(&batch).iter().all(|f| f.1.is_none()),
        "{:?}",
        batch.items
    );
}

#[test]
fn a_follower_follows_a_target_inside_other_views() {
    let mut c = core();
    follow_row(&mut c, false);
    // 12, inside 6 after a padding of 5, 20 wide.
    apply(
        &mut c,
        vec![
            style_op(
                6,
                &[
                    ("width", StyleValue::Number(70.0)),
                    ("height", StyleValue::Number(30.0)),
                    ("paddingLeft", StyleValue::Number(5.0)),
                ],
            ),
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            style_op(
                12,
                &[
                    ("width", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::Insert {
                parent: 6,
                child: 12,
                before: None,
            },
            Op::SetProp {
                id: 8,
                prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(12))),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8), Some(rect(65.0, 28.0, 20.0, 2.0)));
}

#[test]
fn nothing_follows_while_no_view_follows_an_element() {
    // The pass a follower takes (`Core::place_followers`) returns at once
    // on an empty list, and `set_frame` notes nothing: no work, whatever
    // the layout does.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("height", StyleValue::Number(30.0))]),
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
            // Following nothing makes no follower.
            Op::SetProp {
                id: 2,
                prop: Prop::Follow(None),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowTransition(None),
            },
        ],
    );
    c.commit().unwrap();
    c.set_viewport(size_pt(200.0, 300.0));
    c.commit().unwrap();
    assert!(c.followers.is_empty());
    assert!(!c.follow_changed);

    // A follower released is forgotten, and so is the work.
    let mut c = core();
    follow_row(&mut c, false);
    c.commit().unwrap();
    assert_eq!(c.followers.len(), 1);
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 8,
            },
            Op::Release { id: 8 },
        ],
    );
    c.commit().unwrap();
    assert!(c.followers.is_empty());
    c.set_viewport(size_pt(320.0, 480.0));
    c.commit();
    assert!(!c.follow_changed);
}

#[test]
fn an_effect_takes_its_picture_again_when_a_child_leaves() {
    let mut c = core();
    let source = "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }";
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::ShaderEffect,
            },
            style_op(
                2,
                &[
                    ("width", StyleValue::Number(100.0)),
                    ("height", StyleValue::Number(50.0)),
                ],
            ),
            Op::SetProp {
                id: 2,
                prop: Prop::ShaderSource(Some(source.into())),
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("width", StyleValue::Number(10.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // An absolute child of a fixed-size effect: only its Remove and Delete
    // go out, neither of which leads to the effect any more.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 3,
            },
            Op::Release { id: 3 },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ShaderInput { id: 2 })),
        "{:?}",
        batch.items
    );
}

#[test]
fn a_backdrop_follows_the_order_views_draw_in() {
    let mut c = backdrop_between();
    // Later in order but drawn under it by its `zIndex`.
    apply(
        &mut c,
        vec![style_op(7, &[("zIndex", StyleValue::Number(-1.0))])],
    );
    c.commit().unwrap();
    assert!(pictures_backdrop_again(&mut c, 8, "blue"));
    // A view leaving what draws over it does not change what is under it.
    apply(
        &mut c,
        vec![style_op(7, &[("zIndex", StyleValue::Number(0.0))])],
    );
    c.commit().unwrap();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 7,
                child: 8,
            },
            Op::Release { id: 8 },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ShaderInput { id: 2 })),
        "{:?}",
        batch.items
    );
}

#[test]
fn backdrop_marking_matches_reference_across_random_trees_and_z_indices() {
    fn ref_stacks_before(c: &Core<FakeEngine>, parent: Key, a: Key, b: Key) -> bool {
        let children = &c.nodes[parent as usize].children;
        let rank = |k: Key| {
            let index = children
                .iter()
                .position(|&ch| ch == k)
                .unwrap_or(usize::MAX);
            (c.nodes[k as usize].stack_rank(), index)
        };
        rank(a) < rank(b)
    }

    fn ref_draws_before(c: &Core<FakeEngine>, views: &[Key], reader: Key) -> bool {
        if views.is_empty() {
            return false;
        }
        let mut up = Vec::new();
        let mut key = reader;
        while key != NO_KEY {
            up.push(key);
            key = c.nodes[key as usize].parent;
        }
        let at: rustc_hash::FxHashMap<Key, usize> =
            up.iter().enumerate().map(|(i, &k)| (k, i)).collect();
        views.iter().any(|&view| {
            let mut below = NO_KEY;
            let mut key = view;
            while key != NO_KEY {
                if let Some(&i) = at.get(&key) {
                    if i == 0 {
                        return false;
                    }
                    if below == NO_KEY {
                        return true;
                    }
                    return ref_stacks_before(c, key, below, up[i - 1]);
                }
                below = key;
                key = c.nodes[key as usize].parent;
            }
            true
        })
    }

    let mut state: u64 = 0x5EED_CAFE_1234_ABCD;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    for trial in 0..80usize {
        let mut c = core();
        let mut ids = vec![ROOT_ID];
        let mut next_id: NodeId = 2;
        let node_count = 12 + (next_u64() as usize % 45);
        // Occasionally add a second detached root so cross-root semantics are exercised.
        let extra_roots = if trial % 5 == 0 { 1 } else { 0 };
        for _ in 0..extra_roots {
            let id = next_id;
            next_id += 1;
            c.apply(Op::Create { id, tag: Tag::View }).unwrap();
            ids.push(id);
        }
        for _ in 0..node_count {
            let id = next_id;
            next_id += 1;
            let parent = ids[next_u64() as usize % ids.len()];
            c.apply(Op::Create { id, tag: Tag::View }).unwrap();
            let r = next_u64() % 10;
            if r < 4 {
                let z = match r {
                    0 => -2.0,
                    1 => -1.0,
                    2 => 1.0,
                    _ => 2.0,
                };
                c.apply(style_op(id, &[("zIndex", StyleValue::Number(z))]))
                    .unwrap();
            } else if r == 4 {
                c.apply(style_op(
                    id,
                    &[
                        ("position", StyleValue::Str("sticky")),
                        ("top", StyleValue::Number(0.0)),
                    ],
                ))
                .unwrap();
            }
            c.apply(Op::Insert {
                parent,
                child: id,
                before: None,
            })
            .unwrap();
            ids.push(id);
        }
        // Randomly flip a few existing nodes' zIndex so `ranked_ordered` is sometimes false.
        for _ in 0..4 {
            let id = ids[1 + (next_u64() as usize % (ids.len() - 1))];
            let z = ((next_u64() % 5) as i32 - 2) as f32;
            c.apply(style_op(id, &[("zIndex", StyleValue::Number(z))]))
                .unwrap();
        }
        let _ = c.commit();

        let keys: Vec<(NodeId, Key)> = ids
            .iter()
            .filter_map(|&id| c.key(id).ok().map(|k| (id, k)))
            .collect();

        for _ in 0..10 {
            let k_count = 1 + (next_u64() as usize % 12).min(keys.len());
            let m_count = 1 + (next_u64() as usize % 12).min(keys.len());
            let mut backdrops = Vec::with_capacity(k_count);
            let mut used_b = rustc_hash::FxHashSet::default();
            while backdrops.len() < k_count {
                let pair = keys[next_u64() as usize % keys.len()];
                if used_b.insert(pair.0) {
                    backdrops.push(pair);
                }
            }
            let mut changed = Vec::with_capacity(m_count);
            let mut used_m = rustc_hash::FxHashSet::default();
            while changed.len() < m_count {
                let (_, key) = keys[next_u64() as usize % keys.len()];
                if used_m.insert(key) {
                    changed.push(key);
                }
            }

            let mut got = Vec::new();
            c.mark_backdrop_readers(&changed, &backdrops, &mut got);
            let expected: Vec<NodeId> = backdrops
                .iter()
                .filter_map(|&(id, key)| ref_draws_before(&c, &changed, key).then_some(id))
                .collect();
            assert_eq!(
                got, expected,
                "trial {trial}: backdrops={backdrops:?} changed={changed:?}"
            );
        }
    }
}

#[test]
fn backdrop_and_subtree_effect_on_same_node_marks_once() {
    let mut c = core();
    let source =
        "fn shade(uv: vec2f) -> vec4f { return sample_content(uv) + sample_backdrop(uv); }";
    let size = |id| {
        style_op(
            id,
            &[
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(50.0)),
            ],
        )
    };
    let mut ops = Vec::new();
    for (id, tag) in [(5, Tag::View), (2, Tag::ShaderEffect), (6, Tag::View)] {
        ops.push(Op::Create { id, tag });
        ops.push(size(id));
    }
    ops.push(Op::SetProp {
        id: 2,
        prop: Prop::ShaderSource(Some(source.into())),
    });
    for (parent, child) in [(ROOT_ID, 5), (2, 6), (ROOT_ID, 2)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();

    // Change BOTH a view behind 2 (triggers backdrop) AND a view inside 2 (triggers subtree):
    // 2 must receive exactly ONE `MountItem::ShaderInput { id: 2 }`.
    apply(
        &mut c,
        vec![
            style_op(5, &[("backgroundColor", StyleValue::Str("red"))]),
            style_op(6, &[("backgroundColor", StyleValue::Str("blue"))]),
        ],
    );
    let batch = c.commit().unwrap();
    let count = batch
        .items
        .iter()
        .filter(|i| matches!(i, MountItem::ShaderInput { id: 2 }))
        .count();
    assert_eq!(count, 1, "{:?}", batch.items);
}

/// `cargo test -p nsh-core --release bench_backdrop_shader_inputs -- --ignored --nocapture`
///
/// Measures `Core::commit` when backdrop-reading shaders (`sample_backdrop`)
/// coexist with many sibling views and changed views in the same commit.
#[test]
#[ignore = "benchmark"]
fn bench_backdrop_shader_inputs() {
    use std::time::Instant;

    let source = "fn shade(uv: vec2f) -> vec4f { return sample_backdrop(uv); }";
    let median_us = |mut samples: Vec<f64>| -> f64 {
        samples.sort_by(|a, b| a.total_cmp(b));
        samples[samples.len() / 2]
    };

    let run_flat = |n: usize, k: usize, m: usize, mixed: bool| {
        let mut c = core();
        let mut ops = Vec::with_capacity(n * 3 + k + 4);
        ops.push(Op::Create {
            id: 2,
            tag: Tag::View,
        });
        ops.push(style_op(
            2,
            &[
                ("width", StyleValue::Number(400.0)),
                ("height", StyleValue::Number(400.0)),
            ],
        ));
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        });

        let mut backdrop_ids = Vec::with_capacity(k);
        let stride = if mixed { (n / k).max(1) } else { 1 };
        for i in 0..n {
            let id = 100 + i as NodeId;
            let is_backdrop = if mixed {
                i % stride == 0 && backdrop_ids.len() < k
            } else {
                i < k
            };
            ops.push(Op::Create {
                id,
                tag: if is_backdrop {
                    Tag::ShaderEffect
                } else {
                    Tag::View
                },
            });
            ops.push(style_op(
                id,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("width", StyleValue::Number(10.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ));
            if is_backdrop {
                ops.push(Op::SetProp {
                    id,
                    prop: Prop::ShaderSource(Some(source.into())),
                });
                backdrop_ids.push(id);
            }
            ops.push(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            });
        }
        apply(&mut c, ops);
        c.commit().unwrap();

        let change_start = if mixed { n / 2 } else { n - m };
        let colors = ["red", "blue"];
        let mut samples = Vec::with_capacity(5);
        for iter in 0..6 {
            let color = colors[iter % 2];
            for i in change_start..(change_start + m) {
                let id = 100 + i as NodeId;
                c.apply(style_op(id, &[("backgroundColor", StyleValue::Str(color))]))
                    .unwrap();
            }
            let t0 = Instant::now();
            let batch = c.commit().unwrap();
            let dt = t0.elapsed().as_secs_f64() * 1e6;
            let marked = batch
                .items
                .iter()
                .filter(|item| matches!(item, MountItem::ShaderInput { .. }))
                .count();
            if !mixed {
                assert_eq!(marked, 0);
            } else {
                assert!(marked > 0 && marked < k);
            }
            if iter > 0 {
                samples.push(dt);
            }
        }
        let kind = if mixed { "mixed" } else { "after" };
        eprintln!(
            "bench_backdrop_shader_inputs [flat n={n} k={k} m={m} {kind}] median={:.1} us",
            median_us(samples),
        );
    };

    run_flat(4_000, 64, 256, false);
    run_flat(10_000, 64, 256, false);
    run_flat(10_000, 64, 256, true);

    // Huge untouched branch A (10,000 nodes) + tiny touched branch B (1 backdrop + 1 view).
    {
        let mut c = core();
        let mut ops = Vec::new();
        for id in [2, 3] {
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(style_op(
                id,
                &[
                    ("width", StyleValue::Number(400.0)),
                    ("height", StyleValue::Number(400.0)),
                ],
            ));
            ops.push(Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            });
        }
        for i in 0..10_000u32 {
            let id = 1000 + i;
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(style_op(
                id,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("width", StyleValue::Number(10.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ));
            ops.push(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            });
        }
        for (id, tag) in [(10, Tag::View), (11, Tag::ShaderEffect)] {
            ops.push(Op::Create { id, tag });
            ops.push(style_op(
                id,
                &[
                    ("width", StyleValue::Number(10.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ));
            ops.push(Op::Insert {
                parent: 3,
                child: id,
                before: None,
            });
        }
        ops.push(Op::SetProp {
            id: 11,
            prop: Prop::ShaderSource(Some(source.into())),
        });
        apply(&mut c, ops);
        c.commit().unwrap();

        let colors = ["red", "blue"];
        let mut samples = Vec::with_capacity(20);
        for iter in 0..25 {
            let color = colors[iter % 2];
            c.apply(style_op(10, &[("backgroundColor", StyleValue::Str(color))]))
                .unwrap();
            let t0 = Instant::now();
            let batch = c.commit().unwrap();
            let dt = t0.elapsed().as_secs_f64() * 1e6;
            assert!(
                batch
                    .items
                    .iter()
                    .any(|item| matches!(item, MountItem::ShaderInput { id: 11 }))
            );
            if iter >= 5 {
                samples.push(dt);
            }
        }
        eprintln!(
            "bench_backdrop_shader_inputs [untouched_10k_k1_m1] median={:.1} us",
            median_us(samples),
        );
    }
}

/// A view inside a text that holds text of its own tells the engine how
/// far below its top the baseline of that text is (its padding, then the
/// text's first baseline), so the engine stands it on the line by that, as
/// CSS stands an `inline-flex` box; for the other alignments, and without
/// text in it, it stays a box placed by its edges, as an image.
#[test]
fn a_view_in_a_text_stands_on_the_line_by_its_own_first_baseline() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 3,
            text: "ab".into(),
        },
        // The chip: a padded row holding its label.
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        style_op(
            4,
            &[
                ("paddingTop", StyleValue::Number(3.0)),
                ("paddingBottom", StyleValue::Number(5.0)),
            ],
        ),
        Op::Create {
            id: 6,
            tag: Tag::Text,
        },
        style_op(6, &[("fontSize", StyleValue::Number(16.0))]),
        Op::CreateText {
            id: 7,
            text: "NVDA".into(),
        },
        // A box with no text: a swatch.
        Op::Create {
            id: 8,
            tag: Tag::View,
        },
        style_op(
            8,
            &[
                ("width", StyleValue::Number(10.0)),
                ("height", StyleValue::Number(10.0)),
            ],
        ),
        insert(6, 7),
        insert(4, 6),
        insert(2, 3),
        insert(2, 4),
        insert(2, 8),
        insert(ROOT_ID, 2),
    ];
    for op in ops {
        c.apply(op).unwrap();
    }
    c.commit().unwrap();
    let baseline = |c: &mut Core<BaselineEngine>, i: usize| {
        let layout = c.nodes[c.key(2).unwrap() as usize].layout.unwrap();
        let cx = c.text_cx(layout);
        let a = cx.text.attachments[i];
        (cx.alignments.baseline(a.index), a.height)
    };
    // The label's baseline is 15.2 below its top (16 x 0.95), under the
    // chip's padding; the label is 20 tall (16 x 1.25), the chip 28.
    assert_eq!(
        baseline(&mut c, 0),
        (Some(Points(3.0 + 15.2)), Points(28.0))
    );
    // The swatch stands on its bottom edge.
    assert_eq!(baseline(&mut c, 1), (None, Points(10.0)));
    // A style replaces the one before it: the padding goes with each.
    let set = |c: &mut Core<BaselineEngine>, align: &'static str| {
        c.apply(style_op(
            4,
            &[
                ("paddingTop", StyleValue::Number(3.0)),
                ("paddingBottom", StyleValue::Number(5.0)),
                ("verticalAlign", StyleValue::Str(align)),
            ],
        ))
        .unwrap();
        c.commit().unwrap();
    };
    // Another alignment places the box by its edges.
    set(&mut c, "middle");
    assert_eq!(baseline(&mut c, 0).0, None);
    set(&mut c, "baseline");
    assert_eq!(baseline(&mut c, 0).0, Some(Points(3.0 + 15.2)));
}

/// Only text that takes part in a view's flow gives it its baseline: a
/// `display: none` text before the label has no box, so the label's
/// baseline stays the view's, and it is the shown text's once shown; an
/// absolutely positioned text, out of the flow, never gives it.
#[test]
fn a_hidden_or_positioned_text_gives_a_view_in_a_text_no_baseline() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let text = |id: NodeId, size: f32, extra: &[(&'static str, StyleValue)]| {
        let mut style = vec![("fontSize", StyleValue::Number(size))];
        style.extend_from_slice(extra);
        [Op::Create { id, tag: Tag::Text }, style_op(id, &style)]
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 3,
            text: "ab".into(),
        },
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        style_op(
            4,
            &[
                ("paddingTop", StyleValue::Number(3.0)),
                ("paddingBottom", StyleValue::Number(5.0)),
            ],
        ),
    ];
    // A text out of the flow first, then a hidden one, then the label.
    ops.extend(text(10, 40.0, &[("position", StyleValue::Str("absolute"))]));
    ops.extend(text(8, 80.0, &[("display", StyleValue::Str("none"))]));
    ops.extend(text(6, 16.0, &[]));
    ops.extend([
        Op::CreateText {
            id: 11,
            text: "Away".into(),
        },
        Op::CreateText {
            id: 9,
            text: "Big".into(),
        },
        Op::CreateText {
            id: 7,
            text: "NVDA".into(),
        },
        insert(10, 11),
        insert(8, 9),
        insert(6, 7),
        insert(4, 10),
        insert(4, 8),
        insert(4, 6),
        insert(2, 3),
        insert(2, 4),
        insert(ROOT_ID, 2),
    ]);
    for op in ops {
        c.apply(op).unwrap();
    }
    c.commit().unwrap();
    let baseline = |c: &mut Core<BaselineEngine>| {
        let layout = c.nodes[c.key(2).unwrap() as usize].layout.unwrap();
        let cx = c.text_cx(layout);
        let a = cx.text.attachments[0];
        cx.alignments.baseline(a.index)
    };
    let display = |c: &mut Core<BaselineEngine>, value: &'static str| {
        c.apply(style_op(
            8,
            &[
                ("fontSize", StyleValue::Number(80.0)),
                ("display", StyleValue::Str(value)),
            ],
        ))
        .unwrap();
        c.commit().unwrap();
    };
    // The label's: 15.2 below its top (16 x 0.95), under the padding.
    assert_eq!(baseline(&mut c), Some(Points(3.0 + 15.2)));
    // Shown, the big text comes first: its baseline is 76 down.
    display(&mut c, "flex");
    assert_eq!(baseline(&mut c), Some(Points(3.0 + 76.0)));
    // Hidden again, the label's is back.
    display(&mut c, "none");
    assert_eq!(baseline(&mut c), Some(Points(3.0 + 15.2)));
}

#[test]
fn a_lowered_sibling_keeps_a_new_default_view_above_it() {
    let mut c = core();
    let z = |v: f32| style(&[("zIndex", StyleValue::Number(v))]);
    let create = |id| Op::Create { id, tag: Tag::View };
    let append = |child| Op::Insert {
        parent: 1,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![create(2), create(3), create(4), append(2), append(3)],
    );
    let batch = c.commit().unwrap();
    // A first fill: each goes on top, in order.
    assert_eq!(insert_items(&batch), vec![(1, 2, None), (1, 3, None)]);
    // In order, a new view goes below the next sibling.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 1,
            child: 4,
            before: Some(3),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(insert_items(&batch), vec![(1, 4, Some(3))]);
    // 3 lowered below the others: 4, inserted again before it, now goes on
    // top, not below 3.
    apply(
        &mut c,
        vec![Op::SetStyle {
            id: 3,
            style: z(-1.0),
            patch: StylePatch::default(),
        }],
    );
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 1,
                child: 4,
            },
            Op::Insert {
                parent: 1,
                child: 4,
                before: Some(3),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(insert_items(&batch), vec![(1, 4, None)]);
}

#[test]
fn a_bubble_widened_by_its_content_is_as_tall_as_its_text_there() {
    for scroll in [false, true] {
        let (bubble, text) = widened_bubble(scroll, 300.0);

        assert_eq!(
            bubble.size.height.0,
            text.size.height.0 + 20.0 + 20.0,
            "scroll={scroll}"
        );
    }
}

/// A view taking its parent's corners (`Prop::ParentCorners`) has the
/// parent's radii less its border and padding, whether a class or the
/// inline style sets them, and takes new ones when the parent's change;
/// one inside it taking its corners too passes them on (#4258).
#[test]
fn parent_corners_follow_the_parent_inside_its_border_and_padding() {
    let mut c = core();
    view_with_classes(&mut c, 2, "rounded-3xl border");
    let child = |c: &mut Core<FakeEngine>, id: NodeId, parent: NodeId| {
        apply(
            c,
            vec![
                Op::Create { id, tag: Tag::View },
                Op::SetProp {
                    id,
                    prop: Prop::ParentCorners(true),
                },
                Op::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            ],
        );
    };
    child(&mut c, 3, 2);
    child(&mut c, 4, 3);
    let radii = |s: &ViewStyle| {
        let r = s.corner_radius;
        [r.top_left, r.top_right, r.bottom_right, r.bottom_left].map(|r| r.unwrap().0)
    };
    let batch = c.commit().unwrap();
    // `rounded-3xl` is 24 points, `border` 1.
    assert_eq!(radii(&view_style_of(&batch, 3).unwrap()), [23.0; 4]);
    assert_eq!(radii(&view_style_of(&batch, 4).unwrap()), [23.0; 4]);
    // The mounted radii track the used border even without a style edit.
    at_ratio(&mut c, 1.25);
    let batch = c.commit().unwrap();
    for id in [3, 4] {
        assert_eq!(radii(&view_style_of(&batch, id).unwrap()), [24.0 - 0.8; 4]);
    }
    at_ratio(&mut c, 1.0);
    // Padding moves the inner edge in further.
    c.apply(class_op(2, "rounded-3xl border p-2")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(radii(&view_style_of(&batch, 3).unwrap()), [15.0; 4]);
    assert_eq!(radii(&view_style_of(&batch, 4).unwrap()), [15.0; 4]);
    // The inline style's corners, one of them its own.
    apply(
        &mut c,
        vec![
            class_op(2, ""),
            style_op(
                2,
                &[
                    ("borderRadius", StyleValue::Number(10.0)),
                    ("borderTopLeftRadius", StyleValue::Number(30.0)),
                ],
            ),
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        radii(&view_style_of(&batch, 4).unwrap()),
        [30.0, 10.0, 10.0, 10.0]
    );
}

/// Without a native header (desktop), a screen's drawn `header` is a view
/// in its screen: a view in it is measured from the window, with the
/// offset of whatever is beside the stack, so an overlay anchored to it
/// opens at the view (#4227).
#[test]
fn a_view_in_a_drawn_header_is_measured_from_the_window() {
    let mut c = core();
    c.set_header_heights(crate::NO_NATIVE_HEADER.0, crate::NO_NATIVE_HEADER.1);
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 30,
                tag: Tag::View,
            },
            style_op(
                30,
                &[
                    ("flex", StyleValue::Number(1.0)),
                    ("flexDirection", StyleValue::Str("row")),
                ],
            ),
            Op::Create {
                id: 20,
                tag: Tag::View,
            },
            style_op(20, &[("width", StyleValue::Number(224.0))]),
            Op::Create {
                id: 2,
                tag: Tag::Stack,
            },
            style_op(2, &[("flex", StyleValue::Number(1.0))]),
            Op::Create {
                id: 3,
                tag: Tag::Screen,
            },
            Op::Create {
                id: 4,
                tag: Tag::HeaderItem,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::HeaderSlot(crate::HeaderSlot::Header),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("justifyContent", StyleValue::Str("flex-end")),
                    ("height", StyleValue::Number(44.0)),
                ],
            ),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(
                8,
                &[
                    ("width", StyleValue::Number(28.0)),
                    ("height", StyleValue::Number(28.0)),
                ],
            ),
            Op::Create {
                id: 16,
                tag: Tag::View,
            },
            style_op(16, &[("flex", StyleValue::Number(1.0))]),
            insert(6, 8),
            insert(4, 6),
            insert(3, 4),
            insert(3, 16),
            insert(2, 3),
            insert(30, 20),
            insert(30, 2),
            insert(ROOT_ID, 30),
        ],
    );
    c.set_viewport(size_pt(1024.0, 480.0));
    c.commit().unwrap();
    let m = c.measure(8).expect("laid out");
    assert_eq!(m.page.x.0, 1024.0 - 28.0);
    assert_eq!(m.page.y.0, 0.0);
}

#[test]
fn a_shared_element_starts_where_its_pair_showed_and_moves_to_its_frame() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = move_shared(&mut c, Some("photo"));
    // The old one showed at (0, 10) in the window; the new one's parent is
    // at (50, 0): it starts at (-50, 10), 20×20, then moves to its frame.
    let frames: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::Frame { id: 10, frame } => Some(*frame),
            _ => None,
        })
        .collect();
    assert_eq!(
        frames,
        vec![rect(-50.0, 10.0, 20.0, 20.0), rect(0.0, 30.0, 40.0, 40.0)]
    );
    let animated: Vec<_> = animated_frames(&batch)
        .into_iter()
        .filter(|(id, _)| *id == 10)
        .collect();
    assert_eq!(
        animated,
        vec![
            (10, None),
            (10, Some(super::shared::DEFAULT_SHARED_TRANSITION))
        ]
    );
}

/// The `FrameContent` items of `batch` for view `id`, each with whether
/// the next frame of `id` after it animates.
fn frame_contents(
    batch: &MountBatch,
    id: NodeId,
) -> Vec<(crate::SharedResize, Size<Points>, bool)> {
    let mut current = None;
    let mut pending = None;
    let mut out = Vec::new();
    for item in &batch.items {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::FrameContent {
                id: v,
                resize,
                size,
            } if *v == id => {
                pending = Some((*resize, *size));
            }
            MountItem::Frame { id: v, .. } if *v == id => {
                if let Some((resize, size)) = pending.take() {
                    out.push((resize, size, current.is_some()));
                }
            }
            _ => {}
        }
    }
    out
}

#[test]
fn a_shared_element_clips_its_content_to_its_moving_bounds() {
    let mut c = core();
    shared_scene(&mut c);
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
                    ("width", StyleValue::Number(40.0)),
                    ("height", StyleValue::Number(40.0)),
                ],
            ),
            prop_op(10, Prop::SharedResize(crate::SharedResize::Clip)),
            prop_op(10, Prop::SharedElement(Some("photo".into()))),
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // Its content, laid out at its own 40×40, is clipped while it moves,
    // and the core sends nothing more for it.
    assert_eq!(
        frame_contents(&batch, 10),
        vec![(
            crate::SharedResize::Clip,
            crate::geometry::size(px(40.0), px(40.0)),
            true
        )]
    );
}

#[test]
fn a_shared_element_scales_its_content_from_its_own_size() {
    let mut c = core();
    shared_scene(&mut c);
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
                    ("width", StyleValue::Number(40.0)),
                    ("height", StyleValue::Number(30.0)),
                ],
            ),
            Op::SetProp {
                id: 10,
                prop: Prop::SharedResize(crate::SharedResize::Scale),
            },
            Op::SetProp {
                id: 10,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_contents(&batch, 10),
        vec![(
            crate::SharedResize::Scale,
            crate::geometry::size(px(40.0), px(30.0)),
            true
        )]
    );
}

#[test]
fn a_view_without_a_pair_follows_no_content() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = move_shared(&mut c, None);
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::FrameContent { .. }))
    );
}

#[test]
fn a_shared_resize_alone_is_forgotten_when_reset() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let key = c.key(8).unwrap();
    apply(
        &mut c,
        vec![prop_op(8, Prop::SharedResize(crate::SharedResize::Scale))],
    );
    // Nothing to mount: it is kept beside the node.
    let _ = c.commit();
    assert_eq!(c.shared.views[&key].resize, crate::SharedResize::Scale);
    apply(
        &mut c,
        vec![
            prop_op(8, Prop::SharedElement(None)),
            prop_op(8, Prop::SharedResize(crate::SharedResize::Layout)),
        ],
    );
    let _ = c.commit();
    assert!(c.shared.views.is_empty());
}

#[test]
fn shared_scale_fills_the_width_and_centers() {
    let content = crate::geometry::size(px(340.0), px(400.0));
    let (k, at) =
        crate::SharedResize::scale_to(content, crate::geometry::size(px(120.0), px(80.0))).unwrap();
    assert_eq!(k, 120.0 / 340.0);
    assert_eq!(at.x, px(0.0));
    assert!((at.y.0 - (80.0 - 400.0 * k) / 2.0).abs() < 1e-4);
    // At its own size it is drawn as it is.
    assert_eq!(
        crate::SharedResize::scale_to(content, content),
        Some((1.0, crate::geometry::point(px(0.0), px(0.0))))
    );
    assert_eq!(
        crate::SharedResize::scale_to(crate::geometry::size(px(0.0), px(10.0)), content),
        None
    );
}

#[test]
fn a_shared_element_moves_with_its_transition() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let spring = crate::LayoutTransition::spring(crate::element::Spring::default());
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
            Op::SetProp {
                id: 10,
                prop: Prop::SharedTransition(Some(spring)),
            },
            Op::SetProp {
                id: 10,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(animated_frames(&batch).contains(&(10, Some(spring))));
}

#[test]
fn views_without_a_shared_key_appear_in_place() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = move_shared(&mut c, None);
    let frames: Vec<_> = animated_frames(&batch)
        .into_iter()
        .filter(|(id, _)| *id == 10)
        .collect();
    assert_eq!(frames, vec![(10, None)]);
    assert!(c.shared.views.is_empty(), "the released key is forgotten");
}

#[test]
fn a_moving_shared_element_draws_above_its_neighbours_until_it_settles() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    // A third cell after the second, drawn over it.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            style_op(12, &[("width", Number(50.0))]),
            Op::Insert {
                parent: 2,
                child: 12,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let batch = move_shared(&mut c, Some("photo"));
    // The cell it moves into goes over the third, and the row over its
    // siblings (none here): the moving view is on top of all.
    let inserts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::Insert {
                parent,
                child,
                before,
            } => Some((*parent, *child, *before)),
            _ => None,
        })
        .collect();
    assert!(inserts.contains(&(2, 6, None)), "{inserts:?}");
    // Back between its siblings once the move settled.
    c.run_component_tasks();
    let due = c.next_task_timer().expect("the move's timer waits");
    std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
    c.run_component_tasks();
    let batch = c.commit().unwrap();
    assert!(
        batch.items.iter().any(|m| matches!(
            m,
            MountItem::Insert {
                parent: 2,
                child: 6,
                before: Some(12)
            }
        )),
        "{:?}",
        batch.items
    );
    assert_eq!(c.next_task_timer(), None);
}

#[test]
fn a_shared_element_already_on_top_moves_no_native_view() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    // The cell it moves into is the last of the row, and the row the
    // only child of the root: lifting them changes no native order, so
    // no view is taken out and put back (a pass over its subtree).
    let batch = move_shared(&mut c, Some("photo"));
    let inserts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::Insert { parent, child, .. } => Some((*parent, *child)),
            _ => None,
        })
        .collect();
    assert_eq!(inserts, vec![(6, 10)]);
    // Nor once the move settled.
    c.run_component_tasks();
    let due = c.next_task_timer().expect("the move's timer waits");
    std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
    c.run_component_tasks();
    if let Some(batch) = c.commit() {
        assert!(
            !batch
                .items
                .iter()
                .any(|m| matches!(m, MountItem::Insert { .. })),
            "{:?}",
            batch.items
        );
    }
    assert_eq!(c.next_task_timer(), None);
}

#[test]
fn shared_bounds_crossfade_and_take_their_pairs_corners() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(
        &mut c,
        vec![
            style_op(
                8,
                &[
                    ("width", Number(20.0)),
                    ("height", Number(20.0)),
                    ("borderRadius", Number(8.0)),
                ],
            ),
            Op::SetProp {
                id: 8,
                prop: Prop::SharedBounds(Some("card".into())),
            },
        ],
    );
    c.commit().unwrap();
    // The row moves down 5 in the same commit: the old view goes onto the
    // new bounds as laid out after it.
    apply(
        &mut c,
        vec![
            style_op(
                2,
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("height", Number(100.0)),
                    ("paddingTop", Number(5.0)),
                ],
            ),
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
            Op::SetProp {
                id: 10,
                prop: Prop::SharedBounds(Some("card".into())),
            },
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // The bounds move as a shared element's do.
    assert!(
        animated_frames(&batch).contains(&(10, Some(super::shared::DEFAULT_SHARED_TRANSITION)))
    );
    // The new content fades in from the old one's corners to its own.
    let styles: Vec<_> = batch
        .items
        .iter()
        .filter_map(|m| match m {
            MountItem::ViewStyle { id: 10, style } => Some(style.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    assert_eq!(styles[0].opacity, 0.0);
    assert_eq!(styles[0].border_radius, px(8.0));
    assert!(styles[0].transition.is_none());
    assert_eq!(styles[1].opacity, 1.0);
    assert_eq!(styles[1].border_radius, px(0.0));
    let t = styles[1].transition.expect("a style transition");
    assert!(t.properties.has(crate::TransitionProps::OPACITY));
    assert!(t.properties.has(crate::TransitionProps::SHAPE));
    assert_eq!(
        t.duration,
        super::shared::DEFAULT_SHARED_TRANSITION.duration_ms
    );
    // The old one fades out: its removal runs a delete phase, and it moves
    // onto the new bounds first: (50, 35) in the window, 40×40, in its
    // parent now at (0, 5).
    let at = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::Remove { id: 8 }))
        .expect("the old view is removed");
    assert!(matches!(
        batch.items[at - 1],
        MountItem::Frame { id: 8, frame } if frame == rect(50.0, 30.0, 40.0, 40.0)
    ));
    assert!(matches!(
        batch.items[at - 2],
        MountItem::LayoutAnimation(crate::LayoutAnimation {
            update: Some(_),
            delete: Some(_),
            ..
        })
    ));
    assert!(matches!(
        batch.items[at + 1],
        MountItem::LayoutAnimation(crate::LayoutAnimation { delete: None, .. })
    ));
    // Their content follows the bounds by its layout: nothing is clipped
    // or scaled.
    assert!(frame_contents(&batch, 10).is_empty());
    assert!(frame_contents(&batch, 8).is_empty());
}

#[test]
fn shared_bounds_restores_an_active_layout_animation() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(
        &mut c,
        vec![
            style_op(8, &[("width", Number(20.0)), ("height", Number(20.0))]),
            Op::SetProp {
                id: 8,
                prop: Prop::SharedBounds(Some("card".into())),
            },
        ],
    );
    c.commit().unwrap();
    let active = crate::LayoutAnimation::EASE_IN_EASE_OUT;
    apply(
        &mut c,
        vec![
            Op::Command {
                id: 1,
                command: Command::LayoutAnimation(active),
            },
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
            Op::SetProp {
                id: 10,
                prop: Prop::SharedBounds(Some("card".into())),
            },
            Op::Insert {
                parent: 6,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let last_layout = batch
        .items
        .iter()
        .rev()
        .find_map(|m| match m {
            MountItem::LayoutAnimation(a) => Some(*a),
            _ => None,
        })
        .expect("a layout animation");
    assert_eq!(last_layout, active);
    let at = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::Remove { id: 8 }))
        .expect("the old view is removed");
    assert!(matches!(
        batch.items[at + 1],
        MountItem::LayoutAnimation(a) if a == active
    ));
}

#[test]
fn a_shared_element_does_not_crossfade() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = move_shared(&mut c, Some("photo"));
    assert!(!batch.items.iter().any(|m| matches!(
        m,
        MountItem::LayoutAnimation(crate::LayoutAnimation {
            delete: Some(_),
            ..
        })
    )));
    assert!(!batch.items.iter().any(
        |m| matches!(m, MountItem::ViewStyle { id: 10, style } if style.transition.is_some())
    ));
}

/// A modal is laid out as its own root, and the platform decides where it
/// sits: a view in one is not at the window position its parent chain
/// gives, so the box the row left does not pair with it (#5425).
#[test]
fn a_shared_element_does_not_pair_across_a_dialog() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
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
                id: 12,
                tag: Tag::Modal,
            },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
            Op::SetProp {
                id: 10,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 12,
                child: 10,
                before: None,
            },
            Op::Insert {
                parent: 6,
                child: 12,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // It is placed where it is, with no frame from its pair's.
    let old = rect(0.0, 0.0, 20.0, 20.0).size;
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Frame { id: 10, frame } if frame.size == old)),
        "{:?}",
        batch.items
    );
    assert!(
        !animated_frames(&batch)
            .iter()
            .any(|&(id, t)| id == 10 && t.is_some()),
        "{:?}",
        batch.items
    );
}

/// Both ends in one modal pair as anywhere else.
#[test]
fn a_shared_element_pairs_inside_a_dialog() {
    use StyleValue::Number;
    let mut c = core();
    shared_scene(&mut c);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 12,
                tag: Tag::Modal,
            },
            Op::Insert {
                parent: 12,
                child: 8,
                before: None,
            },
            Op::Insert {
                parent: 6,
                child: 12,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 12,
                child: 8,
            },
            Op::Release { id: 8 },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            style_op(10, &[("width", Number(40.0)), ("height", Number(40.0))]),
            Op::SetProp {
                id: 10,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 12,
                child: 10,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let old = rect(0.0, 0.0, 20.0, 20.0).size;
    assert!(
        batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Frame { id: 10, frame } if frame.size == old)),
        "{:?}",
        batch.items
    );
}

#[test]
fn shared_coordinates_round_trip_through_scrolls_zooms_lists_and_layout_roots() {
    let mut c = core();
    zoom_coordinate_scene(&mut c);
    for child in [101, 102, 103, 104, 105, 106] {
        assert_window_inverse_round_trip(&c, child);
    }
}

#[test]
fn shared_elements_entering_zoomed_containers_start_where_their_pairs_showed() {
    let mut c = core();
    zoom_coordinate_scene(&mut c);
    let target = placed(20.0, 30.0, 40.0, 40.0);
    apply_parts(
        &mut c,
        [
            replacement_ops(20, ROOT_ID, 30, 2, &target, "direct", false),
            replacement_ops(22, ROOT_ID, 32, 6, &target, "wrapped", false),
            replacement_ops(24, ROOT_ID, 34, 10, &target, "nested", false),
        ],
    );
    let batch = c.commit().unwrap();
    let target = rect(20.0, 30.0, 40.0, 40.0);
    for (id, start) in [
        (30, rect(-6.5, -4.5, 10.0, 10.0)),
        (32, rect(-11.5, -11.5, 10.0, 10.0)),
        (34, rect(4.25, 9.25, 5.0, 5.0)),
    ] {
        assert_frames_close(&frames_of(&batch, id), &[start, target]);
    }
}

#[test]
fn a_shared_element_replaced_at_the_same_zoomed_frame_does_not_move() {
    let mut c = core();
    zoom_coordinate_scene(&mut c);
    // Non-binary scale and offsets make the window round trip carry float
    // rounding rather than cancel exactly.
    c.set_scroll_offset(2, point(px(37.25), px(41.5)), u32::MAX);
    c.set_zoom(2, 1.3);
    let target = placed(20.0, 30.0, 40.0, 40.0);
    let batch = replace_shared(&mut c, 20, ROOT_ID, 30, 2, &target, "direct");
    assert_frames_close(
        &frames_of(&batch, 30),
        &[
            rect(-4.423077, -5.769231, 15.384615, 15.384615),
            rect(20.0, 30.0, 40.0, 40.0),
        ],
    );

    // Once it got there: on its way it goes on (`shared_motion.rs`).
    c.settle_shared(30);
    let batch = replace_shared(&mut c, 30, 2, 32, 2, &target, "direct");
    assert_frames_close(&frames_of(&batch, 32), &[rect(20.0, 30.0, 40.0, 40.0)]);
    assert!(
        !animated_frames(&batch)
            .iter()
            .any(|&(id, transition)| id == 32 && transition.is_some()),
        "{:?}",
        batch.items
    );
}

#[test]
fn shared_coordinates_round_trip_in_own_and_parent_viewport_lists() {
    list_round_trip(false);
    list_round_trip(true);
}

#[test]
fn a_shared_bounds_fade_out_unscales_between_two_zoomed_scroll_views() {
    // Old is in wrapper 6 below zoom-2 scroll 4; new is in zoom-1.3
    // scroll 14. The fade moves in wrapper 6's coordinates.
    let mut c = core();
    zoom_coordinate_scene(&mut c);
    apply(
        &mut c,
        replacement_ops(40, 6, 41, 14, &placed(30.0, 20.0, 40.0, 40.0), "card", true),
    );
    let batch = c.commit().unwrap();
    assert_frames_close(
        &frames_of(&batch, 40),
        &[rect(20.0, 30.0, 20.0, 20.0), rect(31.0, 36.0, 26.0, 26.0)],
    );
}

/// The gallery's shared element card: a 160 tall box over a row of four
/// tiles (`tile-N`). Opening tile 4 puts a new row with the large view
/// (`tile-4`) in the box, and the whole row of tiles is made again (tile 4
/// a blank). The large view moves from tile 4 up over tiles 2 and 3: the
/// box must go above the tiles' row for the move (NSH #4247). Tiles 1–3
/// move too (the blank has no padding, so they grow a little) but only
/// within the row: they must not lift the row back over the box.
#[test]
fn an_opening_shared_element_draws_above_the_row_it_leaves() {
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let batch = open_tile_card(&mut c, &mut tree);
    assert!(
        batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Frame { id: 22, frame } if frame.origin.y.0 > 100.0)),
        "the large view starts at tile 4: {:?}",
        batch.items
    );
    assert!(
        animated_frames(&batch)
            .iter()
            .any(|&(id, t)| id == 30 && t.is_some()),
        "tile 1 moves as well: {:?}",
        batch.items
    );
    assert_eq!(
        tree[&2],
        vec![6, 4],
        "the box goes above the tiles: {:?}",
        batch.items
    );
    assert_eq!(tree[&4], vec![20]);
    assert_eq!(tree[&20], vec![22]);
}

/// Closing the gallery's large view before its move settles: the row
/// made with it (20), which its move lifts, is released before it in the
/// same commit, and the row's key is then given to a new view. Nothing
/// reads the freed key, and the views the moves lifted go back to their
/// own `zIndex`.
#[test]
fn a_shared_element_closed_while_it_moves_puts_back_what_it_lifted() {
    use StyleValue::Number;
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    open_tile_card(&mut c, &mut tree);
    c.run_component_tasks();
    let z = |c: &Core<FakeEngine>, id: NodeId| c.nodes[c.key(id).unwrap() as usize].z_index;
    for id in [4, 20, 22] {
        assert!(c.shared.lifted.contains_key(&id), "{id} lifted");
    }
    let row = c.key(20).unwrap();

    // Close it at once: the blank goes, the row and the large view in it
    // are released (the row first), tile 4 comes back keyed, and a new
    // view fills the box.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 6,
                child: 36,
            },
            Op::Release { id: 36 },
            Op::Remove {
                parent: 4,
                child: 20,
            },
            Op::Release { id: 20 },
            Op::Release { id: 22 },
            Op::Create {
                id: 40,
                tag: Tag::View,
            },
            style_op(
                40,
                &[
                    ("height", Number(64.0)),
                    ("flexGrow", Number(1.0)),
                    ("flexBasis", Number(0.0)),
                    ("padding", Number(10.0)),
                ],
            ),
            Op::SetProp {
                id: 40,
                prop: Prop::SharedElement(Some("tile-4".into())),
            },
            Op::Insert {
                parent: 6,
                child: 40,
                before: None,
            },
            Op::Create {
                id: 42,
                tag: Tag::View,
            },
            style_op(42, &[("flex", Number(1.0))]),
            Op::Insert {
                parent: 4,
                child: 42,
                before: None,
            },
        ],
    );
    assert_eq!(c.key(42).unwrap(), row, "the row's key is given again");
    let batch = c.commit().unwrap();
    play_native(&mut tree, &batch);
    for id in [20, 22] {
        assert!(!c.shared.lifted.contains_key(&id), "{id} forgotten");
    }
    // The box, lifted by the large view's move alone, is back in place;
    // tile 4 moving back lifts itself and the tiles' row.
    assert!(!c.shared.lifted.contains_key(&4));
    assert_eq!(z(&c, 4), 0);
    assert_eq!(z(&c, 42), 0);
    assert!(c.shared.lifted.contains_key(&40));
    assert!(c.shared.lifted.contains_key(&6));
    assert_eq!(tree[&2], vec![4, 6], "{:?}", batch.items);
    assert_eq!(tree[&4], vec![42]);

    // Once every move settled, nothing stays lifted.
    c.run_component_tasks();
    clock.advance_to(crate::time::now() + std::time::Duration::from_secs(2));
    c.run_component_tasks();
    c.commit();
    assert!(c.shared.lifted.is_empty(), "{:?}", c.shared.lifted);
    for id in [4, 6, 30, 40, 42] {
        assert_eq!(z(&c, id), 0, "{id}");
    }
    assert_eq!(c.next_task_timer(), None);
}

/// The gallery's shared bounds card: a 232 tall box (2) holding two rows
/// (4, 6) of album cards (10, 12 / 14, 16, each with a label), keyed
/// `card-N`. Opening card 3 renders its detail (20, with a label) in the
/// box instead of the rows; closing renders the rows again. At no frame
/// may neither end show (NSH #4247): the old view shows at its frame first
/// and fades while the bounds move, even when it leaves with its row, and
/// it is kept natively until the move settles.
#[test]
fn a_shared_bounds_old_view_shows_until_the_move_settles() {
    use StyleValue::{Number, Str};
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = core();
    let mut tree = rustc_hash::FxHashMap::default();
    let row = |id: NodeId, cards: [(NodeId, u32); 2]| {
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
    };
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
    ops.extend(row(4, [(10, 1), (12, 2)]));
    ops.extend(row(6, [(14, 3), (16, 4)]));
    apply(&mut c, ops);
    play_fading(&mut tree, &c.commit().unwrap());
    let deletes = |items: &[(MountItem, crate::LayoutAnimation)]| -> Vec<NodeId> {
        items
            .iter()
            .filter_map(|(m, _)| match m {
                MountItem::Delete { id } => Some(*id),
                _ => None,
            })
            .collect()
    };
    let frames_of = |items: &[(MountItem, crate::LayoutAnimation)], of: NodeId| {
        items
            .iter()
            .filter_map(|(m, a)| match m {
                MountItem::Frame { id, frame } if *id == of => Some((*frame, a.update.is_some())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let fades = |items: &[(MountItem, crate::LayoutAnimation)], of: NodeId| {
        items.iter().any(|(m, a)| {
            matches!(m, MountItem::Remove { id } if *id == of)
                && a.delete
                    .is_some_and(|t| t.property == crate::LayoutProperty::Opacity)
        })
    };

    // Open card 3: both rows go (with card 3 in the second) and are
    // released, and the detail comes in the box.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 4,
            },
            Op::Remove {
                parent: 2,
                child: 6,
            },
            Op::Release { id: 4 },
            Op::Release { id: 10 },
            Op::Release { id: 11 },
            Op::Release { id: 12 },
            Op::Release { id: 13 },
            Op::Release { id: 6 },
            Op::Release { id: 14 },
            Op::Release { id: 15 },
            Op::Release { id: 16 },
            Op::Release { id: 17 },
            Op::Create {
                id: 20,
                tag: Tag::View,
            },
            style_op(20, &[("flex", Number(1.0)), ("borderRadius", Number(6.0))]),
            Op::SetProp {
                id: 20,
                prop: Prop::SharedBounds(Some("card-3".into())),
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
        ],
    );
    let batch = c.commit().unwrap();
    let items = play_fading(&mut tree, &batch);
    // Card 3 and its label stay natively for the fade; the rest goes.
    let gone = deletes(&items);
    assert!(
        !gone.contains(&14) && !gone.contains(&15),
        "card 3 is kept for its fade: {:?}",
        batch.items
    );
    assert!(gone.contains(&6) && gone.contains(&16), "{gone:?}");
    // It shows in the box, over the detail, where it showed (the second
    // row's place), and fades out while its frame moves onto the detail's.
    assert_eq!(tree[&2], vec![20, 14], "{:?}", batch.items);
    assert_eq!(tree[&14], vec![15]);
    assert_eq!(
        frames_of(&items, 14),
        vec![
            (rect(0.0, 80.0, 158.0, 72.0), false),
            (rect(0.0, 0.0, 324.0, 232.0), true)
        ],
        "{:?}",
        batch.items
    );
    assert!(fades(&items, 14), "{:?}", batch.items);
    // The batch's layout animation is back after it.
    assert_eq!(items.last().unwrap().1, crate::LayoutAnimation::default());

    // Once the move settles, card 3 is deleted with its label.
    c.run_component_tasks();
    clock.advance_to(crate::time::now() + std::time::Duration::from_secs(2));
    c.run_component_tasks();
    let batch = c.commit().expect("the old card's deletion");
    let items = play_fading(&mut tree, &batch);
    assert_eq!(deletes(&items), vec![14, 15], "{:?}", batch.items);

    // Close: the detail is removed and released, the rows come back.
    let mut ops = vec![
        Op::Remove {
            parent: 2,
            child: 20,
        },
        Op::Release { id: 20 },
        Op::Release { id: 21 },
    ];
    ops.extend(row(30, [(32, 1), (34, 2)]));
    ops.extend(row(36, [(38, 3), (40, 4)]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let items = play_fading(&mut tree, &batch);
    let gone = deletes(&items);
    assert!(
        !gone.contains(&20) && !gone.contains(&21),
        "the detail is kept for its fade: {:?}",
        batch.items
    );
    // It shows over the rows, at its frame, and fades out while it moves
    // onto card 3's bounds.
    assert_eq!(tree[&2], vec![30, 36, 20], "{:?}", batch.items);
    assert_eq!(
        frames_of(&items, 20),
        vec![
            (rect(0.0, 0.0, 324.0, 232.0), false),
            (rect(0.0, 80.0, 158.0, 72.0), true)
        ],
        "{:?}",
        batch.items
    );
    assert!(fades(&items, 20), "{:?}", batch.items);
    c.run_component_tasks();
    clock.advance_to(crate::time::now() + std::time::Duration::from_secs(2));
    c.run_component_tasks();
    let batch = c.commit().expect("the detail's deletion");
    let items = play_fading(&mut tree, &batch);
    assert_eq!(deletes(&items), vec![20, 21], "{:?}", batch.items);
    assert_eq!(c.next_task_timer(), None);
}

#[test]
fn retag_in_place_preserves_order_and_avoids_shifts() {
    for order_kind in ["forward", "reverse", "shuffled"] {
        let measure = |n: u32| -> (usize, usize, Vec<NodeId>) {
            let mut c = core();
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: 2,
                        tag: Tag::View,
                    },
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            c.commit();
            for i in 0..n {
                let id = 10 + i;
                c.apply(Op::Create { id, tag: Tag::View }).unwrap();
                c.apply(Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                })
                .unwrap();
            }
            let mut indices: Vec<u32> = (0..n).collect();
            match order_kind {
                "forward" => {}
                "reverse" => indices.reverse(),
                "shuffled" => {
                    let mut s: u64 = 0xdead_beef_cafe_babe;
                    for i in (1..indices.len()).rev() {
                        s ^= s << 13;
                        s ^= s >> 7;
                        s ^= s << 17;
                        let j = (s as usize) % (i + 1);
                        indices.swap(i, j);
                    }
                }
                _ => unreachable!(),
            }
            c.components.shift_work.set(0);
            c.components.placing_work.set(0);
            for &i in &indices {
                let tag = match i % 4 {
                    0 => Tag::Text,
                    1 => Tag::Image,
                    2 => Tag::Input,
                    _ => Tag::Canvas,
                };
                assert!(c.retag(10 + i, tag));
            }
            c.end_retags();
            let shifts = c.components.shift_work.get();
            let placing = c.components.placing_work.get();
            let batch = c.commit().unwrap();
            // Every retagged node is created once with its new ViewKind and
            // appears in logical & layout order.
            let mut seen_create = std::collections::HashSet::new();
            for item in &batch.items {
                if let MountItem::Create { id, kind } = item {
                    assert!(seen_create.insert(*id), "duplicate Create for {id}");
                    if *id >= 10 {
                        let expected = match (*id - 10) % 4 {
                            0 => ViewKind::Text,
                            1 => ViewKind::Image,
                            2 => ViewKind::Input,
                            _ => ViewKind::Canvas,
                        };
                        assert_eq!(*kind, expected);
                    }
                }
            }
            let parent_key = c.key(2).unwrap();
            let child_ids: Vec<NodeId> = c.nodes[parent_key as usize]
                .children
                .iter()
                .map(|&k| c.nodes[k as usize].id)
                .collect();
            let expected_ids: Vec<NodeId> = (0..n).map(|i| 10 + i).collect();
            assert_eq!(child_ids, expected_ids);
            let parent_layout = c.nodes[parent_key as usize].layout.unwrap();
            let layout_ids: Vec<NodeId> = c
                .layout
                .children(parent_layout)
                .iter()
                .map(|&l| {
                    let k = c
                        .nodes
                        .iter()
                        .find(|(_, node)| node.layout == Some(l))
                        .unwrap()
                        .0;
                    c.nodes[k].id
                })
                .collect();
            assert_eq!(layout_ids, expected_ids);
            (shifts, placing, child_ids)
        };

        let (few_shifts, few_placing, _) = measure(200);
        let (many_shifts, many_placing, _) = measure(800);
        assert_eq!(
            few_shifts, 0,
            "order={order_kind}: in-place retag should not shift siblings"
        );
        assert_eq!(
            many_shifts, 0,
            "order={order_kind}: in-place retag should not shift siblings"
        );
        assert!(
            many_placing <= 5 * few_placing.max(1),
            "order={order_kind}: retag placing_work grew quadratically: {few_placing} -> {many_placing}"
        );
    }

    // Inline View inside Text still falls back so Text retag drops its layout node and becomes a span.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    assert!(c.retag(3, Tag::Text));
    c.end_retags();
    let k3 = c.key(3).unwrap();
    assert!(c.nodes[k3 as usize].inline);
    assert!(c.nodes[k3 as usize].layout.is_none());
}

/// What the first commit mounts and reports for node 3 in a row, a `tag`:
/// made one, or a view that becomes one in the same batch. `rare`: it has
/// set one of the properties few nodes set before. `rtl`: the row lays out
/// from right to left.
fn mounted_as(tag: Tag, retagged: bool, rare: bool, rtl: bool) -> (Vec<String>, String) {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        web_views: false,
        ..Default::default()
    });
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(
                2,
                &[
                    ("height", StyleValue::Number(50.0)),
                    (
                        "direction",
                        StyleValue::Str(if rtl { "rtl" } else { "ltr" }),
                    ),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: if retagged { Tag::View } else { tag },
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    if rare {
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 3,
                prop: Prop::ParentCorners(true),
            }],
        );
    }
    let key = c.key(3).unwrap() as usize;
    assert_eq!(retagged && !rare, retagged && c.nodes[key].rare.is_none());
    if retagged {
        assert!(c.retag(3, tag));
        c.end_retags();
    }
    if shader_role(tag).is_some() {
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 3,
                prop: Prop::ShaderSource(Some(
                    "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }".into(),
                )),
            }],
        );
    }
    let mut items: Vec<String> = c
        .commit()
        .unwrap()
        .items
        .into_iter()
        .map(|item| match item {
            // Each source set has a revision of its own.
            MountItem::Shader {
                id,
                layer: Some(layer),
            } => {
                let mut layer = (*layer).clone();
                layer.source_revision = 0;
                format!("Shader {id} {layer:?}")
            }
            item => format!("{item:?}"),
        })
        .collect();
    items.sort();
    (items, format!("{:?}", js_events(&mut c)))
}

/// A component's root makes its host's view a node of its kind: it has all
/// that a node made of that kind starts with.
#[test]
fn a_retagged_view_mounts_what_a_node_made_of_its_kind_does() {
    let mut differ = Vec::new();
    for tag in [
        Tag::View,
        Tag::Text,
        Tag::Image,
        Tag::Scroll,
        Tag::List,
        Tag::Input,
        Tag::Stack,
        Tag::Screen,
        Tag::Modal,
        Tag::HeaderItem,
        Tag::InputAccessory,
        Tag::Canvas,
        Tag::WebView,
        Tag::Video,
        Tag::Native,
        Tag::Overlay,
        Tag::Shader,
        Tag::ShaderEffect,
        Tag::ShaderTransition,
        Tag::ScreenEffect,
        Tag::ScreenTransition,
        Tag::GpuView,
    ] {
        for (rare, rtl) in [(false, false), (true, false), (false, true), (true, true)] {
            let made = mounted_as(tag, false, rare, rtl);
            let retagged = mounted_as(tag, true, rare, rtl);
            if made != retagged {
                differ.push(format!(
                    "{tag:?} (rare: {rare}, rtl: {rtl})\n  made:     {made:?}\n  retagged: {retagged:?}"
                ));
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

#[test]
fn bulk_unmount_preserves_order_layout_spacing_and_slab_reuse() {
    for mode in ["forward", "reverse", "shuffled", "release_only"] {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::View,
                },
                class_op(2, "flex flex-col space-y-2 items-baseline"),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let n = 80u32;
        for i in 0..n {
            let id = 10 + i;
            c.apply(Op::Create { id, tag: Tag::View }).unwrap();
            if i % 17 == 0 {
                c.apply(style_op(id, &[("zIndex", StyleValue::Number(2.0))]))
                    .unwrap();
            } else {
                c.apply(style_op(id, &[("height", StyleValue::Number(10.0))]))
                    .unwrap();
            }
            c.apply(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            })
            .unwrap();
        }
        c.commit();

        // Remove 60 of the 80 children (leaving every 4th child), keeping order.
        let mut to_remove: Vec<u32> = (0..n).filter(|i| i % 4 != 0).collect();
        match mode {
            "forward" | "release_only" => {}
            "reverse" => to_remove.reverse(),
            "shuffled" => {
                let mut s: u64 = 0xfeed_face_1234_5678;
                for i in (1..to_remove.len()).rev() {
                    s ^= s << 13;
                    s ^= s >> 7;
                    s ^= s << 17;
                    let j = (s as usize) % (i + 1);
                    to_remove.swap(i, j);
                }
            }
            _ => unreachable!(),
        }

        // Keep one detached child alive (not released) to verify reinsertion
        // into the same parent before commit flushes cleanly.
        let reinsert_id = 10 + to_remove[0];
        for (idx, &i) in to_remove.iter().enumerate() {
            let id = 10 + i;
            if mode == "release_only" && idx > 0 {
                c.apply(Op::Release { id }).unwrap();
            } else {
                c.apply(Op::Remove {
                    parent: 2,
                    child: id,
                })
                .unwrap();
                if idx > 0 {
                    c.apply(Op::Release { id }).unwrap();
                }
            }
        }

        // Create brand-new nodes (reusing freed slab keys in Core and LayoutTree)
        // and insert them + the detached child back into parent 2 before commit.
        c.apply(Op::Create {
            id: 500,
            tag: Tag::View,
        })
        .unwrap();
        c.apply(style_op(500, &[("height", StyleValue::Number(10.0))]))
            .unwrap();
        c.apply(Op::Insert {
            parent: 2,
            child: 500,
            before: None,
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: 2,
            child: reinsert_id,
            before: None,
        })
        .unwrap();

        c.commit();
        let parent_key = c.key(2).unwrap();
        assert_parent_rank_and_created_invariants(&c, parent_key);
        c.layout.assert_aligned_invariants();

        let mut expected: Vec<NodeId> = (0..n).filter(|i| i % 4 == 0).map(|i| 10 + i).collect();
        expected.push(500);
        expected.push(reinsert_id);

        let got_children: Vec<NodeId> = c.nodes[parent_key as usize]
            .children
            .iter()
            .map(|&k| c.nodes[k as usize].id)
            .collect();
        assert_eq!(
            got_children, expected,
            "mode={mode}: logical children mismatch"
        );

        let parent_layout = c.nodes[parent_key as usize].layout.unwrap();
        assert_eq!(
            c.layout.children(parent_layout).len(),
            expected.len(),
            "mode={mode}: layout children count mismatch"
        );
        for (&l, &id) in c.layout.children(parent_layout).iter().zip(&expected) {
            let k = c.key(id).unwrap();
            assert_eq!(c.nodes[k as usize].layout, Some(l));
        }

        // Detach half the surviving children and immediately release the parent
        // without an intervening flush to verify `Core::release` and
        // `LayoutTree::remove` safely skip already-detached slots.
        for &id in &expected[..expected.len() / 2] {
            c.apply(Op::Remove {
                parent: 2,
                child: id,
            })
            .unwrap();
            c.apply(Op::Release { id }).unwrap();
        }
        c.apply(Op::Remove {
            parent: ROOT_ID,
            child: 2,
        })
        .unwrap();
        c.apply(Op::Release { id: 2 }).unwrap();
        c.commit();
        c.layout.assert_aligned_invariants();
    }
}

/// `cargo test --release -p nsh-core --lib core::tests::bench_tree_hot_paths -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_tree_hot_paths() {
    use std::time::Instant;

    eprintln!("struct sizes: Node={}B", std::mem::size_of::<Node>());

    fn bench_us<S>(
        label: &str,
        rounds: usize,
        mut setup: impl FnMut() -> S,
        mut run: impl FnMut(&mut S),
    ) {
        // Warmup once
        {
            let mut s = setup();
            run(&mut s);
        }
        let mut samples = Vec::with_capacity(rounds);
        for _ in 0..rounds {
            let mut s = setup();
            let start = Instant::now();
            run(&mut s);
            samples.push(start.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        let median = samples[samples.len() / 2];
        let min = samples[0];
        eprintln!(
            "{label:<46} median={median:>11.1} us  min={min:>11.1} us  (n={})",
            samples.len()
        );
    }

    let build_parent_with_children = |n: u32| -> Core<FakeEngine> {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ];
        for i in 0..n {
            let id = 10 + i;
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            });
        }
        apply(&mut c, ops);
        c.commit();
        c
    };

    // 1. Append rank-0 children into a container with one zIndex != 0 sibling.
    for &n in &[2_000u32, 10_000] {
        bench_us(
            &format!("native_before/append_with_z_sibling/{n}"),
            5,
            || {
                let mut c = core();
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 2,
                            tag: Tag::View,
                        },
                        Op::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                        Op::Create {
                            id: 3,
                            tag: Tag::View,
                        },
                        style_op(3, &[("zIndex", StyleValue::Number(10.0))]),
                        Op::Insert {
                            parent: 2,
                            child: 3,
                            before: None,
                        },
                    ],
                );
                c.commit();
                c
            },
            |c| {
                for i in 0..n {
                    let id = 10 + i;
                    c.apply(Op::Create { id, tag: Tag::View }).unwrap();
                    c.apply(Op::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    })
                    .unwrap();
                }
                c.commit();
            },
        );

        // 2. Append after a ranked child was removed (sticky ranked_children degradation).
        bench_us(
            &format!("native_before/append_after_z_removed/{n}"),
            5,
            || {
                let mut c = core();
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 2,
                            tag: Tag::View,
                        },
                        Op::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                        Op::Create {
                            id: 3,
                            tag: Tag::View,
                        },
                        style_op(3, &[("zIndex", StyleValue::Number(10.0))]),
                        Op::Insert {
                            parent: 2,
                            child: 3,
                            before: None,
                        },
                    ],
                );
                c.commit();
                apply(
                    &mut c,
                    vec![
                        Op::Remove {
                            parent: 2,
                            child: 3,
                        },
                        Op::Release { id: 3 },
                    ],
                );
                c.commit();
                c
            },
            |c| {
                for i in 0..n {
                    let id = 10 + i;
                    c.apply(Op::Create { id, tag: Tag::View }).unwrap();
                    c.apply(Op::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    })
                    .unwrap();
                }
                c.commit();
            },
        );
    }

    // 3. make_culled across N culled rows (turning content culling off).
    for &n in &[2_000u32, 10_000] {
        bench_us(
            &format!("make_culled/uncull_all/{n}"),
            5,
            || culled_rows(n, 20.0),
            |c| {
                c.set_content_culling(false);
                c.commit();
            },
        );
    }

    // 4. Core::retag on N sibling View hosts -> Text in one container (live + culled).
    for &n in &[2_000u32, 10_000] {
        bench_us(
            &format!("retag/live_siblings_to_text/{n}"),
            5,
            || {
                let mut c = core();
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 2,
                            tag: Tag::View,
                        },
                        Op::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                    ],
                );
                c.commit();
                for i in 0..n {
                    let id = 10 + i;
                    c.apply(Op::Create { id, tag: Tag::View }).unwrap();
                    c.apply(Op::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    })
                    .unwrap();
                }
                c
            },
            |c| {
                for i in 0..n {
                    assert!(c.retag(10 + i, Tag::Text));
                }
                c.end_retags();
            },
        );

        bench_us(
            &format!("retag/culled_siblings_to_text/{n}"),
            5,
            || {
                let mut c = core();
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 2,
                            tag: Tag::Scroll,
                        },
                        style_op(2, &[("height", StyleValue::Number(100.0))]),
                        Op::Insert {
                            parent: ROOT_ID,
                            child: 2,
                            before: None,
                        },
                        Op::Create {
                            id: 4,
                            tag: Tag::View,
                        },
                        Op::Insert {
                            parent: 2,
                            child: 4,
                            before: None,
                        },
                    ],
                );
                c.commit();
                for i in 0..n {
                    let id = 10 + i;
                    c.apply(Op::Create { id, tag: Tag::View }).unwrap();
                    c.apply(Op::Insert {
                        parent: 4,
                        child: id,
                        before: None,
                    })
                    .unwrap();
                }
                c
            },
            |c| {
                for i in 0..n {
                    assert!(c.retag(10 + i, Tag::Text));
                }
                c.end_retags();
            },
        );
    }

    // 5. Bulk unmount: forward, reverse, and shuffled Op::Remove + Op::Release.
    for &n in &[2_000u32, 10_000] {
        bench_us(
            &format!("bulk_unmount/forward/{n}"),
            5,
            || build_parent_with_children(n),
            |c| {
                for i in 0..n {
                    let id = 10 + i;
                    c.apply(Op::Remove {
                        parent: 2,
                        child: id,
                    })
                    .unwrap();
                    c.apply(Op::Release { id }).unwrap();
                }
                c.commit();
            },
        );

        bench_us(
            &format!("bulk_unmount/reverse/{n}"),
            5,
            || build_parent_with_children(n),
            |c| {
                for i in (0..n).rev() {
                    let id = 10 + i;
                    c.apply(Op::Remove {
                        parent: 2,
                        child: id,
                    })
                    .unwrap();
                    c.apply(Op::Release { id }).unwrap();
                }
                c.commit();
            },
        );

        let mut order: Vec<u32> = (0..n).collect();
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for i in (1..order.len()).rev() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let j = (state as usize) % (i + 1);
            order.swap(i, j);
        }
        bench_us(
            &format!("bulk_unmount/shuffled/{n}"),
            5,
            || build_parent_with_children(n),
            |c| {
                for &i in &order {
                    let id = 10 + i;
                    c.apply(Op::Remove {
                        parent: 2,
                        child: id,
                    })
                    .unwrap();
                    c.apply(Op::Release { id }).unwrap();
                }
                c.commit();
            },
        );
    }
}

/// Mounting positional rows inside a `space-y-*` parent and streaming tail
/// appends stay linear/O(1) and resolve identical styles to a full restyle.
#[test]
fn space_y_with_positional_children_stays_linear_and_matches_full_restyle() {
    let classes = "first:pt-0 last:pb-0 odd:bg-neutral-100 even:bg-white";
    let mount_work = |n: u32| {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "space-y-2"),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ];
        for i in 0..n {
            let id = 10 + i;
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(class_op(id, classes));
            ops.push(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            });
        }
        c.components.position_work.set(0);
        apply(&mut c, ops);
        c.commit();
        let work = c.components.position_work.get();
        (c, work)
    };

    let (_, few_mount) = mount_work(200);
    let (mut c, many_mount) = mount_work(800);
    assert!(
        many_mount <= few_mount * 5,
        "batch mount position_work grew superlinearly: {few_mount} (200) vs {many_mount} (800)"
    );

    // Streaming single-row tail appends touch O(1) siblings per commit.
    c.components.position_work.set(0);
    for i in 0..20u32 {
        let id = 1000 + i;
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::View },
                class_op(id, classes),
                Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                },
            ],
        );
        c.commit();
    }
    let stream_work = c.components.position_work.get();
    assert!(
        stream_work <= 100,
        "20 tail appends on 800 rows should be O(1) each, got {stream_work}"
    );

    // Verify every child's spaced flag & position_used matches exact ground truth.
    let parent = c.key(2).unwrap();
    let children = c.nodes[parent as usize].children.clone();
    let count = children.len();
    for (i, &k) in children.iter().enumerate() {
        let expected_spaced = i + 1 < count;
        assert_eq!(c.nodes[k as usize].spaced(), expected_spaced, "child {i}");
        let expected_bits = Core::<FakeEngine>::position_at(i, count);
        assert_eq!(
            c.nodes[k as usize].position_used, expected_bits,
            "child {i}"
        );
    }

    // Moving a spaced child into a non-spaced parent clears its spacing margin.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 10,
                before: None,
            },
        ],
    );
    c.commit();
    assert!(!c.nodes[c.key(10).unwrap() as usize].spaced());
}

#[test]
fn a_long_view_with_an_overlay_goes_with_a_child_released_before_it() {
    let mut c = core();
    let mut rows: Vec<(NodeId, NodeId, &str)> = vec![(2, ROOT_ID, "")];
    rows.extend((0..40).map(|i| (100 + i, 2, "")));
    views(&mut c, &rows);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 300,
                tag: Tag::Overlay,
            },
            Op::Insert {
                parent: 120,
                child: 300,
                before: None,
            },
        ],
    );
    views(&mut c, &[(302, 300, "")]);
    c.commit().unwrap();
    // A middle row released, then the view holding them all.
    apply(&mut c, vec![Op::Release { id: 105 }, Op::Release { id: 2 }]);
    c.commit();
    assert!(c.key(2).is_err());
}

#[test]
fn a_long_view_goes_with_an_overlay_in_the_child_released_before_it() {
    // The released row held an overlay itself, and another row does.
    let mut c = core();
    long_view_with_overlays(&mut c, &[105, 120]);
    apply(&mut c, vec![Op::Release { id: 105 }, Op::Release { id: 2 }]);
    c.commit();
    assert!(c.key(2).is_err());
}

#[test]
fn a_long_view_goes_with_an_overlay_in_a_child_removed_before_it() {
    // Removed, not released: its entry names a live node no longer in 2.
    let mut c = core();
    long_view_with_overlays(&mut c, &[105, 120]);
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 105,
            },
            Op::Release { id: 2 },
        ],
    );
    c.commit();
    // The removed row, overlay and all, can be placed again.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 105,
            before: None,
        }],
    );
    c.commit();
    assert_eq!(c.nodes[c.key(105).unwrap() as usize].parent, c.root);
}

#[test]
fn a_view_goes_with_an_overlay_below_a_long_view_a_child_was_released_from() {
    // The stale entry is in a view inside the one released.
    let mut c = core();
    let mut rows: Vec<(NodeId, NodeId, &str)> = vec![(2, ROOT_ID, ""), (3, 2, "")];
    rows.extend((0..40).map(|i| (100 + i, 3, "")));
    views(&mut c, &rows);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 300,
                tag: Tag::Overlay,
            },
            Op::Insert {
                parent: 120,
                child: 300,
                before: None,
            },
        ],
    );
    views(&mut c, &[(302, 300, "")]);
    c.commit().unwrap();
    apply(&mut c, vec![Op::Release { id: 105 }, Op::Release { id: 2 }]);
    c.commit();
    assert!(c.key(2).is_err());
}

#[test]
fn a_shared_element_leaves_with_a_long_list_a_child_was_released_from() {
    // Where it showed is noted with its subtree, which lists the released
    // row until it is flushed.
    let mut c = core();
    shared_scene(&mut c);
    let rows: Vec<(NodeId, NodeId, &str)> = (0..40).map(|i| (100 + i, 8, "")).collect();
    views(&mut c, &rows);
    c.commit().unwrap();
    apply(
        &mut c,
        vec![
            Op::Release { id: 105 },
            Op::Remove {
                parent: 4,
                child: 8,
            },
        ],
    );
    c.commit();
    // It is placed again with the rows left.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 6,
            child: 8,
            before: None,
        }],
    );
    c.commit();
    assert_eq!(c.nodes[c.key(8).unwrap() as usize].children.len(), 39);
}

#[test]
fn shared_element_negative_nan_and_normal_delays_schedule_their_settling() {
    for ms in [f32::NAN, -50.0, 0.0, 20.0] {
        let (mut c, batch) = shared_move_with_delay(ms);
        assert!(
            animated_frames(&batch).iter().any(|(id, _)| *id == 10),
            "ms={ms}"
        );
        c.run_component_tasks();
        assert!(c.next_task_timer().is_some(), "ms={ms}");
    }
}

#[test]
fn shared_element_infinite_delay_does_not_panic() {
    let (_c, batch) = shared_move_with_delay(f32::INFINITY);
    assert!(animated_frames(&batch).iter().any(|(id, _)| *id == 10));
}

#[test]
fn shared_element_duration_overflowing_delay_does_not_panic() {
    let (_c, batch) = shared_move_with_delay(3.4e38);
    assert!(animated_frames(&batch).iter().any(|(id, _)| *id == 10));
}

#[test]
fn shared_element_instant_overflowing_delay_does_not_panic() {
    let (_c, batch) = shared_move_with_delay(1e22);
    assert!(animated_frames(&batch).iter().any(|(id, _)| *id == 10));
}

#[test]
fn parent_viewport_list_waits_for_binds_before_reporting_content_size() {
    let mut c = core();
    let mut next_id = 20u32;
    let mut cells = Vec::new();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::SetStyle {
                id: 2,
                style: style(&[
                    ("width", StyleValue::Number(300.0)),
                    ("height", StyleValue::Number(200.0)),
                ]),
                patch: Default::default(),
            },
            Op::Listen {
                id: 2,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::Create {
                id: 3,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 3,
                prop: Prop::EstimatedItemSize(px(80.0)),
            },
            Op::Listen {
                id: 3,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::Splice(0, 0, 2),
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let sizes_for = |c: &mut Core<FakeEngine>| {
        let mut out: Vec<(NodeId, f64)> = Vec::new();
        for (id, kind, p) in js_events(c) {
            if kind == EventKind::ContentSizeChange
                && let EventPayload::Map(fields) = p
                && let Some((_, PayloadValue::Number(h))) =
                    fields.iter().find(|(k, _)| *k == "height")
            {
                out.push((id, *h));
            }
        }
        out
    };

    // Round 1 defers the parent-viewport list while binds are pending so it
    // does not report the transient 160 pt estimate.
    c.commit().unwrap();
    assert!(sizes_for(&mut c).is_empty());

    assert_eq!(
        render_list_binds(&mut c, &mut next_id, &mut cells, 35.0, usize::MAX),
        2
    );
    c.commit().unwrap();
    // Only the `<List>` reports `ContentSizeChange`; `<Scroll>` does not.
    assert_eq!(sizes_for(&mut c), vec![(3, 70.0)]);
}

#[test]
fn nested_parent_viewport_list_defers_outer_list_content_size_change() {
    let mut c = core();
    let mut next_id = 100u32;
    let mut inner_cells = Vec::new();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            Op::SetStyle {
                id: 2,
                style: style(&[
                    ("width", StyleValue::Number(300.0)),
                    ("height", StyleValue::Number(400.0)),
                ]),
                patch: Default::default(),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(80.0)),
            },
            Op::Listen {
                id: 2,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Splice(0, 0, 1),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let sizes_for = |c: &mut Core<FakeEngine>| {
        let mut out: Vec<(NodeId, f64)> = Vec::new();
        for (id, kind, p) in js_events(c) {
            if kind == EventKind::ContentSizeChange
                && let EventPayload::Map(fields) = p
                && let Some((_, PayloadValue::Number(h))) =
                    fields.iter().find(|(k, _)| *k == "height")
            {
                out.push((id, *h));
            }
        }
        out
    };

    // Round 1: outer list has its own bind pending.
    c.commit().unwrap();
    assert!(sizes_for(&mut c).is_empty());
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    assert_eq!(binds.len(), 1);
    assert_eq!(binds[0].list, 2);

    // Round 2: bind outer cell 50 containing a nested `viewport="parent"` list
    // with 2 rows (estimated 80 pt each = 160 pt transient spacer).
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 50,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: 50,
                prop: Prop::Slot(CellSlot::Item(0)),
            },
            Op::Insert {
                parent: 2,
                child: 50,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::ListViewport(crate::ListViewport::Parent),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::EstimatedItemSize(px(80.0)),
            },
            Op::Listen {
                id: 4,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Splice(0, 0, 2),
            },
            Op::Insert {
                parent: 50,
                child: 4,
                before: None,
            },
            Op::SetProp {
                id: 50,
                prop: Prop::CellIndex(0),
            },
        ],
    );
    // Inner list still has immediate binds pending: neither outer nor inner
    // may leak the transient 160 pt estimate.
    c.commit().unwrap();
    assert!(sizes_for(&mut c).is_empty());

    // Round 3: bind the two 35 pt inner rows -> both lists settle on 70 pt.
    assert_eq!(
        render_list_binds(&mut c, &mut next_id, &mut inner_cells, 35.0, usize::MAX),
        2
    );
    c.commit().unwrap();
    let reported = sizes_for(&mut c);
    assert!(reported.contains(&(4, 70.0)), "{reported:?}");
    assert!(reported.contains(&(2, 70.0)), "{reported:?}");
}

#[test]
fn disabled_views_unmount_on_aux_click_and_rust_elements_receive_aux_clicks() {
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[]);
    add(&mut c, 4, Tag::View, 2, &[]);
    apply(
        &mut c,
        vec![
            Op::Listen {
                id: 2,
                event: EventKind::AuxClick,
                enabled: true,
            },
            Op::Listen {
                id: 4,
                event: EventKind::AuxClick,
                enabled: true,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Native(crate::NativeProp::Disabled(true)),
            },
        ],
    );
    let batch = c.commit().unwrap();
    let mounted = |target: NodeId| {
        batch
            .items
            .iter()
            .rev()
            .find_map(|item| match item {
                MountItem::Events { id, events } if *id == target => Some(*events),
                _ => None,
            })
            .unwrap_or_default()
    };
    assert!(
        mounted(2).contains(EventKind::AuxClick),
        "enabled ancestor keeps onAuxClick mounted"
    );
    assert!(
        !mounted(4).contains(EventKind::AuxClick),
        "disabled child does not mount onAuxClick"
    );

    apply(
        &mut c,
        vec![Op::SetProp {
            id: 4,
            prop: Prop::Native(crate::NativeProp::Disabled(false)),
        }],
    );
    let batch = c.commit().unwrap();
    let reenabled = batch
        .items
        .iter()
        .rev()
        .find_map(|item| match item {
            MountItem::Events { id: 4, events } => Some(*events),
            _ => None,
        })
        .expect("re-enabled events remounted");
    assert!(reenabled.contains(EventKind::AuxClick));

    {
        use crate::prelude::*;

        #[component]
        fn AuxProbe() -> impl IntoElement {
            let log = signal(String::new());
            view()
                .on_aux_click(move |e: &AuxClickEvent| {
                    log.update(|s| {
                        if !s.is_empty() {
                            s.push(';');
                        }
                        s.push_str(&format!(
                            "{:?}:{},{}",
                            e.button, e.position.x.0, e.position.y.0
                        ));
                    });
                })
                .child(text(move || log.get()))
        }
        let mut rc = core();
        rc.mount_root(&crate::element::Root::of::<AuxProbe>());
        let batch = rc.commit().unwrap();
        let target = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Events { id, events } if events.contains(EventKind::AuxClick) => {
                    Some(*id)
                }
                _ => None,
            })
            .expect("Rust on_aux_click mounted");
        let middle = AuxClickEvent::new(
            point(px(12.0), px(18.0)),
            point(px(32.0), px(48.0)),
            Default::default(),
            AuxClickButton::Middle,
        );
        let other = AuxClickEvent::new(
            point(px(5.0), px(9.0)),
            point(px(15.0), px(29.0)),
            Default::default(),
            AuxClickButton::Other(6),
        );
        assert!(rc.component_event(target, EventKind::AuxClick, &EventPayload::AuxClick(middle)));
        assert!(rc.component_event(target, EventKind::AuxClick, &EventPayload::AuxClick(other)));
        let delivered = rc.commit().unwrap();
        assert!(
            delivered.items.iter().any(|item| matches!(
                item,
                MountItem::Text { text, .. } if text.text == "Middle:12,18;Other(6):5,9"
            )),
            "{:?}",
            delivered.items
        );

        // An AuxClick tagged with a press target that was removed before the
        // AuxClick sequence started (e.g. inside onMouseUp) is dropped for
        // every listener in that sequence, including live ancestors.
        let cancelled = AuxClickEvent::new(
            point(px(1.0), px(2.0)),
            point(px(1.0), px(2.0)),
            Default::default(),
            AuxClickButton::Right,
        )
        .with_press_target(999_001, 777_777);
        assert!(rc.component_event(
            target,
            EventKind::AuxClick,
            &EventPayload::AuxClick(cancelled)
        ));
        assert!(rc.commit().is_none());
    }
}
