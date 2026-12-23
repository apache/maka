use super::*;

#[test]
fn flex_text_in_a_row_shrinks_and_wraps() {
    // Yoga has no automatic minimum size: `flex: 1` text takes the space
    // left in the row and wraps, however long its natural width.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("flexDirection", StyleValue::Str("row"))]),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("width", StyleValue::Number(120.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            style_op(4, &[("flex", StyleValue::Number(1.0))]),
            Op::CreateText {
                id: 5,
                text: "x".repeat(50),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // 400pt of text in 200pt: two lines.
    assert_eq!(frame_of(&batch, 4), Some(rect(120.0, 0.0, 200.0, 32.0)));
}

#[test]
fn a_changed_decoration_is_laid_out_again_not_taken_from_the_layout_kept_before_it() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    apply(&mut c, boxed_text(10, "Open"));
    let first = layout_of(&c.commit().unwrap(), 10).expect("mounted");
    assert_eq!(c.text_engine.layouts.get(), 1);
    let with = |line| {
        styled_boxed_text(10, "Open", &[decoration(line)])
            .pop()
            .unwrap()
    };
    apply(&mut c, vec![with("underline")]);
    let underlined = layout_of(&c.commit().unwrap(), 10).expect("mounted");
    assert_eq!(c.text_engine.layouts.get(), 2, "laid out with the line");
    assert!(!Arc::ptr_eq(&underlined.0, &first.0));
    // And back: the plain text does not take the underlined layout (both
    // variants share a key, so the plain one is laid out again).
    apply(&mut c, vec![with("none")]);
    let back = layout_of(&c.commit().unwrap(), 10).expect("mounted");
    assert!(!Arc::ptr_eq(&back.0, &underlined.0));
}

/// A wrapping text with an assigned height or `maxHeight` (including bordered
/// boxes) keeps its laid-out box as its vertical scroll extent instead of
/// reporting the clipped lines below it.
#[test]
fn fixed_height_wrapped_text_does_not_inflate_vertical_scroll() {
    use StyleValue::Number;
    for (container, text_class, expected_height) in [
        ("flex-col", "", 40.0),
        ("flex-col", "h-[20px]", 20.0),
        ("flex-col", "h-[24px] border-2", 24.0),
        ("flex-col h-[20px]", "max-h-[20px]", 20.0),
        ("grid grid-cols-1", "h-[20px]", 20.0),
        ("grid grid-cols-1", "h-[24px] border-2", 24.0),
        ("grid grid-cols-1", "max-h-[20px]", 20.0),
        ("grid grid-cols-1", "max-h-[24px] border-2", 24.0),
        ("block", "h-[20px]", 20.0),
        ("block", "h-[24px] border-2", 24.0),
        ("block", "max-h-[20px]", 20.0),
        ("block", "max-h-[24px] border-2", 24.0),
    ] {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(240.0, 100.0));
        c.set_tokens(crate::element::tokens::sample());
        add(
            &mut c,
            2,
            Tag::Scroll,
            ROOT_ID,
            &[("width", Number(240.0)), ("height", Number(20.0))],
        );
        add(&mut c, 3, Tag::View, 2, &[("width", Number(240.0))]);
        c.apply(class_op(3, container)).unwrap();
        let font = [
            ("fontSize", Number(10.0 / 0.55)),
            ("lineHeight", Number(20.0)),
        ];
        add(&mut c, 4, Tag::Text, 3, &font);
        if !text_class.is_empty() {
            c.apply(class_op(4, text_class)).unwrap();
        }
        c.apply(Op::CreateText {
            id: 5,
            text: "long_identifier_in_a_narrow_column".into(),
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: 4,
            child: 5,
            before: None,
        })
        .unwrap();
        let batch = c.commit().unwrap();
        let content = scroll_content_size(&batch, 2).unwrap();
        assert_eq!(
            frame_of(&batch, 4).unwrap().size,
            size_pt(240.0, expected_height),
            "{container} {text_class}"
        );
        assert_eq!(content.width, px(240.0), "{container} {text_class}");
        assert_eq!(
            content.height,
            px(expected_height),
            "{container} {text_class}"
        );
    }
}

/// Toggling `whitespace-nowrap` on a text with both fixed width and fixed
/// height must still update the enclosing scroll view's horizontal extent
/// rather than skipping layout via `sized_by_style`.
#[test]
fn fixed_size_text_updates_scroll_extent_when_nowrap_toggles() {
    use StyleValue::Number;
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(240.0, 100.0));
    c.set_tokens(crate::element::tokens::sample());
    add(
        &mut c,
        2,
        Tag::Scroll,
        ROOT_ID,
        &[("width", Number(240.0)), ("height", Number(80.0))],
    );
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Horizontal(true),
    })
    .unwrap();
    add(&mut c, 3, Tag::View, 2, &[("width", Number(240.0))]);
    c.apply(class_op(3, "flex-col")).unwrap();
    add(
        &mut c,
        4,
        Tag::Text,
        3,
        &[
            ("width", Number(240.0)),
            ("height", Number(20.0)),
            ("fontSize", Number(10.0 / 0.55)),
            ("lineHeight", Number(20.0)),
        ],
    );
    c.apply(Op::CreateText {
        id: 5,
        text: "long_identifier_in_a_narrow_column".into(),
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: 4,
        child: 5,
        before: None,
    })
    .unwrap();

    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2).unwrap().width, px(240.0));

    c.apply(class_op(4, "whitespace-nowrap")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2).unwrap().width, px(340.0));

    c.apply(class_op(4, "whitespace-normal")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(scroll_content_size(&batch, 2).unwrap().width, px(240.0));
}

/// The same with the list in a box of a fixed width (in a horizontal
/// scroll view): hidden, it keeps its width, so its clean cells are not
/// laid out again when it shows. Hiding gave the views in them empty
/// frames, and placing the cells again gives them back: in the cells made,
/// and in those still waiting to be made (`pace.rs`) when the tab hid.
#[test]
fn a_fixed_width_list_in_a_page_of_a_hidden_stack_gives_its_rows_their_frames_back() {
    let mut c = core();
    let tab = |display: &'static str| {
        style_op(
            3,
            &[
                ("flex", StyleValue::Number(1.0)),
                ("display", StyleValue::Str(display)),
            ],
        )
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let flex = |id| style_op(id, &[("flex", StyleValue::Number(1.0))]);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            tab("flex"),
            Op::Create {
                id: 4,
                tag: Tag::Stack,
            },
            flex(4),
            Op::Create {
                id: 5,
                tag: Tag::Screen,
            },
            Op::Create {
                id: 7,
                tag: Tag::Scroll,
            },
            flex(7),
            Op::SetProp {
                id: 7,
                prop: Prop::Horizontal(true),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("height", StyleValue::Str("100%")),
                    ("width", StyleValue::Number(300.0)),
                ],
            ),
            insert(7, 6),
            insert(5, 7),
            insert(4, 5),
            insert(3, 4),
            insert(ROOT_ID, 3),
        ],
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(10.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
        ],
    );
    apply(&mut c, vec![flex(2), insert(6, 2)]);
    c.commit();
    // More rows than a turn makes: the cells out of sight wait.
    let mut binds = Vec::new();
    c.take_list_binds(&mut binds);
    c.take_paced_list_binds(usize::MAX, &mut binds);
    let (mut ops, mut cells, mut views) = (Vec::new(), Vec::new(), Vec::new());
    for (slot, index) in binds.iter().flat_map(|b| b.binds.iter().copied()) {
        let cell = 100 + slot * 100;
        ops.extend([
            Op::Create {
                id: cell,
                tag: Tag::Cell,
            },
            Op::SetProp {
                id: cell,
                prop: Prop::Slot(CellSlot::Item(slot)),
            },
            insert(2, cell),
            style_op(cell, &[("height", StyleValue::Number(10.0))]),
        ]);
        for v in 1..=2 {
            ops.extend(child_view(cell + v, cell, 5.0, &[]));
            views.push(cell + v);
        }
        ops.push(Op::SetProp {
            id: cell,
            prop: Prop::CellIndex(index),
        });
        cells.push(cell);
    }
    apply(&mut c, ops);
    c.commit();
    fn node(c: &Core<FakeEngine>, id: NodeId) -> &Node {
        &c.nodes[c.key(id).unwrap() as usize]
    }
    assert!(
        cells.iter().any(|&cell| !node(&c, cell).created),
        "a cell out of sight waits"
    );

    // Hidden and shown in turns between display frames
    // (`Core::hold_paced_mounts`), with cells waiting as hiding begins.
    for display in ["none", "flex"] {
        c.begin_mount_turn();
        c.hold_paced_mounts();
        apply(&mut c, vec![tab(display)]);
        c.commit();
    }
    for _ in 0..200 {
        if !c.has_paced_mounts() {
            break;
        }
        c.begin_mount_turn();
        c.commit();
    }
    assert!(!c.has_paced_mounts());
    for &view in &views {
        assert!(node(&c, view).created, "view {view} made");
        assert_eq!(
            node(&c, view).frame.size,
            size_pt(300.0, 5.0),
            "view {view}"
        );
    }
}

#[test]
fn an_inputs_width_does_not_come_from_its_text() {
    for flex in [false, true] {
        let mut c = hugged_input(&[], flex);
        // Twenty digits at 8pt, whatever it holds.
        let batch = c.commit().unwrap();
        assert_eq!(frame_of(&batch, 2).map(|f| f.size.width.0), Some(160.0));
        c.input_changed(2, "x", 1);
        // Typing does not move it, if its frame is sent at all.
        let width = |batch: Option<MountBatch>| {
            batch
                .and_then(|b| frame_of(&b, 3))
                .map_or(160.0, |f| f.size.width.0)
        };
        assert_eq!(width(c.commit()), 160.0);
        c.input_changed(2, &"x".repeat(30), 2);
        assert_eq!(width(c.commit()), 160.0);
    }
    // A multiline one wraps at that width: 30
    // characters at 8pt in 160pt is two lines.
    let mut c = hugged_input(&[], false);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(true),
    })
    .unwrap();
    c.commit();
    c.input_changed(2, &"x".repeat(30), 1);
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 2).map(|f| (f.size.width.0, f.size.height.0)),
        Some((160.0, 32.0))
    );
    // A width of its own stays.
    let batch = hugged_input(&[("width", StyleValue::Number(90.0))], false)
        .commit()
        .unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.width.0), Some(90.0));
}

#[test]
fn multiline_inputs_stop_at_their_max_height_and_so_do_their_parents() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("width", StyleValue::Number(200.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 4,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Multiline(true),
            },
            style_op(
                2,
                &[
                    ("padding", StyleValue::Number(6.0)),
                    ("maxHeight", StyleValue::Number(100.0)),
                ],
            ),
            Op::Insert {
                parent: 3,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let height = |batch: &MountBatch, id| frame_of(batch, id).map(|f| f.size.height.0);
    // Two lines: under the maximum, the parent around it as tall.
    c.input_changed(2, &"x".repeat(30), 1);
    let batch = c.commit().unwrap();
    assert_eq!(
        (height(&batch, 2), height(&batch, 3)),
        (Some(44.0), Some(44.0))
    );
    // Far more than fits: the input stops at its maximum (its text scrolls
    // in it), and so does the column around it, sized from its content.
    c.input_changed(2, &"x".repeat(1000), 2);
    let batch = c.commit().unwrap();
    assert_eq!(
        (height(&batch, 2), height(&batch, 3)),
        (Some(100.0), Some(100.0))
    );
    let content = batch.items.iter().rev().find_map(|i| match i {
        MountItem::InputContent { id: 2, content } => Some(content.size.height.0),
        _ => None,
    });
    assert_eq!(content, Some(88.0));
}

/// An input scrolls its own text: text taller than a fixed height stays in
/// it and must not grow the content size of a scroll view around it, or
/// that scroll view scrolls on into a blank below its last child.
#[test]
fn a_fixed_height_inputs_text_does_not_grow_the_scroll_content_around_it() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::Scroll,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(200.0)),
                    ("height", StyleValue::Number(150.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 4,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Multiline(true),
            },
            style_op(2, &[("height", StyleValue::Number(100.0))]),
            Op::Insert {
                parent: 3,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    // Far more text than its 100pt show.
    c.input_changed(2, &"x".repeat(1000), 1);
    // Nothing of the layout may change at all: no batch is as good as one
    // without these items.
    let batch = c.commit();
    let items = batch.as_ref().map_or(&[][..], |b| &b.items[..]);
    // It keeps its height (its frame unchanged, if sent at all).
    let frame = items.iter().rev().find_map(|i| match i {
        MountItem::Frame { id: 2, frame } => Some(frame.size.height.0),
        _ => None,
    });
    assert!(frame.is_none_or(|h| h == 100.0), "input height {frame:?}");
    let content = items.iter().rev().find_map(|i| match i {
        MountItem::ScrollContent { id: 4, size } => Some(size.height.0),
        _ => None,
    });
    // The scroll view's content is its child's 100pt, or unchanged (not sent).
    assert!(
        content.is_none_or(|h| h == 150.0),
        "scroll content height {content:?}"
    );
}

#[test]
fn multiline_inputs_measure_long_runs_in_pieces() {
    let mut c = input_core();
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(true),
    })
    .unwrap();
    c.commit();
    let key = c.key(2).unwrap();
    let measured = |c: &Core<FakeEngine>, content: &str| c.input_text(key, content, false).text;
    // A run without white space as long as minified JSON or Base64 is
    // measured with a line break after every 1024 characters (platform
    // line breakers take quadratic time on one long run)...
    let run = "é".repeat(2500);
    let pieces: Vec<String> = measured(&c, &run).split('\n').map(String::from).collect();
    assert_eq!(
        pieces,
        ["é".repeat(1024), "é".repeat(1024), "é".repeat(452)]
    );
    // ... counted from the last white space, never ending the text with one.
    let words = format!("{} {}", "a".repeat(1500), "b".repeat(1024));
    assert_eq!(
        measured(&c, &words),
        format!(
            "{}\n{} {}",
            "a".repeat(1024),
            "a".repeat(476),
            "b".repeat(1024)
        )
    );
    // Existing breaks are not duplicated, and non-breaking spaces do not
    // let a long unbreakable run evade the limit.
    let ending = format!("{}\n", "a".repeat(1024));
    assert_eq!(measured(&c, &ending), format!("{ending}\u{200b}"));
    let nbsp = "a\u{a0}".repeat(1200);
    assert!(measured(&c, &nbsp).contains('\n'));
    let cjk = "漢".repeat(2500);
    assert_eq!(measured(&c, &cjk), cjk);
    // Text without such runs, and a single line, measure as they are.
    let prose = "lorem ipsum ".repeat(500);
    assert_eq!(measured(&c, &prose), prose);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(false),
    })
    .unwrap();
    assert_eq!(measured(&c, &run), run);
    // The input itself keeps its value.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(true),
    })
    .unwrap();
    c.input_changed(2, &run, 1);
    c.commit();
    assert_eq!(
        c.nodes[key as usize]
            .input
            .as_ref()
            .map(|i| i.value.as_str()),
        Some(run.as_str())
    );
}

#[test]
fn layout_events_carry_frames_and_late_listeners_get_one() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("height", StyleValue::Number(40.0))]),
            Op::Listen {
                id: 2,
                event: EventKind::Layout,
                enabled: true,
            },
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let events = js_events(&mut c);
    assert_eq!(
        events,
        vec![(
            2,
            EventKind::Layout,
            EventPayload::Layout(rect(0.0, 0.0, 320.0, 40.0))
        )]
    );
    // Unchanged frames report nothing; a listener added later learns the
    // current frame.
    apply(
        &mut c,
        vec![
            Op::Listen {
                id: 2,
                event: EventKind::Layout,
                enabled: false,
            },
            Op::Listen {
                id: 2,
                event: EventKind::Layout,
                enabled: true,
            },
        ],
    );
    c.commit();
    let events = js_events(&mut c);
    assert_eq!(events.len(), 1);
}

#[test]
fn layout_animation_leads_the_batch() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
            Op::Command {
                id: 1,
                command: Command::LayoutAnimation(crate::LayoutAnimation {
                    create: None,
                    update: None,
                    delete: None,
                }),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        matches!(batch.items[0], MountItem::LayoutAnimation(_)),
        "{:?}",
        batch.items
    );
}

#[test]
fn a_layout_animation_on_a_node_animates_the_frames_it_moves() {
    let frames = scoped_layout_commit(false);
    let animated = |id| {
        frames
            .iter()
            .find(|f| f.0 == id)
            .unwrap_or_else(|| panic!("no frame of {id}: {frames:?}"))
            .1
            .is_some()
    };
    assert!(animated(2), "the region grows: {frames:?}");
    assert!(animated(4), "what follows it moves along");
    assert!(animated(6), "and the board after it");
    assert!(
        !animated(8),
        "the board's row changed in the same commit, at once: {frames:?}"
    );
}

/// A header (2) that collapses with a scoped layout animation over a
/// `flex-1` list (4) that gains a row (12) at its top in the same commit:
/// the list grows along with the header, but its rows move because of the
/// new row, so they change at once (#1952).
#[test]
fn a_layout_animation_does_not_carry_into_a_list_that_updates() {
    let mut c = core();
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (2, 1, ("height", StyleValue::Number(100.0))),
        (4, 1, ("flexGrow", StyleValue::Number(1.0))),
        (8, 4, ("height", StyleValue::Number(20.0))),
        (10, 4, ("height", StyleValue::Number(20.0))),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &[style]));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    let spring = crate::LayoutTransition::new(
        crate::LayoutCurve::FittedSpring { damping_ratio: 1.0 },
        265.0,
    );
    apply(
        &mut c,
        vec![
            style_op(2, &[("height", StyleValue::Number(56.0))]),
            Op::Command {
                id: 2,
                command: Command::LayoutAnimation(crate::LayoutAnimation {
                    update: Some(spring),
                    ..Default::default()
                }),
            },
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            style_op(12, &[("height", StyleValue::Number(20.0))]),
            Op::Insert {
                parent: 4,
                child: 12,
                before: Some(8),
            },
        ],
    );
    let batch = c.commit().unwrap();
    let mut current = None;
    let mut frames = Vec::new();
    for item in &batch.items {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::Frame { id, .. } => frames.push((*id, current)),
            _ => {}
        }
    }
    let animated = |id| frames.iter().find(|f| f.0 == id).map(|f| f.1.is_some());
    assert_eq!(animated(2), Some(true), "the header collapses: {frames:?}");
    assert_eq!(
        animated(4),
        Some(true),
        "the list grows with it: {frames:?}"
    );
    for row in [8, 10, 12] {
        assert_ne!(
            animated(row),
            Some(true),
            "row {row} changes at once: {frames:?}"
        );
    }
}

#[test]
fn a_layout_animation_on_the_root_still_animates_every_frame() {
    let frames = scoped_layout_commit(true);
    assert!(
        frames
            .iter()
            .all(|f| f.1 == crate::LayoutAnimation::EASE_IN_EASE_OUT.update),
        "{frames:?}"
    );
}

#[test]
fn a_scoped_layout_animation_closes_before_the_batch_ends() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("height", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: 1,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let spring = crate::LayoutTransition::new(
        crate::LayoutCurve::FittedSpring {
            damping_ratio: 0.85,
        },
        280.0,
    );
    apply(
        &mut c,
        vec![
            style_op(2, &[("height", StyleValue::Number(24.0))]),
            Op::Command {
                id: 2,
                command: Command::LayoutAnimation(crate::LayoutAnimation {
                    update: Some(spring),
                    ..Default::default()
                }),
            },
        ],
    );
    let batch1 = c.commit().unwrap();
    // Simulate a second commit in the same engine mount turn (e.g. recycled
    // list cells placed after a Tabs indicator's follow_transition commit).
    apply(
        &mut c,
        vec![style_op(4, &[("height", StyleValue::Number(36.0))])],
    );
    let batch2 = c.commit().unwrap();
    let mut current = None;
    let mut frames = Vec::new();
    for item in batch1.items.iter().chain(&batch2.items) {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::Frame { id, .. } => frames.push((*id, current)),
            _ => {}
        }
    }
    assert!(
        frames
            .iter()
            .any(|&(id, anim)| id == 2 && anim == Some(spring)),
        "scoped node animates in commit 1: {frames:?}"
    );
    assert_eq!(
        frames
            .iter()
            .rev()
            .find(|&&(id, _)| id == 4)
            .map(|&(_, anim)| anim),
        Some(None),
        "commit 2 frames must not inherit commit 1's scoped layout animation: {frames:?}"
    );
}

#[test]
fn modals_lay_out_at_the_reported_size() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Modal,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("flex", StyleValue::Number(1.0))]),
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
        ],
    );
    let batch = c.commit().unwrap();
    // The viewport until the platform reports the presented size.
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height.0), Some(480.0));
    c.set_root_size(2, size_pt(320.0, 400.0), crate::EdgeInsets::default());
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height.0), Some(400.0));
}

#[test]
fn an_inline_flex_display_is_a_row_unless_a_direction_is_set() {
    // As CSS's `display: flex` and the `flex` class: a row unless a class or
    // the style itself sets a direction; a view that sets no display stays a
    // column.
    let second_x = |classes: &str, style: &[(&str, StyleValue<'_>)]| {
        let mut c = core();
        view_with_classes(&mut c, 2, classes);
        c.apply(style_op(2, style)).unwrap();
        for id in [4, 6] {
            apply(
                &mut c,
                vec![
                    Op::Create { id, tag: Tag::View },
                    style_op(
                        id,
                        &[
                            ("width", StyleValue::Number(10.0)),
                            ("height", StyleValue::Number(10.0)),
                        ],
                    ),
                    Op::Insert {
                        parent: 2,
                        child: id,
                        before: None,
                    },
                ],
            );
        }
        frame_of(&c.commit().unwrap(), 6).unwrap().origin.x.0
    };
    let flex = ("display", StyleValue::Str("flex"));
    let column = ("flexDirection", StyleValue::Str("column"));
    assert_eq!(second_x("", &[flex]), 10.0);
    assert_eq!(second_x("items-start", &[flex]), 10.0);
    assert_eq!(second_x("", &[]), 0.0);
    assert_eq!(second_x("flex-col", &[flex]), 0.0);
    assert_eq!(second_x("", &[column, flex]), 0.0);
    assert_eq!(second_x("", &[flex, column]), 0.0);
    assert_eq!(second_x("flex", &[column]), 0.0);
}

/// Container queries (#4818): `@md:` reads the content width of the
/// nearest `@container`, known after layout; the core resolves the classes
/// again and lays out in the same commit, so no frame shows the old style.
#[test]
fn container_queries_follow_the_container_width() {
    let mut c = core();
    // The container is as wide as the window, less its padding.
    view_with_classes(&mut c, 2, "@container w-full px-4");
    let mut ops = Vec::new();
    for (id, parent, classes) in [
        (3, 2, "p-2 @md:p-8 @max-[300px]:p-1"),
        (5, 2, "@container/side w-[200px]"),
        (6, 5, "p-2 @md:p-8 @[100px]/side:p-4"),
    ] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            class_op(id, classes),
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]);
    }
    for (id, parent) in [(4, 3), (7, 6)] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            style_op(id, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c.set_viewport(size_pt(390.0, 844.0));
    // 390 - 32 = 358 points of content: below `@md` (28rem, 448).
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 8.0);
    // The named container is 200 wide: `@[100px]/side` holds, and `@md`
    // reads it too (the nearest container), so it stays narrow.
    assert_eq!(frame_of(&batch, 7).unwrap().origin.x.0, 16.0);
    // The window widens: the container crosses `@md` in the same commit.
    c.set_viewport(size_pt(1024.0, 768.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 32.0);
    // 320 - 32 = 288 content points: `@max-[300px]` holds.
    c.set_viewport(size_pt(320.0, 768.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 4.0);
}

/// A view inserted into a container laid out in an earlier commit resolves
/// its `@md:` classes against it (they were set while it was detached), and
/// a container whose padding alone changes resolves what is in it again.
#[test]
fn container_queries_follow_inserts_and_padding() {
    let mut c = core();
    view_with_classes(&mut c, 2, "@container w-full");
    c.set_viewport(size_pt(1024.0, 768.0));
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "p-2 @md:p-8"),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("height", StyleValue::Number(5.0))]),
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
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 32.0);
    // 1024 - 600 = 424 content points: below `@md`, same frame.
    apply(&mut c, vec![class_op(2, "@container w-full px-[300px]")]);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 8.0);
}

#[test]
fn fractional_translations_follow_the_size() {
    let mut c = core();
    view_with_classes(&mut c, 2, "w-20 h-10 -translate-x-1/2 translate-y-full");
    let batch = c.commit().unwrap();
    let v = view_style_of(&batch, 2).unwrap();
    let ops = v.transform.ops();
    assert_eq!(
        (ops[0].kind, ops[0].value),
        (crate::TransformKind::TranslateX, -40.0)
    );
    assert_eq!(
        (ops[1].kind, ops[1].value),
        (crate::TransformKind::TranslateY, 40.0)
    );
    c.apply(class_op(2, "w-40 h-10 -translate-x-1/2 translate-y-full"))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().transform.ops()[0].value,
        -80.0
    );
}

#[test]
fn inputs_report_the_size_a_composition_ends_with() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Multiline(true),
            },
            Op::SetStyle {
                id: 2,
                style: style(&[("width", StyleValue::Number(100.0))]),
                patch: Default::default(),
            },
            Op::Listen {
                id: 2,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let heights = |c: &mut Core<FakeEngine>| {
        js_events(c)
            .into_iter()
            .filter(|(id, kind, _)| *id == 2 && *kind == EventKind::ContentSizeChange)
            .map(|(_, _, p)| match p {
                EventPayload::Map(fields) => fields
                    .iter()
                    .find_map(|(k, v)| match (k, v) {
                        (&"height", PayloadValue::Number(h)) => Some(*h),
                        _ => None,
                    })
                    .unwrap(),
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };
    // The way a platform reports a commit: what the composition leaves is
    // shown (measured) before the edit, the composition ends after it.
    let commit = |c: &mut Core<FakeEngine>, text: &str, count: u32| {
        c.input_composing(2, Some(text));
        c.input_changed(2, text, count);
        c.input_composing(2, None);
    };
    c.commit();
    let line = heights(&mut c)[0];
    // A composition wraps to a second line: its size is reported.
    c.input_composing(2, Some(&"x".repeat(20)));
    c.commit();
    let two = heights(&mut c);
    assert_eq!(two.len(), 1);
    assert!(two[0] > line);
    // It commits as text of the same size (here the very same text, which
    // lays out as before): the size is reported once more, now committed.
    commit(&mut c, &"x".repeat(20), 1);
    c.commit();
    assert_eq!(heights(&mut c), two);
    // Then it stands: nothing more.
    c.commit();
    assert!(heights(&mut c).is_empty());
    // A composition that keeps the size reports nothing, nor its end.
    c.input_composing(2, Some(&"x".repeat(22)));
    c.commit();
    commit(&mut c, &"x".repeat(22), 2);
    c.commit();
    assert!(heights(&mut c).is_empty());
    // A composition that wraps, then shrinks back to one line; cancelled,
    // the text left has the size last reported: reported again.
    c.input_changed(2, "", 3);
    c.commit();
    assert_eq!(heights(&mut c), [line]);
    c.input_composing(2, Some(&"x".repeat(20)));
    c.commit();
    c.input_composing(2, Some("xx"));
    c.commit();
    assert_eq!(heights(&mut c).last(), Some(&line));
    c.input_composing(2, None);
    c.commit();
    assert_eq!(heights(&mut c), [line]);
    // A commit to shorter text measures the text committed even when a
    // frame comes between the edit and the composition's end, and is
    // reported once.
    c.input_composing(2, Some(&"x".repeat(20)));
    c.commit();
    assert_eq!(heights(&mut c), two);
    c.input_composing(2, Some("x"));
    c.input_changed(2, "x", 4);
    c.commit();
    assert_eq!(heights(&mut c), [line]);
    c.input_composing(2, None);
    c.commit();
    assert!(heights(&mut c).is_empty());
}

#[test]
fn fixed_size_inputs_report_their_content_size() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Placeholder("A much longer placeholder".into()),
            },
            Op::SetStyle {
                id: 2,
                style: style(&[
                    ("width", StyleValue::Number(200.0)),
                    ("height", StyleValue::Number(40.0)),
                ]),
                patch: Default::default(),
            },
            Op::Listen {
                id: 2,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let sizes = |c: &mut Core<FakeEngine>| {
        js_events(c)
            .into_iter()
            .filter(|(id, kind, _)| *id == 2 && *kind == EventKind::ContentSizeChange)
            .map(|(_, _, p)| p)
            .collect::<Vec<_>>()
    };
    let size = |width: f64, height: f64| {
        vec![EventPayload::Map(vec![
            ("width", PayloadValue::Number(width)),
            ("height", PayloadValue::Number(height)),
        ])]
    };
    let frame = |batch: &MountBatch| {
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Frame { id: 2, .. }))
    };
    // Sized by its placeholder, an empty input reports an empty line (the
    // fake engine gives its zero-width space a width).
    let batch = c.commit().unwrap();
    assert!(frame(&batch));
    assert_eq!(sizes(&mut c), size(8.0, 16.0));
    // Its frame stays as the user types; its text's size is reported.
    for (count, (text, width)) in [("ab", 16.0), ("abc", 24.0)].into_iter().enumerate() {
        c.input_changed(2, text, count as u32 + 1);
        assert!(c.commit().is_none_or(|b| !frame(&b)));
        assert_eq!(sizes(&mut c), size(width, 16.0), "{text:?}");
    }
    // A value that reads as the placeholder: its own size.
    c.input_changed(2, "A much longer placeholder", 3);
    c.commit();
    assert_eq!(sizes(&mut c), size(200.0, 16.0));
    c.input_changed(2, "", 4);
    c.commit();
    assert_eq!(sizes(&mut c), size(8.0, 16.0));
    // Nothing changed: nothing reported, nothing measured or mounted.
    c.input_changed(2, "", 5);
    assert!(c.commit().is_none());
    assert_eq!(sizes(&mut c), Vec::new());
}

#[test]
fn grid_auto_tracks_stretch_unless_aligned() {
    let s = StyleValue::Str;
    let n = StyleValue::Number;
    let grid = [
        ("display", s("grid")),
        ("width", n(300.0)),
        ("height", n(200.0)),
        ("gridTemplateColumns", s("1fr 1fr")),
    ];
    // CSS's `normal`: the auto rows share the container's height.
    let f = grid_frames(&grid, &[&[], &[], &[]]);
    assert_eq!((f[0].origin.y.0, f[0].size.height.0), (0.0, 100.0));
    assert_eq!((f[2].origin.y.0, f[2].size.height.0), (100.0, 100.0));
    let mut normal = grid.to_vec();
    normal.push(("alignContent", s("normal")));
    assert_eq!(grid_frames(&normal, &[&[]])[0].size.height.0, 200.0);
    // Columns too, without a template.
    let f = grid_frames(&grid[..3], &[&[]]);
    assert_eq!(f[0].size.width.0, 300.0);
    // A value set explicitly applies.
    let mut start = grid.to_vec();
    start.push(("alignContent", s("flex-start")));
    assert_eq!(grid_frames(&start, &[&[]])[0].size.height.0, 0.0);
    let mut start = grid[..3].to_vec();
    start.push(("justifyContent", s("start")));
    assert_eq!(grid_frames(&start, &[&[]])[0].size.width.0, 0.0);
    // Flex containers keep React Native's `flex-start` for wrapped lines.
    let f = grid_frames(
        &[
            ("flexDirection", s("row")),
            ("flexWrap", s("wrap")),
            ("width", n(300.0)),
            ("height", n(200.0)),
        ],
        &[&[("width", n(200.0))], &[("width", n(200.0))]],
    );
    assert_eq!((f[0].size.height.0, f[1].origin.y.0), (0.0, 0.0));
}

#[test]
fn prose_respects_responsive_widths_and_inherited_font_updates() {
    let mut c = Core::new(SizedEngine, size_pt(2000.0, 480.0));
    for (id, tag, classes, parent) in [
        (2, Tag::View, "text-[20px]", ROOT_ID),
        (3, Tag::Text, "max-w-prose w-full h-[10px]", 2),
        (
            4,
            Tag::View,
            "text-[20px] max-w-prose md:max-w-[100px] w-full h-[10px]",
            2,
        ),
        (5, Tag::View, "text-[10px]", ROOT_ID),
    ] {
        c.apply(Op::Create { id, tag }).unwrap();
        c.apply(class_op(id, classes)).unwrap();
        c.apply(Op::Insert {
            parent,
            child: id,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(650.0));
    assert_eq!(c.measure(4).unwrap().frame.size.width, px(100.0));
    c.apply(class_op(2, "text-[10px]")).unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(325.0));
    c.apply(class_op(2, "text-[20px]")).unwrap();
    c.commit().unwrap();
    c.apply(Op::Insert {
        parent: 5,
        child: 3,
        before: None,
    })
    .unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(325.0));
}

#[test]
fn intrinsic_sizes_and_content_boxes_are_computed_by_taffy() {
    let mut c = core();
    for (id, classes) in [
        (2, "box-content w-[100px] h-[20px] p-[10px] border-2"),
        (3, "box-border w-[100px] h-[20px] p-[10px] border-2"),
    ] {
        view_with_classes(&mut c, id, classes);
    }
    c.commit().unwrap();
    assert_eq!(c.measure(2).unwrap().frame.size, size_pt(124.0, 44.0));
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(100.0));

    for (classes, expected) in [("w-min", 48.0), ("w-max", 72.0), ("w-fit", 72.0)] {
        let mut c = core();
        c.apply(Op::Create {
            id: 2,
            tag: Tag::Text,
        })
        .unwrap();
        c.apply(class_op(2, classes)).unwrap();
        c.apply(Op::CreateText {
            id: 3,
            text: "longer hi".into(),
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        })
        .unwrap();
        c.commit().unwrap();
        assert_eq!(
            c.measure(2).unwrap().frame.size.width,
            px(expected),
            "{classes}"
        );
    }
}

/// Culled views keep their frames while nothing in them is laid out anew
/// and they move by whole device pixels: each frame, after a row grows
/// by half a device pixel or a whole one, after a row above them grows,
/// and after the rows around them are hidden and shown, is the frame a
/// core laid out from the start that way gives.
#[test]
fn culled_frames_kept_are_those_a_new_layout_gives() {
    let ids = || (0..200).flat_map(|i| (0..4).map(move |k| 10 + 8 * i + k));
    let frames = |c: &Core<FakeEngine>| -> Vec<(NodeId, bool, Bounds<Points>)> {
        ids()
            .map(|id| {
                let node = &c.nodes[c.key(id).unwrap() as usize];
                (id, node.created, node.frame)
            })
            .collect()
    };
    let offset = 2_900.0;
    let mut heights = vec![20.0; 200];
    let mut c = rows_with_escaping_views(&heights, true, offset);
    for (row, height, shown) in [
        // Half a device pixel: the rows after it move by a fraction of one.
        (150, 20.25, true),
        // Half a device pixel more: they move by a whole one.
        (150, 20.5, true),
        // In the group: every row after it moves.
        (5, 23.0, true),
        (5, 23.0, false),
        (5, 23.0, true),
    ] {
        heights[row] = height;
        let id = 10 + 8 * row as NodeId;
        let style = [
            ("height", StyleValue::Number(height)),
            ("position", StyleValue::Str("static")),
        ];
        c.apply(style_op(id, &style)).unwrap();
        c.apply(style_op(6, group(shown))).unwrap();
        for _ in 0..200 {
            c.commit();
            if !c.has_paced_mounts() {
                break;
            }
        }
        let fresh = rows_with_escaping_views(&heights, shown, offset);
        let (kept, laid) = (frames(&c), frames(&fresh));
        assert!(kept.iter().filter(|(_, made, _)| !made).count() > 600);
        let wrong: Vec<_> = kept
            .iter()
            .zip(&laid)
            .filter(|((_, _, a), (_, _, b))| a != b)
            .take(4)
            .collect();
        assert!(
            wrong.is_empty(),
            "row {row} {height} high, shown {shown}: {wrong:?}"
        );
    }
}

#[test]
fn a_follower_made_after_layout_is_placed_on_its_target() {
    // A turn that makes more than `PACE_AFTER` views makes the rest after
    // the layout that gave them their frames (`pace.rs`). A follower made so
    // has no frame of its own for `place_follower` until a layout walks it,
    // and its target is not made when the followers are first placed.
    use StyleValue::{Number, Str};
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", Number(400.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    // Views enough to spend the turn's budget before the row.
    for i in 0..80 {
        ops.extend(child_view(100 + 2 * i, 2, 1.0, &[]));
    }
    type ViewSpec<'a> = (crate::NodeId, crate::NodeId, Vec<(&'a str, StyleValue<'a>)>);
    let views: [ViewSpec<'_>; 5] = [
        (20, 2, vec![]),
        (
            22,
            20,
            vec![
                ("flexDirection", Str("row")),
                ("paddingLeft", Number(10.0)),
                ("height", Number(30.0)),
            ],
        ),
        (
            28,
            22,
            vec![
                ("position", Str("absolute")),
                ("bottom", Number(0.0)),
                ("height", Number(2.0)),
            ],
        ),
        (
            24,
            22,
            vec![("width", Number(50.0)), ("height", Number(30.0))],
        ),
        (
            26,
            22,
            vec![("width", Number(70.0)), ("height", Number(30.0))],
        ),
    ];
    for (id, parent, style) in views {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(id, &style));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.push(Op::SetProp {
        id: 28,
        prop: Prop::Follow(Some(crate::element::FollowTarget::of_node(26))),
    });
    apply(&mut c, ops);
    let mut batch = c.commit().unwrap();
    // The views that wait show, and are made in the commits that follow.
    for _ in 0..4 {
        if created_in(&batch).contains(&28) && created_in(&batch).contains(&26) {
            break;
        }
        batch = c.commit().unwrap();
    }
    // After the padding (10) and the first tab (50), as long as the second.
    assert_eq!(frame_of(&batch, 28), Some(rect(60.0, 28.0, 70.0, 2.0)));
}

#[test]
fn a_follower_following_nothing_takes_its_own_layout() {
    let mut c = core();
    follow_row(&mut c, false);
    c.commit().unwrap();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 8,
            prop: Prop::Follow(None),
        }],
    );
    let batch = c.commit().unwrap();
    // Where its style puts it: at the start of the row's content, as wide
    // as its content (none).
    assert_eq!(frame_of(&batch, 8), Some(rect(10.0, 28.0, 0.0, 2.0)));
}

#[test]
fn a_layout_animation_alone_takes_no_screen_picture() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::ScreenEffect,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ShaderSource(Some(
                    "fn shade(uv: vec2f) -> vec4f { return sample_content(uv); }".into(),
                )),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // A layout animation with nothing to animate: the batch is dropped, not
    // kept alive by the screen effect's picture.
    apply(
        &mut c,
        vec![Op::Command {
            id: 1,
            command: Command::LayoutAnimation(crate::LayoutAnimation::EASE_IN_EASE_OUT),
        }],
    );
    assert!(c.commit().is_none());
}

/// Narrowed or widened by any steps, a text measures what it measures on
/// its own at each width, with or without typesetting.
#[test]
fn widths_with_the_same_line_breaks_measure_the_same() {
    let text =
        "the quick brown fox jumps over the lazy dog and keeps running through the long grass";
    let engine = WordsEngine {
        greedy: true,
        ..WordsEngine::default()
    };
    let mut cache = MeasureCache::default();
    let mut cx = words_context(text, 0);
    let widths = (40..400)
        .rev()
        .step_by(3)
        .chain((40..400).step_by(7))
        .chain((40..400).rev().step_by(11));
    for width in widths {
        let width = width as f32;
        let fresh = WordsEngine::default().measure(&text.to_owned(), Some(Points(width)));
        let size = measure_text(&engine, &mut cache, &mut cx, Some(width));
        assert_eq!(size, fresh, "at {width}");
    }
}

#[test]
fn a_card_holds_its_flex_one_body() {
    for vertical in [true, false] {
        for align in ["flex-start", "center", "flex-end", "stretch"] {
            // Stretched across a column, a row card is that column's width.
            if !vertical && align == "stretch" {
                continue;
            }
            let (card, body, footer) = flex_one_card(vertical, align);
            let main = |f: CardFrame| {
                f.map(|f| {
                    if vertical {
                        f.size.height.0
                    } else {
                        f.size.width.0
                    }
                })
            };
            let start =
                |f: CardFrame| f.map(|f| if vertical { f.origin.y.0 } else { f.origin.x.0 });
            // 5×20 + 4×4 = 116; 16+20+12+116+12+20+16 = 212.
            let what = format!("vertical {vertical}, {align}");
            assert_eq!(main(body), Some(116.0), "{what}");
            assert_eq!(main(card), Some(212.0), "{what}");
            assert_eq!(start(footer), Some(176.0), "{what}");
        }
    }
}

#[test]
fn node_record_sizes() {
    // #1345: the per-node records the core keeps for every node.
    let node = std::mem::size_of::<super::Node>();
    eprintln!("Node {node} B");
    assert!(node <= 320, "Node grew to {node} bytes");
}

/// `cargo test -p nsh-core --release bench_measure_list_row -- --ignored --nocapture`
///
/// The coordinate conversion of a row inside a virtualized list, once with
/// no scrolls in flight and once with an instant scroll's report still
/// outstanding. Compile it on both sides of a measurement change and
/// alternate the runs.
#[test]
#[ignore]
fn bench_measure_list_row() {
    use std::{hint::black_box, time::Instant};

    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("flexGrow", StyleValue::Number(1.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::FollowEnd(Some(px(80.0)), false),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(100),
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
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: false },
    })
    .unwrap();
    let mut at = scrolled(&c.commit().unwrap(), 0.0);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        if let Some(batch) = c.commit() {
            at = scrolled(&batch, at);
        }
    }
    c.set_scroll_offset(2, point(px(0.0), px(at)), u32::MAX);
    c.commit();
    let last = *cells
        .iter()
        .max_by(|&&a, &&b| {
            let y = |id| c.nodes[c.key(id).unwrap() as usize].frame.origin.y.0;
            y(a).total_cmp(&y(b))
        })
        .unwrap();
    assert!(c.measure(last).is_some(), "the row is placed");

    let iterations = 200_000u32;
    let run = |c: &Core<FakeEngine>, label: &str| {
        let mut samples = [std::time::Duration::ZERO; 7];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..iterations {
                black_box(black_box(c).measure(black_box(last)));
            }
            *sample = start.elapsed() / iterations;
        }
        samples.sort_unstable();
        eprintln!(
            "measure {label}: min / median {} / {} ns",
            samples[0].as_nanos(),
            samples[3].as_nanos(),
        );
    };

    // Steady state: every scroll's report is in, nothing pending.
    run(&c, "settled");

    // An instant scroll whose report is still in flight: the window the
    // shown-offset pipeline serves.
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(0.0),
            animated: false,
        },
    })
    .unwrap();
    c.commit();
    run(&c, "in-flight");
}

/// A holder that nothing styles and holds one node is laid out through,
/// that node an item of the holder's parent, unless it is a box of its own
/// (`Prop::OwnBox`, a component's root holding a view of its own that
/// fills it): then a `flex: 1` view in it fills the holder, not the
/// holder's parent (#4258).
#[test]
fn an_own_box_holder_keeps_its_flex_item_inside_it() {
    let laid = |own: bool| {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            style_op(7, &[("height", StyleValue::Number(300.0))]),
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ComponentSlot("default".into()),
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("flex", StyleValue::Number(1.0))]),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("height", StyleValue::Number(20.0))]),
        ];
        if own {
            ops.push(Op::SetProp {
                id: 2,
                prop: Prop::OwnBox(true),
            });
        }
        for (parent, child) in [(3, 4), (2, 3), (7, 2), (ROOT_ID, 7)] {
            ops.push(Op::Insert {
                parent,
                child,
                before: None,
            });
        }
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        frame_of(&batch, 2).map(|f| f.size.height.0)
    };
    assert_eq!(laid(false), Some(300.0));
    assert_eq!(laid(true), Some(20.0));
}

/// A hero whose source is in a modal on the page below does not pair with
/// it: a modal is a layout root of its own, and a page is not one here
/// (#5425).
#[test]
fn a_hero_does_not_pair_with_a_source_in_another_layout_root() {
    use StyleValue::Number;
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Stack,
            },
            style_op(2, &[("flex", Number(1.0))]),
            Op::Create {
                id: 3,
                tag: Tag::Screen,
            },
            Op::Create {
                id: 12,
                tag: Tag::Modal,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", Number(40.0)),
                    ("height", Number(40.0)),
                    ("marginLeft", Number(10.0)),
                    ("marginTop", Number(20.0)),
                ],
            ),
            Op::SetProp {
                id: 4,
                prop: Prop::SharedElement(Some("photo".into())),
            },
            Op::Insert {
                parent: 12,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 12,
                before: None,
            },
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
        ],
    );
    c.commit().unwrap();
    let batch = push_hero(&mut c, crate::ScreenAnimation::Shared);
    // The photo is placed where it is: nothing flies from the source's frame.
    assert!(
        frames_of(&batch, 6).len() <= 1,
        "{:?}",
        frames_of(&batch, 6)
    );
    assert!(
        !animated_frames(&batch)
            .iter()
            .any(|&(id, t)| id == 6 && t.is_some()),
        "{:?}",
        batch.items
    );
}

#[test]
fn end_keeps_the_end_while_what_shows_there_is_measured() {
    let mut c = long_document(400);
    let batch = c.commit().unwrap();
    let content = scroll_content_size(&batch, 2).unwrap().height.0;
    // End: the platform lands where the estimate puts the end, and the
    // texts there are made.
    let end = content - 100.0;
    c.set_scroll_offset(2, point(Points::ZERO, Points(end)), 0);
    let batch = c.commit().unwrap();
    let last = 10 + 2 * 399;
    assert!(created_in(&batch).contains(&last));
    let content = scroll_content_size(&batch, 2).map_or(content, |s| s.height.0);
    let at = scrolled_from(&batch, end);
    assert!((at - (content - 100.0)).abs() < 0.5, "at {at} of {content}");
    // What shows at the end grows (measured otherwise than estimated):
    // the batch that lays it out scrolls to the new end with it.
    c.apply(style_op(last, &[("height", StyleValue::Number(300.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    let grown = scroll_content_size(&batch, 2).unwrap().height.0;
    assert!(grown > content);
    let now = scrolled_from(&batch, at);
    assert!((now - (grown - 100.0)).abs() < 0.5, "at {now} of {grown}");
    // The user scrolling away releases the pin.
    let issued = batch
        .items
        .iter()
        .filter(|i| matches!(i, MountItem::ScrollBy { id: 2, .. }))
        .count() as u32;
    c.set_scroll_offset(2, point(Points::ZERO, Points(now - 40.0)), issued + 9);
    c.commit();
    c.apply(style_op(last, &[("height", StyleValue::Number(500.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(scrolled_from(&batch, 0.0), 0.0, "no scroll once released");
}
