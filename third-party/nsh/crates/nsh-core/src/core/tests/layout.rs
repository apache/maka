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
fn container_queries_clear_when_leaving_container() {
    let mut c = core();
    c.set_viewport(size_pt(1024.0, 768.0));
    view_with_classes(&mut c, 2, "@container w-full");
    view_with_classes(&mut c, 3, "w-full");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "p-2 @md:p-8"),
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(5, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).unwrap().origin.x.0, 32.0);

    // Direct reparent to a plain non-container parent restores `p-2`.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 3,
            child: 4,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).unwrap().origin.x.0, 8.0);

    // Moving back into the wide container restores `p-8`.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).unwrap().origin.x.0, 32.0);

    // Detaching, releasing the old container so `containers` drains, then
    // inserting into a plain parent still restores `p-2`.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 4,
        }],
    );
    apply(&mut c, vec![Op::Release { id: 2 }]);
    c.commit();
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 3,
            child: 4,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5).unwrap().origin.x.0, 8.0);
}

#[test]
fn container_queries_follow_subtree_migration() {
    let mut c = core();
    c.set_viewport(size_pt(1024.0, 768.0));
    view_with_classes(&mut c, 2, "@container/outer w-full");
    view_with_classes(&mut c, 3, "w-full");
    apply(
        &mut c,
        vec![
            // Plain wrapper (no `@md:` of its own) holding a descendant that reads the outer container.
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            class_op(5, "p-2 @md:p-8"),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            // Inner container with one child querying the inner container and one querying `outer`.
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            class_op(7, "@container w-[600px]"),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            class_op(8, "p-2 @md:p-8"),
            Op::Create {
                id: 9,
                tag: Tag::View,
            },
            style_op(9, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 8,
                child: 9,
                before: None,
            },
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            class_op(10, "p-2 @md/outer:p-8"),
            Op::Create {
                id: 11,
                tag: Tag::View,
            },
            style_op(11, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
            Op::Insert {
                parent: 7,
                child: 8,
                before: None,
            },
            Op::Insert {
                parent: 7,
                child: 10,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 7,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6).unwrap().origin.x.0, 32.0);
    assert_eq!(frame_of(&batch, 9).unwrap().origin.x.0, 32.0);
    assert_eq!(frame_of(&batch, 11).unwrap().origin.x.0, 32.0);

    // Moving the plain wrapper out restores `p-2` on its descendant.
    // Moving the inner container out keeps `p-8` for the inner query and restores `p-2` for `outer`.
    apply(
        &mut c,
        vec![
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 7,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6).unwrap().origin.x.0, 8.0);
    // Node 9 keeps `p-8` from its moved inner container, so no frame item is emitted.
    assert_eq!(frame_of(&batch, 9), None);
    let key9 = c.key(9).unwrap();
    assert_eq!(c.nodes[key9 as usize].frame.origin.x.0, 32.0);
    assert_eq!(frame_of(&batch, 11).unwrap().origin.x.0, 8.0);
}

#[test]
fn container_queries_follow_switching_containers() {
    let mut c = core();
    c.set_viewport(size_pt(1024.0, 768.0));
    view_with_classes(&mut c, 2, "@container w-[600px]");
    view_with_classes(&mut c, 3, "@container w-[300px]");
    view_with_classes(&mut c, 4, "@container/wide w-[600px]");
    view_with_classes(&mut c, 5, "@container/other w-[600px]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            class_op(6, "p-2 @md:p-8"),
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            style_op(7, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 6,
                child: 7,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            class_op(8, "p-2 @md/wide:p-8"),
            Op::Create {
                id: 9,
                tag: Tag::View,
            },
            style_op(9, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 8,
                child: 9,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 8,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 7).unwrap().origin.x.0, 32.0);
    assert_eq!(frame_of(&batch, 9).unwrap().origin.x.0, 32.0);

    // Wide -> narrow and named `wide` -> differently-named `other`.
    apply(
        &mut c,
        vec![
            Op::Insert {
                parent: 3,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 5,
                child: 8,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 7).unwrap().origin.x.0, 8.0);
    assert_eq!(frame_of(&batch, 9).unwrap().origin.x.0, 8.0);

    // Switching back to the wide container restores `p-8`.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 7).unwrap().origin.x.0, 32.0);
}

#[test]
fn container_queries_remove_and_reinsert_in_same_container_sends_no_view_style() {
    let mut c = core();
    c.set_viewport(size_pt(1024.0, 768.0));
    view_with_classes(&mut c, 2, "@container w-full");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(
                3,
                "bg-red-500 transition-colors duration-500 @md:bg-blue-500",
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(view_style_of(&batch, 3).is_some());

    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 3,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "removing from a container must not emit ViewStyle: {:?}",
        batch.items
    );

    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "reinserting into the same container must not emit ViewStyle: {:?}",
        batch.items
    );
}

#[test]
fn container_queries_removing_screen_or_modal_sends_no_view_style() {
    let mut c = core();
    c.set_viewport(size_pt(1024.0, 768.0));
    view_with_classes(&mut c, 2, "@container w-full");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Stack,
            },
            Op::Create {
                id: 4,
                tag: Tag::Screen,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            class_op(5, "bg-red-500 @md:bg-blue-500"),
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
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
            Op::Create {
                id: 6,
                tag: Tag::Modal,
            },
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            class_op(7, "bg-red-500 @md:bg-blue-500"),
            Op::Insert {
                parent: 6,
                child: 7,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(view_style_of(&batch, 5).is_some());
    assert!(view_style_of(&batch, 7).is_some());

    apply(
        &mut c,
        vec![Op::Remove {
            parent: 3,
            child: 4,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "removing a Screen must not emit ViewStyle: {:?}",
        batch.items
    );

    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 6,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "removing a Modal must not emit ViewStyle: {:?}",
        batch.items
    );
}

#[test]
fn container_queries_child_taken_from_detached_subtree_clears_styles() {
    let mut c = core();
    c.set_viewport(size_pt(1024.0, 768.0));
    view_with_classes(&mut c, 2, "@container w-full");
    view_with_classes(&mut c, 3, "w-full");
    apply(
        &mut c,
        vec![
            // Plain wrapper holding two `@md:` children.
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            class_op(5, "p-2 @md:p-8"),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            class_op(7, "p-2 @md:p-8"),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(8, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 7,
                child: 8,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 7,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6).unwrap().origin.x.0, 32.0);
    assert_eq!(frame_of(&batch, 8).unwrap().origin.x.0, 32.0);

    // Detach wrapper and release the old container so `containers` drains.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 2,
                child: 4,
            },
            Op::Release { id: 2 },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "detaching wrapper must not emit ViewStyle: {:?}",
        batch.items
    );
    assert!(c.containers.is_empty());

    // Direct reparent of child 5 out of the detached wrapper clears `@md:p-8`.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 3,
            child: 5,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6).unwrap().origin.x.0, 8.0);

    // Detach child 7 from the detached wrapper, release the wrapper, then
    // insert child 7 under the plain parent: `@md:p-8` still clears.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 7,
            },
            Op::Release { id: 4 },
            Op::Insert {
                parent: 3,
                child: 7,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 8).unwrap().origin.x.0, 8.0);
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

/// The height of a container sized by its content (`container`), 120 wide
/// by its first item, holding a second one styled `item` around a 40 × 10
/// box, in a 200pt column.
fn hug_height(container: &[(&str, StyleValue)], item: &[(&str, StyleValue)]) -> f32 {
    let mut c = core();
    let view = |id| Op::Create { id, tag: Tag::View };
    let number = StyleValue::Number;
    let mut own = vec![("alignSelf", StyleValue::Str("flex-start"))];
    own.extend_from_slice(container);
    let mut ops = vec![
        view(2),
        style_op(2, &[("width", number(200.0))]),
        view(3),
        style_op(3, &own),
        view(4),
        style_op(4, &[("width", number(120.0)), ("height", number(10.0))]),
        view(5),
        style_op(5, item),
        view(6),
        style_op(6, &[("width", number(40.0)), ("height", number(10.0))]),
    ];
    for (parent, child) in [(5, 6), (3, 4), (3, 5), (2, 3), (ROOT_ID, 2)] {
        ops.push(Op::Insert {
            parent,
            child,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    frame_of(&batch, 3).unwrap().size.height.0
}

/// A container sized by its content is as tall as its items are once their
/// percentages are resolved against its width, as in a browser: it kept the
/// height measured before its width was known, and the items painted past it.
#[test]
fn a_box_sized_by_its_content_holds_what_percentages_add() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let row = ("flexDirection", text("row"));
    let wrap = ("flexWrap", text("wrap"));
    let absolute = ("position", text("absolute"));
    // 10%, 20% and 50% of the 120 the first item makes the container.
    let cases: [(&[_], &[_], f32); 11] = [
        (&[], &[("padding", text("10%"))], 10.0 + 34.0),
        (&[], &[("marginTop", text("10%"))], 10.0 + 22.0),
        (
            &[],
            &[("width", text("50%")), ("aspectRatio", number(2.0))],
            10.0 + 30.0,
        ),
        (
            &[("padding", number(10.0))],
            &[("paddingTop", text("20%"))],
            30.0 + 34.0,
        ),
        (
            &[("maxWidth", number(80.0))],
            &[("paddingTop", text("20%"))],
            10.0 + 26.0,
        ),
        (&[absolute], &[("paddingTop", text("20%"))], 10.0 + 34.0),
        // 160 wide: both items side by side.
        (&[row], &[("marginTop", text("10%"))], 26.0),
        // No longer side by side in 160, once 50% is 80 and 10% is 16.
        (&[row, wrap], &[("flexBasis", text("50%"))], 20.0),
        (&[row, wrap, ("columnGap", text("10%"))], &[], 20.0),
        // What does not read the width keeps its size, and what is out of
        // the flow does not count.
        (&[], &[("padding", number(5.0))], 10.0 + 20.0),
        (&[], &[absolute, ("paddingTop", text("20%"))], 10.0),
    ];
    for (container, item, height) in cases {
        let got = hug_height(container, item);
        assert!(
            (got - height).abs() < 0.01,
            "{container:?} around {item:?}: {got}, not {height}"
        );
    }
}

/// An image sized by a percentage does not narrow the boxes around it that
/// its natural width sizes: resolved while a box further out was still
/// working out its width, the percentage gave the image a smaller height,
/// and that height a smaller width for all of them.
#[test]
fn an_image_with_a_percentage_keeps_the_boxes_around_it() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    for depth in 1..=4 {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(
                2,
                &[
                    ("width", number(300.0)),
                    ("flexDirection", text("row")),
                    ("alignItems", text("flex-start")),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ];
        let image = 3 + depth;
        for id in 3..=image {
            let tag = if id == image { Tag::Image } else { Tag::View };
            ops.push(Op::Create { id, tag });
            ops.push(Op::Insert {
                parent: id - 1,
                child: id,
                before: None,
            });
        }
        ops.push(style_op(
            image,
            &[("width", text("50%")), ("flexShrink", number(1.0))],
        ));
        ops.push(Op::SetProp {
            id: image,
            prop: Prop::Source(Some(ImageSource {
                uri: "asset:/photo.png".into(),
                size: Some(size_pt(200.0, 100.0)),
                scales: ImageScales::NONE,
                data: None,
            })),
        });
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        for id in 3..image {
            let size = frame_of(&batch, id).unwrap().size;
            assert_eq!(size, size_pt(200.0, 50.0), "view {id} of {depth}");
        }
        let size = frame_of(&batch, image).unwrap().size;
        assert_eq!(size, size_pt(100.0, 50.0), "image in {depth}");
    }
}

/// Nor does an item of a row with an `aspectRatio` and a percentage of its
/// width: its height, from the ratio, came back as a smaller width too.
#[test]
fn a_ratio_with_a_percentage_keeps_the_boxes_around_it() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let row = ("flexDirection", text("row"));
    let mut c = core();
    let mut ops = Vec::new();
    for (id, parent, style) in [
        (2, ROOT_ID, &[("width", number(200.0)), row][..]),
        (3, 2, &[]),
        (4, 3, &[row]),
        (
            5,
            4,
            &[("width", text("50%")), ("aspectRatio", number(2.0))],
        ),
        (6, 5, &[("width", number(40.0)), ("height", number(30.0))]),
        (7, 2, &[("width", number(30.0)), ("height", number(90.0))]),
    ] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            style_op(id, style),
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // As in Chrome.
    assert_eq!(
        [3, 4, 5].map(|id| frame_of(&batch, id).unwrap().size),
        [
            size_pt(40.0, 90.0),
            size_pt(40.0, 10.0),
            size_pt(20.0, 10.0)
        ]
    );
}

/// A box around an image with a percentage is laid out one way while its
/// parent's width is worked out and another once it is known, so its cached
/// layouts tell the two apart: a box next to it resized and back leaves it
/// as a layout from scratch does.
#[test]
fn an_image_with_a_percentage_is_not_answered_from_the_other_pass() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let row = ("flexDirection", text("row"));
    let start = ("alignItems", text("flex-start"));
    // The image's box of a page whose other box is of each size in turn.
    let image_box = |sizes: &[(f32, f32)]| {
        let mut c = core();
        let mut ops = Vec::new();
        for (parent, id, tag, style) in [
            (
                ROOT_ID,
                2,
                Tag::View,
                &[("width", number(300.0)), row, start][..],
            ),
            (2, 3, Tag::View, &[start]),
            (3, 4, Tag::View, &[start]),
            (4, 5, Tag::View, &[row]),
            (
                5,
                6,
                Tag::Image,
                &[("width", text("50%")), ("flexShrink", number(1.0))],
            ),
            (3, 7, Tag::View, &[]),
        ] {
            ops.extend([
                Op::Create { id, tag },
                style_op(id, style),
                Op::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            ]);
        }
        ops.push(Op::SetProp {
            id: 6,
            prop: Prop::Source(Some(ImageSource {
                uri: "asset:/photo.png".into(),
                size: Some(size_pt(200.0, 100.0)),
                scales: ImageScales::NONE,
                data: None,
            })),
        });
        let mut frame = None;
        for &(width, height) in sizes {
            ops.push(style_op(
                7,
                &[("width", number(width)), ("height", number(height))],
            ));
            apply(&mut c, std::mem::take(&mut ops));
            if let Some(batch) = c.commit() {
                frame = frame_of(&batch, 5).or(frame);
            }
        }
        frame.unwrap()
    };
    let (small, wide) = ((40.0, 10.0), (250.0, 20.0));
    assert_eq!(image_box(&[small, wide]), image_box(&[wide]));
    assert_eq!(image_box(&[wide, small]), image_box(&[small]));
}

/// Boxes sized by their content, each a percentage of the one around it at
/// most (a thread of replies), cost layouts in proportion to the depth and
/// what is at it, as they do without the percentages worked out: each box
/// was laid out at the width of every one around it, over and over, 12,013
/// times in all 16 deep, 56,259 with padding and 486,470 with an image in
/// each too. Working them out for the innermost few only is not enough:
/// their widths differ, and every box around them is laid out for each.
#[test]
fn nested_boxes_with_percentages_do_not_multiply_layouts() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    // With `line` in each box, or an image, and a box styled `between`
    // around it.
    let layouts = |depth: u32, reply: &[_], line: Option<&str>, between: &[_]| {
        let mut c = core();
        let mut ops = Vec::new();
        for level in 0..=depth {
            let id = 2 + level * 4;
            let parent = if level == 0 { ROOT_ID } else { id - 4 };
            let style = if level == 0 {
                vec![("width", number(300.0))]
            } else {
                [&[("alignSelf", text("flex-start"))], reply].concat()
            };
            ops.extend([
                Op::Create { id, tag: Tag::View },
                style_op(id, &style),
                Op::Create {
                    id: id + 1,
                    tag: line.map_or(Tag::Image, |_| Tag::Text),
                },
            ]);
            let mut inserts = vec![(id, id + 1), (parent, id)];
            if level > 0 && !between.is_empty() {
                ops.push(Op::Create {
                    id: id + 3,
                    tag: Tag::View,
                });
                ops.push(style_op(id + 3, between));
                inserts[1] = (id + 3, id);
                inserts.push((parent, id + 3));
            }
            if let Some(line) = line {
                ops.push(Op::CreateText {
                    id: id + 2,
                    text: line.into(),
                });
                inserts.push((id + 1, id + 2));
            } else {
                ops.push(Op::SetProp {
                    id: id + 1,
                    prop: Prop::Source(Some(ImageSource {
                        uri: "asset:/photo.png".into(),
                        size: Some(size_pt(40.0, 30.0)),
                        scales: ImageScales::NONE,
                        data: None,
                    })),
                });
            }
            for (parent, child) in inserts {
                ops.push(Op::Insert {
                    parent,
                    child,
                    before: None,
                });
            }
        }
        apply(&mut c, ops);
        c.commit().unwrap();
        c.layout.computed
    };
    let short = Some("hello");
    let long = Some("a reply that is long enough to wrap to more than one line");
    // A relayout boundary in a parent of a definite size only, which none of
    // these is: what is in it counts.
    let flexed = [
        ("flex", number(1.0)),
        ("overflow", text("hidden")),
        ("maxWidth", text("90%")),
    ];
    let indented = [
        ("flex", number(1.0)),
        ("justifyContent", text("center")),
        ("marginLeft", text("5%")),
    ];
    let paragraph = Some(
        "a paragraph that goes on for a good while, so that it takes several lines at every \
         width there is here, the widest and the narrowest too",
    );
    let most = ("maxWidth", text("90%"));
    let (plain, padded) = ([most], [most, ("padding", number(4.0))]);
    // As many as with the percentages left unresolved.
    for (depth, reply, line, between, count) in [
        (8, &plain[..], short, &[][..], 294),
        (16, &plain, short, &[], 1085),
        (16, &padded, short, &[], 2316),
        (8, &plain, long, &[], 356),
        (16, &plain, long, &[], 2906),
        (16, &padded, None, &[], 1214),
        (12, &plain, short, &flexed, 4558),
        // With the innermost three worked out, 96,624.
        (12, &[], paragraph, &indented, 8202),
    ] {
        let layouts = layouts(depth, reply, line, between);
        assert!(
            layouts <= count,
            "{depth} deep, {reply:?} in {between:?}, {line:?}: {layouts} layouts"
        );
    }
}

/// Only boxes whose size can reach a container count towards the ones nested
/// in it: past a few it leaves the percentages out, and a change in a box of
/// a fixed size does not lay the container out again to notice.
#[test]
fn boxes_in_a_fixed_box_do_not_count_as_nested() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let height = |depth: u32, fixed: bool| {
        let mut c = core();
        // A container with an item 20 tall, `marginTop: 10%` of its width of
        // 100, and one of 100 x 50 with `depth` more containers inside each
        // other.
        let mut boxes = vec![
            (2, ROOT_ID, vec![("alignSelf", text("flex-start"))]),
            (
                3,
                2,
                vec![("height", number(20.0)), ("marginTop", text("10%"))],
            ),
            (4, 2, vec![("alignSelf", text("flex-start"))]),
        ];
        if fixed {
            boxes[2].2 = vec![("width", number(100.0)), ("height", number(50.0))];
        }
        for id in 5..5 + depth {
            let style = [("alignSelf", text("flex-start")), ("maxWidth", text("90%"))];
            boxes.push((id, id - 1, style.to_vec()));
        }
        let inner = [("width", number(100.0)), ("height", number(50.0))];
        boxes.push((5 + depth, 4 + depth, inner.to_vec()));
        let mut ops = Vec::new();
        for (id, parent, style) in boxes {
            ops.extend([
                Op::Create { id, tag: Tag::View },
                style_op(id, &style),
                Op::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            ]);
        }
        apply(&mut c, ops);
        frame_of(&c.commit().unwrap(), 2).unwrap().size.height.0
    };
    assert_eq!(height(2, false), 80.0);
    assert_eq!(height(4, false), 70.0, "the limit is reached");
    assert_eq!(height(4, true), 80.0);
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

/// `aspectRatio` follows the size an item is flexed to, not the one its
/// style asks for; the sizes are Chrome's.
#[test]
fn aspect_ratio_follows_the_flexed_size() {
    use StyleValue::{Number as N, Str as S};
    type Props<'a> = &'a [(&'a str, StyleValue<'a>)];
    // The item (with a child 3 by 3) in a flex container 200 wide, or 200
    // tall in a column.
    let item = |container: Props<'_>, item: Props<'_>| {
        let mut c = core();
        let mut ops = Vec::new();
        let small: Props<'_> = &[("width", N(3.0)), ("height", N(3.0))];
        for (id, parent, style) in [(2, ROOT_ID, container), (3, 2, item), (4, 3, small)] {
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(style_op(id, style));
            ops.push(Op::Insert {
                parent,
                child: id,
                before: None,
            });
        }
        apply(&mut c, ops);
        let size = frame_of(&c.commit().unwrap(), 3).unwrap().size;
        (size.width.0, size.height.0)
    };
    let row: Props<'_> = &[
        ("flexDirection", S("row")),
        ("width", N(200.0)),
        ("alignItems", S("flex-start")),
    ];
    let stretch: Props<'_> = &[("flexDirection", S("row")), ("width", N(200.0))];
    let column: Props<'_> = &[("height", N(200.0)), ("alignItems", S("flex-start"))];
    let ratio = ("aspectRatio", N(5.0));
    assert_eq!(item(row, &[("flex", N(1.0)), ratio]), (200.0, 40.0), "flex");
    assert_eq!(
        item(stretch, &[("flex", N(1.0)), ratio]),
        (200.0, 40.0),
        "stretched"
    );
    assert_eq!(
        item(column, &[("flex", N(1.0)), ratio]),
        (1000.0, 200.0),
        "column"
    );
    assert_eq!(
        item(row, &[("width", N(100.0)), ("flexGrow", N(1.0)), ratio]),
        (200.0, 40.0),
        "grown"
    );
    assert_eq!(
        item(row, &[("width", N(400.0)), ("flexShrink", N(1.0)), ratio]),
        (200.0, 40.0),
        "shrunk"
    );
    assert_eq!(
        item(row, &[("flex", N(1.0)), ("maxWidth", N(100.0)), ratio]),
        (100.0, 20.0),
        "under a maximum"
    );
    assert_eq!(
        item(row, &[("flex", N(1.0)), ("height", N(10.0)), ratio]),
        (200.0, 10.0),
        "a height of its own"
    );
    assert_eq!(
        item(
            row,
            &[
                ("flex", N(1.0)),
                ("boxSizing", S("content-box")),
                ("padding", N(10.0)),
                ratio
            ]
        ),
        (200.0, 56.0),
        "content-box"
    );
    // Stretched in a column, it is as wide as its content.
    let tall: Props<'_> = &[("height", N(200.0)), ("alignSelf", S("flex-start"))];
    assert_eq!(
        item(tall, &[("flex", N(1.0)), ratio]),
        (3.0, 200.0),
        "stretched in a column"
    );
    assert_eq!(
        item(row, &[("width", S("50%")), ("flexGrow", N(1.0)), ratio]),
        (200.0, 40.0),
        "a percentage, grown"
    );
    let flat = ("aspectRatio", N(100.0));
    assert_eq!(
        item(row, &[("flex", N(1.0)), flat]),
        (200.0, 2.0),
        "tall content"
    );
    assert_eq!(
        item(row, &[("flex", N(1.0)), ("minHeight", S("auto")), flat]),
        (200.0, 3.0),
        "tall content, an automatic minimum"
    );
}

/// What is sized by a percentage of an item that `aspectRatio` sizes, what
/// its content adds to it, and how wide a column around it is; the sizes
/// are Chrome's.
#[test]
fn aspect_ratio_items_and_what_is_in_and_around_them() {
    use StyleValue::{Number as N, Str as S};
    /// A view, or an image of a natural size, and what is in it.
    struct Node(
        Option<(f32, f32)>,
        Vec<(&'static str, StyleValue<'static>)>,
        Vec<Node>,
    );
    fn add(ops: &mut Vec<Op>, next: &mut NodeId, parent: NodeId, node: &Node) {
        let Node(image, style, children) = node;
        let id = *next;
        *next += 1;
        let tag = image.map_or(Tag::View, |_| Tag::Image);
        ops.push(Op::Create { id, tag });
        ops.push(style_op(id, style));
        if let Some((width, height)) = *image {
            let source = ImageSource {
                uri: "asset:/photo.png".into(),
                size: Some(size_pt(width, height)),
                scales: ImageScales::NONE,
                data: None,
            };
            let prop = Prop::Source(Some(source));
            ops.push(Op::SetProp { id, prop });
        }
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
        for child in children {
            add(ops, next, id, child);
        }
    }
    let check = |what: &str, node: Node, sizes: &[(f32, f32)]| {
        let mut c = core();
        let (mut ops, mut next) = (Vec::new(), 2);
        add(&mut ops, &mut next, ROOT_ID, &node);
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        let got: Vec<_> = (2..next)
            .map(|id| {
                frame_of(&batch, id).map_or((0.0, 0.0), |f| (f.size.width.0, f.size.height.0))
            })
            .collect();
        assert_eq!(got, sizes, "{what}");
    };
    let view = |style: &[_], children| Node(None, style.to_vec(), children);
    let image = |size, style: &[_]| Node(Some(size), style.to_vec(), Vec::new());
    let fill = [("width", S("100%")), ("height", S("100%"))];
    let of = |width, height| view(&[("width", N(width)), ("height", N(height))], vec![]);
    let row = |children| {
        let style = [
            ("flexDirection", S("row")),
            ("width", N(200.0)),
            ("alignItems", S("center")),
        ];
        view(&style, children)
    };
    let column = |child| {
        let style = [
            ("height", N(200.0)),
            ("alignItems", S("flex-start")),
            ("alignSelf", S("flex-start")),
        ];
        view(&style, vec![child])
    };
    let ratio = |r| ("aspectRatio", N(r));
    let (flex, auto) = (("flex", N(1.0)), ("minHeight", S("auto")));
    let shrink = ("flexShrink", N(1.0));

    // Percentages are of the height the ratio gives.
    let photo = image((200.0, 100.0), &fill);
    check(
        "a thumbnail",
        row(vec![view(&[("width", N(48.0)), ratio(1.0)], vec![photo])]),
        &[(200.0, 48.0), (48.0, 48.0), (48.0, 48.0)],
    );
    check(
        "a view that fills",
        row(vec![view(
            &[("width", N(48.0)), ratio(2.0)],
            vec![view(&fill, vec![])],
        )]),
        &[(200.0, 24.0), (48.0, 24.0), (48.0, 24.0)],
    );
    let half = view(&[("width", N(10.0)), ("height", S("50%"))], vec![]);
    check(
        "half of a grown item",
        row(vec![view(&[flex, ratio(2.0)], vec![half])]),
        &[(200.0, 100.0), (200.0, 100.0), (10.0, 50.0)],
    );
    check(
        "all of a shrunk item",
        row(vec![view(
            &[("width", N(400.0)), shrink, ratio(2.0)],
            vec![view(&fill, vec![])],
        )]),
        &[(200.0, 100.0), (200.0, 100.0), (200.0, 100.0)],
    );

    // `minHeight: "auto"`: content makes a view taller, but neither an image
    // nor a box that clips, nor where it is sized by the item.
    let tall = [flex, auto, ratio(5.0)];
    check(
        "tall content",
        row(vec![view(&tall, vec![of(3.0, 90.0)])]),
        &[(200.0, 90.0), (200.0, 90.0), (3.0, 90.0)],
    );
    check(
        "an image",
        row(vec![image(
            (30.0, 90.0),
            &[("width", N(300.0)), shrink, auto, ratio(5.0)],
        )]),
        &[(200.0, 40.0), (200.0, 40.0)],
    );
    check(
        "tall content clipped",
        row(vec![view(
            &[flex, auto, ratio(5.0), ("overflow", S("hidden"))],
            vec![of(3.0, 90.0)],
        )]),
        &[(200.0, 40.0), (200.0, 40.0), (3.0, 90.0)],
    );
    let photo = [("width", S("100%")), ("height", S("50%"))];
    check(
        "half an item of an image",
        row(vec![view(&tall, vec![image((30.0, 90.0), &photo)])]),
        &[(200.0, 40.0), (200.0, 40.0), (200.0, 20.0)],
    );
    check(
        "a share of the item",
        row(vec![view(&tall, vec![view(&[flex], vec![of(3.0, 90.0)])])]),
        &[(200.0, 40.0), (200.0, 40.0), (200.0, 40.0), (3.0, 90.0)],
    );
    check(
        "an image as wide as an item in a column",
        column(view(
            &[
                ("height", S("50%")),
                ("flexGrow", N(1.0)),
                ("minWidth", S("auto")),
                ratio(0.5),
            ],
            vec![image((200.0, 100.0), &fill)],
        )),
        &[(50.0, 200.0), (100.0, 200.0), (100.0, 200.0)],
    );

    // A column as wide as its content is as wide as the item before it is
    // flexed, and a percentage is of that.
    check(
        "a percentage maximum",
        column(view(
            &[flex, ("maxWidth", S("50%")), ratio(2.0)],
            vec![of(40.0, 3.0)],
        )),
        &[(40.0, 200.0), (20.0, 200.0), (40.0, 3.0)],
    );
    check(
        "no maximum",
        column(view(&[flex, ratio(2.0)], vec![of(40.0, 3.0)])),
        &[(40.0, 200.0), (400.0, 200.0), (40.0, 3.0)],
    );
    check(
        "padding",
        column(view(
            &[flex, ("padding", N(6.0)), ratio(2.0)],
            vec![of(3.0, 3.0)],
        )),
        &[(24.0, 200.0), (400.0, 200.0), (3.0, 3.0)],
    );
    check(
        "a height that shrinks",
        column(view(
            &[("height", N(400.0)), shrink, ratio(2.0)],
            vec![of(3.0, 3.0)],
        )),
        &[(800.0, 200.0), (400.0, 200.0), (3.0, 3.0)],
    );
}

/// A container sized by its items holds each to its maximum, however it is
/// measured: a row that wraps is as tall as the lines it lays out
/// (nsh#7750). The sizes are Chrome's.
#[test]
fn a_container_sized_by_its_items_holds_them_to_their_maximum() {
    use StyleValue::{Number as N, Str as S};
    type Props<'a> = &'a [(&'a str, StyleValue<'a>)];
    fn commit(nodes: &[(NodeId, NodeId, Props<'_>)]) -> MountBatch {
        let mut c = core();
        let mut ops = Vec::new();
        for &(id, parent, style) in nodes {
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(style_op(id, style));
            ops.push(Op::Insert {
                parent,
                child: id,
                before: None,
            });
        }
        apply(&mut c, ops);
        c.commit().unwrap()
    }
    // The `y` and the height of a wrapping row, its item (a column around
    // `inner`), the item on the next line, and what follows the row.
    let wrapping = |inner: Props<'_>| {
        let bar = [("width", S("100%")), ("height", N(50.0))];
        let batch = commit(&[
            (2, ROOT_ID, &[("width", N(600.0))]),
            (
                3,
                2,
                &[("flexDirection", S("row")), ("flexWrap", S("wrap"))],
            ),
            (4, 3, &[("width", S("100%")), ("maxWidth", N(320.0))]),
            (5, 4, inner),
            (6, 3, &bar),
            (7, 2, &bar),
        ]);
        [3, 4, 6, 7].map(|id| {
            let frame = frame_of(&batch, id).unwrap();
            (frame.origin.y.0, frame.size.height.0)
        })
    };
    let max = ("maxHeight", N(320.0));
    let expected = [(0.0, 370.0), (0.0, 320.0), (320.0, 50.0), (370.0, 50.0)];
    let ratio = ("aspectRatio", N(0.75));
    assert_eq!(wrapping(&[("width", S("100%")), max, ratio]), expected);
    assert_eq!(wrapping(&[("height", N(427.0)), max]), expected);
    let grown = [("height", N(427.0)), ("flexGrow", N(1.0)), max];
    assert_eq!(wrapping(&grown), expected);

    let rigid = [("height", N(427.0)), max, ("marginTop", N(8.0))];
    let expected = [(0.0, 378.0), (0.0, 328.0), (328.0, 50.0), (378.0, 50.0)];
    assert_eq!(wrapping(&rigid), expected);

    // The width of a row as wide as its items, in a column 600 wide: each
    // item's style, and how wide what it holds is.
    let fitted = |items: &[(Props<'_>, f32)]| {
        let held: Vec<_> = items
            .iter()
            .map(|(_, width)| [("width", N(*width)), ("height", N(20.0))])
            .collect();
        let row = [("flexDirection", S("row")), ("alignSelf", S("flex-start"))];
        let mut nodes: Vec<(NodeId, NodeId, Props<'_>)> =
            vec![(2, ROOT_ID, &[("width", N(600.0))]), (3, 2, &row)];
        for (i, ((style, _), held)) in items.iter().zip(&held).enumerate() {
            let id = 4 + 2 * i as NodeId;
            nodes.push((id, 3, style));
            nodes.push((id + 1, id, held));
        }
        frame_of(&commit(&nodes), 3).unwrap().size.width.0
    };
    let (wide, narrow) = (("width", N(400.0)), ("maxWidth", N(100.0)));
    let (shrink, margin) = (("flexShrink", N(1.0)), ("marginLeft", N(8.0)));
    assert_eq!(fitted(&[(&[wide, narrow], 10.0)]), 100.0);
    assert_eq!(fitted(&[(&[wide, narrow, margin], 10.0)]), 108.0);
    // One that shrinks keeps its margin beside its maximum.
    let text = [shrink, ("maxWidth", N(300.0)), margin];
    assert_eq!(fitted(&[(&text, 297.0)]), 305.0);
    // One that grows from a basis and does not shrink counts for its basis,
    // whichever item has the maximum.
    let grown = [("flexBasis", N(200.0)), ("flexGrow", N(1.0))];
    let held = [grown[0], grown[1], ("maxWidth", N(300.0))];
    assert_eq!(fitted(&[(&held, 100.0)]), 200.0);
    let beside = [("maxWidth", N(120.0))];
    assert_eq!(fitted(&[(&grown, 100.0), (&beside, 80.0)]), 280.0);
    // An item out of the flow has no part in it.
    let aside = [("position", S("absolute")), ("maxWidth", N(240.0))];
    let basis = [("flexBasis", N(200.0)), shrink];
    let alone = fitted(&[(&basis, 100.0)]);
    assert_eq!(fitted(&[(&basis, 100.0), (&aside, 10.0)]), alone);

    // A maximum that is a percentage of a height the content gives is none.
    let grid = [
        ("display", S("grid")),
        ("gridTemplateRows", S("400px")),
        ("alignItems", S("flex-start")),
    ];
    let batch = commit(&[
        (2, ROOT_ID, &grid),
        (3, 2, &[]),
        (4, 3, &[("height", N(100.0)), ("maxHeight", S("50%"))]),
    ]);
    let heights = [3, 4].map(|id| frame_of(&batch, id).unwrap().size.height.0);
    assert_eq!(heights, [100.0, 100.0]);
}
