use super::*;

/// `items-baseline` uses the body text's root-strut baseline even when the
/// whole body is a smaller inline-code span.
#[test]
fn a_baseline_row_uses_the_body_texts_root_strut() {
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    for op in [
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        class_op(2, "flex-row items-baseline"),
        Op::Create {
            id: 3,
            tag: Tag::Text,
        },
        Op::SetStyle {
            id: 3,
            style: style(&[
                ("fontSize", StyleValue::Number(10.0)),
                ("lineHeight", StyleValue::Number(24.375)),
            ]),
            patch: Default::default(),
        },
        Op::CreateText {
            id: 4,
            text: "•".into(),
        },
        Op::Create {
            id: 5,
            tag: Tag::Text,
        },
        Op::SetStyle {
            id: 5,
            style: style(&[
                ("fontSize", StyleValue::Number(15.0)),
                ("lineHeight", StyleValue::Str("1.625")),
            ]),
            patch: Default::default(),
        },
        Op::Create {
            id: 6,
            tag: Tag::Text,
        },
        Op::SetStyle {
            id: 6,
            style: style(&[("fontSize", StyleValue::Str("0.9em"))]),
            patch: Default::default(),
        },
        Op::CreateText {
            id: 7,
            text: "`useState`".into(),
        },
        insert(3, 4),
        insert(6, 7),
        insert(5, 6),
        insert(2, 3),
        insert(2, 5),
        insert(ROOT_ID, 2),
    ] {
        c.apply(op).unwrap();
    }
    let batch = c.commit().unwrap();
    let top = |id| frame_of(&batch, id).map(|f| f.origin.y.0);
    // Approx's body baseline is 15 × 1.2 plus half of 24.375 - 15 × 1.2 =
    // 21.1875. The 10pt marker's is 18.1875, so it starts 3pt lower.
    assert_eq!(top(5), Some(0.0));
    assert!(
        (top(3).unwrap() - 3.0).abs() < 0.001,
        "marker top {:?}",
        top(3)
    );
}

/// A text in a scroll view is measured by an estimate until it gets its
/// view, and gives no baseline while it is. One whose size the measure
/// cache already knows (the same text and style measured elsewhere, as
/// before switching tabs) was not estimated, yet its baseline was still
/// left out: made, it must give it, so an `items-baseline` row lines it up
/// with a sibling measured for real (#5238).
#[test]
fn a_cached_text_in_a_scroll_view_gives_its_baseline_once_made() {
    // The tops of a 12pt label (5) and a 19pt value (7) in an
    // `items-baseline` row (4) of a scroll view (2), seeded or not (the
    // label's text and style measured once outside it, or nothing).
    let tops = |seed: bool| {
        let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
        let insert = |parent, child| Op::Insert {
            parent,
            child,
            before: None,
        };
        let label = |id| {
            [
                Op::Create { id, tag: Tag::Text },
                class_op(id, "text-[12px]"),
                Op::CreateText {
                    id: id + 1,
                    text: "Label".into(),
                },
                insert(id, id + 1),
            ]
        };
        if seed {
            // The same row out of a scroll view, and out of flow: the
            // scroll view stands where it does unseeded.
            let row = [
                Op::Create {
                    id: 19,
                    tag: Tag::View,
                },
                class_op(19, "absolute flex-row items-baseline"),
                insert(19, 20),
                insert(ROOT_ID, 19),
            ];
            apply(&mut c, label(20).into_iter().chain(row).collect());
            c.commit().unwrap();
        }
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            style_op(2, &[("height", StyleValue::Number(200.0))]),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "flex-row items-baseline"),
        ];
        ops.extend(label(5));
        ops.extend([
            Op::Create {
                id: 7,
                tag: Tag::Text,
            },
            class_op(7, "text-[19px]"),
            Op::CreateText {
                id: 8,
                text: "Value".into(),
            },
            insert(7, 8),
            insert(4, 5),
            insert(4, 7),
            insert(2, 4),
            insert(ROOT_ID, 2),
        ]);
        apply(&mut c, ops);
        for _ in 0..4 {
            c.commit();
        }
        let top = |c: &mut Core<_>, id| c.measure(id).unwrap().frame.origin.y.0;
        (top(&mut c, 5), top(&mut c, 7))
    };
    let fresh = tops(false);
    // On the value's baseline (19 x 0.95 below its top), the label (12 x
    // 0.95 below its own) stands 6.65 lower; by their bottom edges (heights
    // 23.75 and 15) it would stand 8.75 lower.
    assert!((fresh.0 - fresh.1 - 6.65).abs() < 0.5, "{fresh:?}");
    assert_eq!(tops(true), fresh);
}

#[test]
fn percentage_line_heights_inherit_as_computed_lengths() {
    for (leading, expected) in [
        ("leading-[150%]", 30.0),
        ("leading-[1.5em]", 30.0),
        ("leading-[1.5]", 15.0),
    ] {
        let mut c = core();
        for (id, classes, parent) in [
            (2, format!("text-[20px] {leading}"), ROOT_ID),
            (3, "text-[10px]".to_owned(), 2),
        ] {
            c.apply(Op::Create { id, tag: Tag::Text }).unwrap();
            c.apply(class_op(id, &classes)).unwrap();
            c.apply(Op::Insert {
                parent,
                child: id,
                before: None,
            })
            .unwrap();
        }
        c.apply(Op::CreateText {
            id: 4,
            text: "small".to_owned(),
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: 3,
            child: 4,
            before: None,
        })
        .unwrap();
        let batch = c.commit().unwrap();
        let text = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: 2, text, .. } => Some(text),
                _ => None,
            })
            .unwrap();
        assert_eq!(text.spans[0].style.line_height, px(expected), "{leading}");
    }
}

#[test]
fn physical_text_alignment_survives_a_descendants_direction_change() {
    let mut c = core();
    view_with_classes(&mut c, 2, "text-left");
    c.apply(Op::Create {
        id: 3,
        tag: Tag::Text,
    })
    .unwrap();
    c.apply(style_op(3, &[("direction", StyleValue::Str("rtl"))]))
        .unwrap();
    c.apply(Op::CreateText {
        id: 4,
        text: "aligned".into(),
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: 3,
        child: 4,
        before: None,
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: 2,
        child: 3,
        before: None,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    let align = batch.items.iter().find_map(|i| match i {
        MountItem::Text { id: 3, text, .. } => Some(text.align),
        _ => None,
    });
    assert_eq!(align, Some(TextAlign::Left));
}

#[test]
fn a_fixed_text_span_can_return_to_its_inline_parent() {
    let mut c = core();
    add(&mut c, 2, Tag::Text, ROOT_ID, &[]);
    add(&mut c, 3, Tag::Text, 2, &[]);
    c.commit();
    assert!(c.nodes[c.key(3).unwrap() as usize].inline);
    c.apply(class_op(3, "fixed top-0 left-0 w-[40px] h-[20px]"))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(inserts(&batch).contains(&(ROOT_ID, 3, None)));
    assert_eq!(c.measure(3).unwrap().page, point(px(0.0), px(0.0)));
    c.apply(class_op(3, "relative")).unwrap();
    c.commit();
    let node = &c.nodes[c.key(3).unwrap() as usize];
    assert!(node.inline);
    assert!(node.layout.is_none());
}

#[test]
fn a_span_moved_out_of_its_text_is_laid_out_with_its_style() {
    let mut c = core();
    add(&mut c, 2, Tag::Text, ROOT_ID, &[]);
    add(
        &mut c,
        3,
        Tag::Text,
        2,
        &[("width", StyleValue::Number(40.0))],
    );
    c.commit();
    assert!(c.nodes[c.key(3).unwrap() as usize].layout.is_none());
    // Styled while a span, then a block of its own.
    c.apply(style_op(3, &[("width", StyleValue::Number(60.0))]))
        .unwrap();
    let insert = |c: &mut Core<FakeEngine>, parent| {
        c.apply(Op::Insert {
            parent,
            child: 3,
            before: None,
        })
        .unwrap();
        c.commit();
    };
    insert(&mut c, ROOT_ID);
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(60.0));
    // A span again, and a block again, with the style it had as a block.
    insert(&mut c, 2);
    assert!(c.nodes[c.key(3).unwrap() as usize].layout.is_none());
    insert(&mut c, ROOT_ID);
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(60.0));
}

#[test]
fn culled_text_is_estimated_and_measured_once_it_comes_near() {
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
    for i in 0..60u32 {
        let id = 10 + 2 * i;
        ops.extend([
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: id + 1,
                text: format!("Row {i}"),
            },
            Op::Insert {
                parent: id,
                child: id + 1,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // Only the texts near the viewport (0..100, a viewport around it) are
    // measured by the engine; the rest are estimated.
    let made = created_in(&batch).len() - 1;
    assert!(made < 30, "{made} texts made");
    let measured = c.text_engine.measures.get() as usize;
    assert!(measured < 40, "{measured} of 60 measured");
    // What is made is laid out at its measured size, 16 a line.
    assert_eq!(frame_of(&batch, 10), Some(rect(0.0, 0.0, 320.0, 16.0)));
    assert_eq!(frame_of(&batch, 12), Some(rect(0.0, 16.0, 320.0, 16.0)));
    // Scrolled to the end: the texts there are measured as they come.
    c.set_scroll_offset(2, point(Points::ZERO, Points(900.0)), 0);
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&(10 + 2 * 59)));
    assert_eq!(
        frame_of(&batch, 10 + 2 * 59).map(|f| f.size.height),
        Some(Points(16.0))
    );
}

#[test]
fn a_text_that_measures_as_before_lays_nothing_out_again() {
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
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 5,
                text: "9.07".into(),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("width", StyleValue::Number(10.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let first = c.commit().unwrap();
    let after = frame_of(&first, 6).unwrap().origin.x;
    let root = c.nodes[c.root as usize].layout.unwrap();
    // As wide as before (the tests' engine gives each character one width):
    // nothing to lay out again, the text mounted again.
    c.apply(Op::SetText {
        id: 5,
        text: "9.14".into(),
    })
    .unwrap();
    c.flush_dirty();
    assert!(!c.needs_layout && !c.layout.dirty(root));
    let batch = c.commit().unwrap();
    assert!(
        matches!(&batch.items[..], [MountItem::Text { id: 4, text, .. }] if text.text == "9.14")
    );
    // Wider: laid out again, and its sibling moves.
    c.apply(Op::SetText {
        id: 5,
        text: "+9.21".into(),
    })
    .unwrap();
    c.flush_dirty();
    assert!(c.needs_layout && c.layout.dirty(root));
    let batch = c.commit().unwrap();
    assert!(frame_of(&batch, 4).is_some());
    assert!(frame_of(&batch, 6).unwrap().origin.x > after);
}

#[test]
fn a_text_narrower_or_wider_within_its_box_lays_nothing_out_again() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 5,
                text: "Row 1".into(),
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
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let root = c.nodes[c.root as usize].layout.unwrap();
    // Stretched across the column, its lines wider within the box: only
    // its overflow inside the box changed, which adds nothing to its
    // parent's.
    c.apply(Op::SetText {
        id: 5,
        text: "Row 12".into(),
    })
    .unwrap();
    c.flush_dirty();
    assert!(!c.needs_layout && !c.layout.dirty(root));
    let batch = c.commit().unwrap();
    assert!(matches!(&batch.items[..], [MountItem::Text { id: 4, .. }]));
    // Past a box it cannot wrap in: its overflow leaves the box, and its
    // parent's grows.
    c.apply(class_op(4, "w-20 whitespace-nowrap")).unwrap();
    c.commit().unwrap();
    c.apply(Op::SetText {
        id: 5,
        text: "Row 123456789".into(),
    })
    .unwrap();
    c.flush_dirty();
    assert!(c.needs_layout && c.layout.dirty(root));
}

#[test]
fn text_a_scroll_makes_as_it_was_estimated_lays_nothing_out_again() {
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
    for i in 0..200u32 {
        let id = 10 + 2 * i;
        ops.extend([
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: id + 1,
                text: format!("Row {i}"),
            },
            Op::Insert {
                parent: id,
                child: id + 1,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    // The rows far down were estimated a line high in their style's real
    // line height (16 in the tests' engine): made as the scroll comes, each
    // measures as estimated, and nothing is laid out again.
    c.layout.computed = 0;
    for step in 1..=20 {
        c.set_scroll_offset(2, point(Points::ZERO, Points(50.0 * step as f32)), 0);
        let batch = c.commit().unwrap();
        for id in created_in(&batch) {
            let i = (id - 10) / 2;
            assert_eq!(
                frame_of(&batch, id),
                Some(rect(0.0, 16.0 * i as f32, 320.0, 16.0)),
                "row {i}"
            );
        }
    }
    assert_eq!(c.layout.computed, 0);
}

/// Culled `items-baseline` rows whose single-style texts match their cached
/// sample baseline lay nothing out again as scrolling materializes them.
#[test]
fn baseline_rows_a_scroll_makes_as_estimated_lay_nothing_out_again() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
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
    for i in 0..200u32 {
        let row = 10 + 5 * i;
        let label = row + 1;
        let label_run = row + 2;
        let value = row + 3;
        let value_run = row + 4;
        ops.extend([
            Op::Create {
                id: row,
                tag: Tag::View,
            },
            class_op(row, "flex-row items-baseline"),
            Op::Create {
                id: label,
                tag: Tag::Text,
            },
            class_op(label, "w-[80px] text-[12px]"),
            Op::CreateText {
                id: label_run,
                text: format!("L{i}"),
            },
            Op::Insert {
                parent: label,
                child: label_run,
                before: None,
            },
            Op::Create {
                id: value,
                tag: Tag::Text,
            },
            class_op(value, "flex-1 text-[19px]"),
            Op::CreateText {
                id: value_run,
                text: format!("V{i}"),
            },
            Op::Insert {
                parent: value,
                child: value_run,
                before: None,
            },
            Op::Insert {
                parent: row,
                child: label,
                before: None,
            },
            Op::Insert {
                parent: row,
                child: value,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: row,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c.commit().unwrap();

    c.layout.computed = 0;
    for step in 1..=20 {
        c.set_scroll_offset(2, point(Points::ZERO, Points(50.0 * step as f32)), 0);
        let batch = c.commit().unwrap();
        assert!(
            !batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::ScrollBy { id: 2, .. })),
            "step {step} should not emit ScrollBy when baseline matched estimate"
        );
    }
    assert_eq!(c.layout.computed, 0);
    // Spot-check a scrolled-in row's baseline alignment (19 * 0.95 - 12 * 0.95 = 6.65).
    let label_y = c.measure(10 + 5 * 40 + 1).unwrap().frame.origin.y.0;
    let value_y = c.measure(10 + 5 * 40 + 3).unwrap().frame.origin.y.0;
    assert!(
        (label_y - value_y - 6.65).abs() < 0.5,
        "label={label_y}, value={value_y}"
    );
}

/// Once `MeasureCache::lines` reaches capacity, deferred baseline estimation
/// skips preparing one-character samples for uncached overflow styles instead
/// of re-preparing on every call, while still computing their real baseline
/// once materialized.
#[test]
fn deferred_baseline_does_not_reprepare_samples_past_line_cache_cap() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 200.0));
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
        Op::Create {
            id: 3,
            tag: Tag::View,
        },
        style_op(3, &[("height", StyleValue::Number(600.0))]),
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
    ];
    // 32 distinct styles fill `MeasureCache::lines` (LINES = 32); add 6 more
    // rows in a 33rd style (`44px`) that cannot fit in `lines`.
    for i in 0..38u32 {
        let row = 10 + 3 * i;
        let text = row + 1;
        let run = row + 2;
        let font = if i < 32 { 10.0 + i as f32 } else { 44.0 };
        ops.extend([
            Op::Create {
                id: row,
                tag: Tag::View,
            },
            class_op(row, "flex-row items-baseline"),
            Op::Create {
                id: text,
                tag: Tag::Text,
            },
            style_op(
                text,
                &[
                    ("width", StyleValue::Number(100.0)),
                    ("fontSize", StyleValue::Number(font)),
                ],
            ),
            Op::CreateText {
                id: run,
                text: format!("Row {i}"),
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
            Op::Insert {
                parent: 2,
                child: row,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    // 32 cached styles (1 prepare for `line_height` + 1 lazy prepare for
    // `estimated_baseline` = 64) plus 6 `line_height` prepares for the
    // overflow rows = 70; `estimated_baseline` must add 0 prepares past cap.
    assert_eq!(c.work_counts().text_prepares, 70);
}

#[test]
fn span_test_ids_reuse_fitted_and_hidden_layouts() {
    for (fit, hidden) in [(true, false), (false, true)] {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            style_op(
                2,
                &[
                    ("width", StyleValue::Number(30.0)),
                    ("height", StyleValue::Number(16.0)),
                    ("fontSize", StyleValue::Number(20.0)),
                ],
            ),
            Op::SetProp {
                id: 2,
                prop: Prop::AdjustsFontSizeToFit(fit),
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 6,
                text: "long enough to shrink".into(),
            },
            Op::Insert {
                parent: 4,
                child: 6,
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
        ];
        if hidden {
            ops.push(style_op(2, &[("display", StyleValue::Str("none"))]));
        }
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        let (old_text, old_layout) = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text {
                    id: 2,
                    text,
                    layout,
                    ..
                } => Some((text.clone(), layout.clone())),
                _ => None,
            })
            .unwrap();
        let counts = (
            c.text_engine.prepares.get(),
            c.text_engine.layouts.get(),
            c.text_engine.measures.get(),
        );
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 4,
                prop: Prop::TestId(Some("cached".into())),
            }],
        );
        let batch = c.commit().unwrap();
        let (text, layout) = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text {
                    id: 2,
                    text,
                    layout,
                    ..
                } => Some((text, layout)),
                _ => None,
            })
            .unwrap();
        assert_eq!(text.test_ids[0].test_id.as_ref(), "cached");
        assert_eq!(
            text.spans, old_text.spans,
            "keep the actual drawn font size"
        );
        assert!(Arc::ptr_eq(&old_layout.0, &layout.0));
        assert_eq!(
            (
                c.text_engine.prepares.get(),
                c.text_engine.layouts.get(),
                c.text_engine.measures.get()
            ),
            counts
        );
    }
}

#[test]
fn a_links_href_reaches_the_spans_a_fitted_text_draws() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            style_op(
                2,
                &[
                    ("width", StyleValue::Number(30.0)),
                    ("height", StyleValue::Number(16.0)),
                    ("fontSize", StyleValue::Number(20.0)),
                ],
            ),
            Op::SetProp {
                id: 2,
                prop: Prop::AdjustsFontSizeToFit(true),
            },
            // A link: a span taking presses.
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::Listen {
                id: 4,
                event: EventKind::Press,
                enabled: true,
            },
            Op::CreateText {
                id: 6,
                text: "long enough to shrink".into(),
            },
            Op::Insert {
                parent: 4,
                child: 6,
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
    let text_of = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text {
                id: 2,
                text,
                layout,
                ..
            } => Some((text.clone(), layout.clone())),
            _ => None,
        })
    };
    let (old_text, old_layout) = text_of(&c.commit().unwrap()).unwrap();
    assert_eq!(old_text.links.len(), 1);
    assert_eq!(old_text.link_hrefs, []);
    let counts = (
        c.text_engine.prepares.get(),
        c.text_engine.layouts.get(),
        c.text_engine.measures.get(),
    );
    // Its `href` given: the drawn (shrunk) spans take it, as they take a
    // test id, laid out as they were.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 4,
            prop: Prop::Href(Some("https://example.com/fitted".into())),
        }],
    );
    let (text, layout) = text_of(&c.commit().unwrap()).unwrap();
    assert_eq!(text.link_href(0), Some("https://example.com/fitted"));
    assert_eq!(
        text.spans, old_text.spans,
        "keep the actual drawn font size"
    );
    assert!(Arc::ptr_eq(&old_layout.0, &layout.0));
    assert_eq!(
        (
            c.text_engine.prepares.get(),
            c.text_engine.layouts.get(),
            c.text_engine.measures.get()
        ),
        counts
    );
}

#[test]
fn a_follower_spans_its_target_along_its_parents_row() {
    let mut c = core();
    follow_row(&mut c, false);
    let batch = c.commit().unwrap();
    // Across the row, its style: at the bottom, 2 high. Along it, 6: after
    // the padding and 4.
    assert_eq!(frame_of(&batch, 8), Some(rect(60.0, 28.0, 70.0, 2.0)));
    let placed = animated_frames(&batch).iter().filter(|f| f.0 == 8).count();
    assert_eq!(placed, 1, "one frame, the followed one: {:?}", batch.items);
}

/// A text whose box takes its width from its content is no narrower than
/// its longest word, as CSS's fit-content: in less room than that, from
/// none to a few points, its words stay whole (#5252).
#[test]
fn a_text_sized_by_its_content_keeps_its_longest_word() {
    let inset = |left: f32| {
        [
            ("position", StyleValue::Str("absolute")),
            ("top", StyleValue::Number(24.0)),
            ("left", StyleValue::Number(left)),
        ]
    };
    for left in [48.0, -1.0, -8.0, -20.0] {
        // In 0, 1, 8 and 20 points of room.
        assert_eq!(
            text_in_empty_view("event", &inset(left)),
            size_pt(40.0, 16.0),
            "left {left}"
        );
        assert_eq!(
            text_in_empty_view("hello world", &inset(left)),
            size_pt(40.0, 32.0),
            "left {left}"
        );
    }
    // Room for a word: the lines break at it as before.
    assert_eq!(
        text_in_empty_view("hello world", &inset(-60.0)),
        size_pt(40.0, 32.0)
    );
    // Room for all of it: one line.
    assert_eq!(
        text_in_empty_view("hello world", &inset(-200.0)),
        size_pt(88.0, 16.0)
    );
}

/// A box given a width narrower than a word keeps it, and the word breaks
/// between characters in it; so does a maximum width narrower than the
/// word, which the text's box takes.
#[test]
fn a_text_given_a_width_breaks_a_longer_word_in_it() {
    let abs = |key: &'static str, width: f32| {
        [
            ("position", StyleValue::Str("absolute")),
            ("left", StyleValue::Number(48.0)),
            (key, StyleValue::Number(width)),
        ]
    };
    // Two characters a line: "ev", "en", "t".
    assert_eq!(
        text_in_empty_view("event", &abs("width", 16.0)),
        size_pt(16.0, 48.0)
    );
    assert_eq!(
        text_in_empty_view("event", &abs("maxWidth", 16.0)),
        size_pt(16.0, 48.0)
    );
    // A maximum width wider than the word does not widen it.
    assert_eq!(
        text_in_empty_view("event", &abs("maxWidth", 100.0)),
        size_pt(40.0, 16.0)
    );
}

/// A text that grows (streamed in), or changes otherwise, has the longest
/// word it would have walked from its start: words cut by a chunk, new
/// paragraphs, scripts without spaces, runs restyled or edited.
#[test]
fn a_growing_text_finds_the_longest_word_a_fresh_one_does() {
    let indent = Points(16.0);
    let steps: &[&[&[(&str, f32)]]] = &[
        &[
            &[("the quick ", 10.0)],
            &[("the quick brown fox jum", 10.0)],
            &[("the quick brown fox jumped over\n", 10.0)],
            &[("the quick brown fox jumped over\na lazy", 10.0)],
            &[("the quick brown fox jumped over\na lazy dog", 10.0)],
        ],
        &[
            &[("你好", 16.0)],
            &[("你好世界和平", 16.0)],
            &[("你好世界和平。再见", 16.0)],
        ],
        &[
            &[("He said \"", 10.0)],
            &[("He said \"wait\" (", 10.0)],
            &[("He said \"wait\" (no) — x)", 10.0)],
        ],
        &[
            &[("small words ", 10.0)],
            &[("small words ", 10.0), ("BIG", 40.0)],
            &[("small words ", 10.0), ("BIGGER", 40.0)],
            &[("small words ", 10.0), ("BIGGER", 40.0), (" tail", 10.0)],
        ],
        // Not extensions: restyled, edited, cut.
        &[
            &[("abc defgh ij", 10.0)],
            &[("abc defgh ij", 30.0)],
            &[("abc xy ij kl", 30.0)],
            &[("abc", 30.0)],
            &[("abc defghijkl", 30.0)],
        ],
    ];
    for sequence in steps {
        let mut cx = TextContext::new(sized_runs(sequence[0]));
        cx.options = crate::TextOptions::default().indent(indent);
        let engine = HalfEmEngine::default();
        let mut cache = MeasureCache::default();
        for runs in *sequence {
            // As the core changes a text's content (`min_content` dropped).
            cx.text = sized_runs(runs);
            cx.min_content = None;
            let text = cx.text.clone();
            assert_eq!(
                min_content_width(&engine, &mut cache, &mut cx),
                fresh_min_content(&text, indent),
                "{runs:?}"
            );
        }
    }
}

/// A streamed text measures only the words a chunk brings (and the one it
/// may have cut), not every word again: even with no measure kept from
/// before, each chunk costs as much as it is long.
#[test]
fn a_streamed_text_walks_only_its_new_words() {
    let engine = HalfEmEngine::default();
    let mut text = String::new();
    let mut cx = TextContext::new(sized_runs(&[("", 10.0)]));
    for chunk in 0..50 {
        for word in 0..6 {
            text.push_str(&format!("w{chunk}x{word} "));
        }
        cx.text = sized_runs(&[(&text, 10.0)]);
        cx.min_content = None;
        let before = engine.measures.get();
        // A fresh cache: a walk from the start would measure every word.
        let width = min_content_width(&engine, &mut MeasureCache::default(), &mut cx);
        assert!(
            engine.measures.get() - before <= 7,
            "chunk {chunk}: {} measures",
            engine.measures.get() - before
        );
        assert_eq!(width, fresh_min_content(&cx.text.clone(), Points::ZERO));
    }
}

/// A text that fits its room unbroken is measured once and kept for that
/// room, as without the floor, its words not looked up; one that does not
/// has its words measured, once per content.
#[test]
fn a_fitting_text_measures_no_word_of_its_own() {
    let engine = WordsEngine::default();
    let mut cache = MeasureCache::default();
    let mut cx = styled_words("hello world");
    assert_eq!(
        fit_content_width(&engine, &mut cache, &mut cx, 200.0, None),
        200.0
    );
    assert_eq!(engine.measures.get(), 1);
    assert_eq!(cx.min_content, None);
    // Measured in its room next, as the layout does: already known.
    assert_eq!(
        measure_text(&engine, &mut cache, &mut cx, Some(200.0)),
        size_pt(88.0, 16.0)
    );
    assert_eq!(engine.measures.get(), 1);
    // 88 points do not fit in 30: the words (40 each) are measured.
    assert_eq!(
        fit_content_width(&engine, &mut cache, &mut cx, 30.0, None),
        40.0
    );
    assert_eq!(cx.min_content, Some(Points(40.0)));
    let measures = engine.measures.get();
    assert_eq!(
        fit_content_width(&engine, &mut cache, &mut cx, 50.0, None),
        50.0
    );
    assert_eq!(
        fit_content_width(&engine, &mut cache, &mut cx, 10.0, Some(24.0)),
        24.0
    );
    assert_eq!(engine.measures.get(), measures, "known from then on");
    // Measured whole with no limit already (88): in more room than that,
    // nothing more is measured.
    let engine = WordsEngine::default();
    let mut cx = styled_words("hello world");
    measure_text(&engine, &mut MeasureCache::default(), &mut cx, None);
    assert_eq!(
        fit_content_width(&engine, &mut MeasureCache::default(), &mut cx, 100.0, None),
        100.0
    );
    assert_eq!(engine.measures.get(), 1);
}

/// A narrower width that still holds the widest line needs no typesetting,
/// and neither does a wider one measured ahead of a growing width.
#[test]
fn a_text_is_typeset_only_when_its_line_breaks_may_change() {
    let engine = WordsEngine {
        greedy: true,
        ..WordsEngine::default()
    };
    let mut cache = MeasureCache::default();
    // Two lines at 100: "aaaaaaaaaa" (80) and "bbbbbbbbbb" (80).
    let mut cx = words_context("aaaaaaaaaa bbbbbbbbbb", 0);
    measure_text(&engine, &mut cache, &mut cx, Some(100.0));
    assert_eq!(engine.measures.get(), 1);
    measure_text(&engine, &mut cache, &mut cx, Some(90.0));
    measure_text(&engine, &mut cache, &mut cx, Some(80.0));
    assert_eq!(engine.measures.get(), 1, "the widest line still fits");
    measure_text(&engine, &mut cache, &mut cx, Some(79.0));
    assert_eq!(engine.measures.get(), 2, "the widest line does not fit");

    // Growing: one measurement covers the next widths.
    let mut cache = MeasureCache::default();
    let mut cx = words_context("aaaaaaaaaa bbbbbbbbbb", 0);
    measure_text(&engine, &mut cache, &mut cx, Some(100.0));
    let before = engine.measures.get();
    measure_text(&engine, &mut cache, &mut cx, Some(102.0));
    assert_eq!(engine.measures.get(), before + 1);
    measure_text(&engine, &mut cache, &mut cx, Some(104.0));
    measure_text(&engine, &mut cache, &mut cx, Some(108.0));
    assert_eq!(engine.measures.get(), before + 1, "measured ahead");
}

/// Another width of the same left-aligned lines keeps the layout; anything
/// that moves or breaks a line does not.
#[test]
fn only_the_same_lines_at_the_left_keep_their_layout() {
    let engine = WordsEngine {
        greedy: true,
        ..WordsEngine::default()
    };
    let check = |text: AttributedText, to: f32, height: f32| {
        let mut cache = MeasureCache::default();
        let mut cx = TextContext::<String>::new(Arc::new(text));
        // Two lines of 80 at 100.
        measure_text(&engine, &mut cache, &mut cx, Some(100.0));
        let laid = LaidText {
            content: rect(0.0, 0.0, 100.0, 32.0),
            layout: TextLayout(Arc::new(())),
            text: cx.text.clone(),
            shared: None,
        };
        keeps_lines(&cx, &laid, size_pt(to, height))
    };
    let text = |align, writing_direction, text: &str| AttributedText {
        text: text.into(),
        align,
        writing_direction,
        ..AttributedText::default()
    };
    let plain = "aaaaaaaaaa bbbbbbbbbb";
    assert!(check(text(TextAlign::Auto, None, plain), 80.0, 32.0));
    assert!(check(text(TextAlign::Left, None, plain), 90.0, 32.0));
    assert!(
        !check(text(TextAlign::Auto, None, plain), 79.0, 32.0),
        "breaks"
    );
    assert!(
        !check(text(TextAlign::Auto, None, plain), 90.0, 40.0),
        "taller"
    );
    assert!(!check(text(TextAlign::Center, None, plain), 90.0, 32.0));
    assert!(!check(text(TextAlign::Right, None, plain), 90.0, 32.0));
    assert!(!check(text(TextAlign::Justify, None, plain), 90.0, 32.0));
    assert!(!check(text(TextAlign::Auto, Some(true), plain), 90.0, 32.0));
    let arabic = "aaaaaaaa\u{0627} bbbbbbbbb";
    assert!(!check(text(TextAlign::Auto, None, arabic), 90.0, 32.0));
}

/// During a burst of resizes, text far below the screen keeps its height and
/// catches up when the burst ends; text near the screen follows every width.
#[test]
fn far_text_catches_up_when_a_resize_ends() {
    let mut c = Core::new(
        WordsEngine {
            greedy: true,
            ..WordsEngine::default()
        },
        size_pt(200.0, 100.0),
    );
    // Different words: the same ones would be measured once for both.
    let text = |id, content, words: &str| {
        vec![
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: content,
                text: words.into(),
            },
            Op::Insert {
                parent: id,
                child: content,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        Op::Insert {
            parent: 1,
            child: 2,
            before: None,
        },
    ];
    ops.extend(text(3, 4, "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd"));
    ops.extend([
        Op::Create {
            id: 5,
            tag: Tag::View,
        },
        style_op(5, &[("height", StyleValue::Number(2000.0))]),
        Op::Insert {
            parent: 2,
            child: 5,
            before: None,
        },
    ]);
    ops.extend(text(6, 7, "eeeeeeeeee ffffffffff gggggggggg hhhhhhhhhh"));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).unwrap().size.height, Points(32.0));
    assert_eq!(frame_of(&batch, 6).unwrap().size.height, Points(32.0));

    c.set_resizing(true);
    c.set_viewport(size_pt(90.0, 100.0));
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 3).unwrap().size.height,
        Points(64.0),
        "follows the width"
    );
    assert_eq!(
        frame_of(&batch, 6).unwrap().size.height,
        Points(32.0),
        "waits"
    );

    c.set_resizing(false);
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 6).unwrap().size.height,
        Points(64.0),
        "caught up"
    );
}

/// Engines that do not say they break lines greedily, and limits on lines,
/// are measured at every width.
#[test]
fn only_greedy_lines_without_a_limit_share_measurements() {
    let plain = WordsEngine::default();
    let mut cache = MeasureCache::default();
    let mut cx = words_context("aaaaaaaaaa bbbbbbbbbb", 0);
    measure_text(&plain, &mut cache, &mut cx, Some(100.0));
    measure_text(&plain, &mut cache, &mut cx, Some(90.0));
    assert_eq!(plain.measures.get(), 2);

    let greedy = WordsEngine {
        greedy: true,
        ..WordsEngine::default()
    };
    let mut cache = MeasureCache::default();
    let mut cx = words_context("aaaaaaaaaa bbbbbbbbbb", 1);
    measure_text(&greedy, &mut cache, &mut cx, Some(100.0));
    measure_text(&greedy, &mut cache, &mut cx, Some(90.0));
    assert_eq!(greedy.measures.get(), 2);
}

#[test]
fn a_deferred_cached_text_in_a_baseline_row_computes_its_first_baseline() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let text_ops = |id, text_id, size: f32, content: &str| {
        [
            Op::Create { id, tag: Tag::Text },
            Op::SetStyle {
                id,
                style: style(&[("fontSize", StyleValue::Number(size))]),
                patch: Default::default(),
            },
            Op::CreateText {
                id: text_id,
                text: content.into(),
            },
            insert(id, text_id),
        ]
    };

    // First commit warms `MeasureCache` inside a `flex-row items-baseline`
    // container so max-width queries (`None` and child widths) match what rows
    // inside the scroll view will ask.
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        class_op(2, "flex-row items-baseline"),
    ];
    ops.extend(text_ops(3, 4, 20.0, "Cached"));
    ops.extend(text_ops(5, 6, 30.0, "Title"));
    ops.extend(text_ops(7, 8, 10.0, "Small"));
    ops.extend([insert(2, 3), insert(2, 5), insert(2, 7), insert(ROOT_ID, 2)]);
    apply(&mut c, ops);
    c.commit().unwrap();
    c.apply(Op::Remove {
        parent: ROOT_ID,
        child: 2,
    })
    .unwrap();

    // Now mount a scroll view (`height = 100`) with three `items-baseline` rows:
    // - Row 1 (in viewport): `MeasureCache`-hitting `"Cached"` (20 pt) beside uncached `"Fresh"` (20 pt).
    // - Row 2 (in viewport): `MeasureCache`-hitting `"Title"` (30 pt) beside `MeasureCache`-hitting `"Small"` (10 pt).
    // - Row 3 (after a 600 pt spacer, initially culled): `"Cached"` (20 pt) beside uncached `"Other"` (20 pt).
    let mut ops = vec![
        Op::Create {
            id: 10,
            tag: Tag::Scroll,
        },
        style_op(10, &[("height", StyleValue::Number(100.0))]),
        Op::Create {
            id: 11,
            tag: Tag::View,
        },
        class_op(11, "flex-row items-baseline"),
        Op::Create {
            id: 21,
            tag: Tag::View,
        },
        class_op(21, "flex-row items-baseline"),
        Op::Create {
            id: 30,
            tag: Tag::View,
        },
        style_op(30, &[("height", StyleValue::Number(600.0))]),
        Op::Create {
            id: 31,
            tag: Tag::View,
        },
        class_op(31, "flex-row items-baseline"),
    ];
    ops.extend(text_ops(12, 13, 20.0, "Cached"));
    ops.extend(text_ops(14, 15, 20.0, "Fresh"));
    ops.extend(text_ops(22, 23, 30.0, "Title"));
    ops.extend(text_ops(24, 25, 10.0, "Small"));
    ops.extend(text_ops(32, 33, 20.0, "Cached"));
    ops.extend(text_ops(34, 35, 20.0, "Other"));
    ops.extend([
        insert(11, 12),
        insert(11, 14),
        insert(21, 22),
        insert(21, 24),
        insert(31, 32),
        insert(31, 34),
        insert(10, 11),
        insert(10, 21),
        insert(10, 30),
        insert(10, 31),
        insert(ROOT_ID, 10),
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 12).map(|f| f.origin.y.0), Some(0.0));
    assert_eq!(frame_of(&batch, 14).map(|f| f.origin.y.0), Some(0.0));
    assert_eq!(frame_of(&batch, 11).map(|f| f.size.height.0), Some(25.0));
    assert_eq!(frame_of(&batch, 22).map(|f| f.origin.y.0), Some(0.0));
    assert_eq!(frame_of(&batch, 24).map(|f| f.origin.y.0), Some(19.0));

    // Scroll to row 3 so culling un-defers `"Cached"` and `"Other"`.
    c.set_scroll_offset(10, point(Points::ZERO, Points(600.0)), 0);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 32).map(|f| f.origin.y.0), Some(0.0));
    assert_eq!(frame_of(&batch, 34).map(|f| f.origin.y.0), Some(0.0));
    assert_eq!(frame_of(&batch, 31).map(|f| f.size.height.0), Some(25.0));
}

#[test]
fn baseline_caches_invalidate_across_style_changes_moves_and_fixed_wrappers() {
    let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let view = |id| Op::Create { id, tag: Tag::View };
    let text = |id, raw, size: f32, body: &str| {
        [
            Op::Create { id, tag: Tag::Text },
            Op::SetStyle {
                id,
                style: style(&[("fontSize", StyleValue::Number(size))]),
                patch: Default::default(),
            },
            Op::CreateText {
                id: raw,
                text: body.into(),
            },
            insert(id, raw),
        ]
    };
    // Row 2 starts as flex-end so every descendant caches with Aligned::Edges:
    // - 3: 30pt text (baseline 28.5, height 37.5)
    // - 5 -> 6: wrapped 10pt text (baseline 9.5, height 12.5)
    // - 8: fixed-height 10pt text (height 20, baseline 9.5)
    // - 10 -> 11: fixed-size flex box (40x20, flexShrink: 0) wrapping 10pt text (baseline 9.5)
    // Row 20 is another flex-end row holding a wrapped 10pt text (21 -> 22) that will be moved into Row 2.
    let mut ops = vec![
        view(2),
        style_op(
            2,
            &[
                ("flexDirection", StyleValue::Str("row")),
                ("alignItems", StyleValue::Str("flex-end")),
            ],
        ),
        view(5),
        view(10),
        style_op(
            10,
            &[
                ("width", StyleValue::Number(40.0)),
                ("height", StyleValue::Number(20.0)),
                ("flexShrink", StyleValue::Number(0.0)),
            ],
        ),
        view(20),
        style_op(
            20,
            &[
                ("flexDirection", StyleValue::Str("row")),
                ("alignItems", StyleValue::Str("flex-end")),
            ],
        ),
        view(21),
    ];
    ops.extend(text(3, 4, 30.0, "Big"));
    ops.extend(text(6, 7, 10.0, "Wrap"));
    ops.extend([
        Op::Create {
            id: 8,
            tag: Tag::Text,
        },
        style_op(
            8,
            &[
                ("fontSize", StyleValue::Number(10.0)),
                ("height", StyleValue::Number(20.0)),
            ],
        ),
        Op::CreateText {
            id: 9,
            text: "Fix".into(),
        },
        insert(8, 9),
    ]);
    ops.extend(text(11, 12, 10.0, "Box"));
    ops.extend(text(22, 23, 10.0, "Moved"));
    ops.extend([
        insert(5, 6),
        insert(10, 11),
        insert(2, 3),
        insert(2, 5),
        insert(2, 8),
        insert(2, 10),
        insert(21, 22),
        insert(20, 21),
        insert(ROOT_ID, 2),
        insert(ROOT_ID, 20),
    ]);
    for op in ops {
        c.apply(op).unwrap();
    }
    let mut frames: std::collections::HashMap<NodeId, Bounds<Points>> =
        std::collections::HashMap::new();
    let record = |frames: &mut std::collections::HashMap<NodeId, Bounds<Points>>,
                  batch: &MountBatch| {
        for item in &batch.items {
            if let MountItem::Frame { id, frame } = *item {
                frames.insert(id, frame);
            }
        }
    };
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    // Initially flex-end in a 37.5-tall row (17.5 rounds to 18):
    assert_eq!(frames[&5].origin.y.0, 25.0);
    assert_eq!(frames[&8].origin.y.0, 18.0);
    assert_eq!(frames[&10].origin.y.0, 18.0);

    // 1. Switch Row 2 from flex-end to baseline: cached wrapper, fixed-height text,
    //    and fixed-size box must all drop their Edges caches and align on baseline 28.5 (y = 19).
    c.apply(style_op(
        2,
        &[
            ("flexDirection", StyleValue::Str("row")),
            ("alignItems", StyleValue::Str("baseline")),
        ],
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&3].origin.y.0, 0.0);
    assert_eq!(frames[&5].origin.y.0, 19.0);
    assert_eq!(frames[&8].origin.y.0, 19.0);
    assert_eq!(frames[&10].origin.y.0, 19.0);

    // 2. Grow the text inside fixed-size box 10 (fontSize 10 -> 20, baseline 9.5 -> 19):
    //    box 10 must not act as a relayout boundary hiding its changed baseline from Row 2.
    c.apply(style_op(11, &[("fontSize", StyleValue::Number(20.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&10].origin.y.0, 10.0); // 28.5 - 19 = 9.5, rounded to 10

    // 3. Toggle alignSelf on wrapper 5 (flex-end -> cleared back to baseline):
    //    Row 2 is now 39 tall (text 8 is 20 tall starting at y = 19), so 12.5-tall
    //    wrapper 5 sits at 39 - 12.5 = 26.5. Measured text heights stay exact
    //    (only the width is ceiled), so the top edge snaps like a View's: 26.5
    //    rounds to 27, the same rule that puts 17.5 at 18 above.
    c.apply(style_op(5, &[("alignSelf", StyleValue::Str("flex-end"))]))
        .unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&2].size.height.0, 39.0);
    assert_eq!(frames[&5].origin.y.0, 27.0);
    c.apply(style_op(5, &[])).unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&5].origin.y.0, 19.0);

    // 4. Move already-laid-out wrapped text 21 from flex-end Row 20 into baseline Row 2:
    c.apply(Op::Remove {
        parent: 20,
        child: 21,
    })
    .unwrap();
    c.apply(insert(2, 21)).unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&21].origin.y.0, 19.0);
    c.layout.assert_aligned_invariants();

    // 5. Fixed width + height text (sized_by_style) inside baseline Row 2 must still
    //    re-align when its fontSize changes (10 -> 20, baseline 9.5 -> 19 -> y = 10).
    c.apply(style_op(
        8,
        &[
            ("fontSize", StyleValue::Number(10.0)),
            ("width", StyleValue::Number(40.0)),
            ("height", StyleValue::Number(20.0)),
        ],
    ))
    .unwrap();
    let batch = c.commit();
    if let Some(ref b) = batch {
        record(&mut frames, b);
    }
    assert_eq!(frames[&8].origin.y.0, 19.0);
    c.apply(style_op(
        8,
        &[
            ("fontSize", StyleValue::Number(20.0)),
            ("width", StyleValue::Number(40.0)),
            ("height", StyleValue::Number(20.0)),
        ],
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&8].origin.y.0, 10.0);
    c.layout.assert_aligned_invariants();

    // 6. Pass-through slot holder (31) in an items-center row (30) carrying an
    //    alignSelf: "baseline" child (32 -> 33), then toggling OwnBox(true/false).
    for op in [
        view(30),
        class_op(30, "flex-row items-center"),
        view(31),
        Op::SetProp {
            id: 31,
            prop: Prop::ComponentSlot("default".into()),
        },
        view(32),
        style_op(32, &[("alignSelf", StyleValue::Str("baseline"))]),
    ]
    .into_iter()
    .chain(text(34, 35, 30.0, "Peer"))
    .chain([Op::SetStyle {
        id: 34,
        style: style(&[
            ("fontSize", StyleValue::Number(30.0)),
            ("alignSelf", StyleValue::Str("baseline")),
        ]),
        patch: Default::default(),
    }])
    .chain(text(33, 36, 10.0, "Slot"))
    .chain([
        insert(32, 33),
        insert(31, 32),
        insert(30, 34),
        insert(30, 31),
        insert(ROOT_ID, 30),
    ]) {
        c.apply(op).unwrap();
    }
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&31].origin.y.0, 19.0);
    c.layout.assert_aligned_invariants();

    c.apply(Op::SetProp {
        id: 31,
        prop: Prop::OwnBox(true),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    // Boxed holder is aligned by row 30's items-center instead of child 32's baseline:
    // (37.5 - 12.5) / 2 = 12.5. Row 30 starts at 37.5 (row 2 is 37.5 tall, row 20
    // is empty), so the holder's top is at 50 and row 30's at 38 once snapped: 12.
    assert_eq!(frames[&31].origin.y.0, 12.0);
    c.layout.assert_aligned_invariants();

    c.apply(Op::SetProp {
        id: 31,
        prop: Prop::OwnBox(false),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    record(&mut frames, &batch);
    assert_eq!(frames[&31].origin.y.0, 19.0);
    c.layout.assert_aligned_invariants();
}

#[test]
fn resizing_a_nested_text_in_a_baseline_row_relays_out_only_that_row() {
    let run_with_rows = |count: usize| -> (u64, u64) {
        let mut c = Core::new(BaselineEngine, size_pt(1200.0, 800.0));
        let mut ops = Vec::new();
        let mut id: NodeId = 2;
        let mut target_nested = 0;
        for r in 0..count {
            let (row, direct, direct_raw, w1, w2, nested, nested_raw) =
                (id, id + 1, id + 2, id + 3, id + 4, id + 5, id + 6);
            id += 8;
            if r == count / 2 {
                target_nested = nested;
            }
            ops.extend([
                Op::Create {
                    id: row,
                    tag: Tag::View,
                },
                class_op(row, "flex-row items-baseline gap-2"),
                Op::Create {
                    id: direct,
                    tag: Tag::Text,
                },
                style_op(direct, &[("fontSize", StyleValue::Number(28.0))]),
                Op::CreateText {
                    id: direct_raw,
                    text: format!("Row {r}"),
                },
                Op::Insert {
                    parent: direct,
                    child: direct_raw,
                    before: None,
                },
                Op::Create {
                    id: w1,
                    tag: Tag::View,
                },
                Op::Create {
                    id: w2,
                    tag: Tag::View,
                },
                Op::Create {
                    id: nested,
                    tag: Tag::Text,
                },
                style_op(nested, &[("fontSize", StyleValue::Number(12.0))]),
                Op::CreateText {
                    id: nested_raw,
                    text: "100".into(),
                },
                Op::Insert {
                    parent: nested,
                    child: nested_raw,
                    before: None,
                },
                Op::Insert {
                    parent: w2,
                    child: nested,
                    before: None,
                },
                Op::Insert {
                    parent: w1,
                    child: w2,
                    before: None,
                },
                Op::Insert {
                    parent: row,
                    child: direct,
                    before: None,
                },
                Op::Insert {
                    parent: row,
                    child: w1,
                    before: None,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: row,
                    before: None,
                },
            ]);
        }
        for op in ops {
            c.apply(op).unwrap();
        }
        c.commit().unwrap();
        let before = c.work_counts();
        c.apply(style_op(
            target_nested,
            &[("fontSize", StyleValue::Number(20.0))],
        ))
        .unwrap();
        c.commit().unwrap();
        let after = c.work_counts();
        (
            after.layouts - before.layouts,
            after.mount_items - before.mount_items,
        )
    };
    let small = run_with_rows(2);
    let large = run_with_rows(200);
    assert_eq!(large, small);
    assert_eq!(large, (17, 4));
}

#[test]
fn incremental_baseline_layout_equals_layout_from_scratch() {
    use std::collections::HashMap;

    // Stress-test incremental baseline propagation, cache invalidation,
    // relayout boundaries, style toggles and reparenting against fresh layout.
    for seed in 0..24u64 {
        let mut rng = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        #[derive(Clone)]
        struct Entry {
            parent: NodeId,
            text: Option<(NodeId, String)>,
            style: Vec<(&'static str, StyleVal)>,
            children: Vec<NodeId>,
        }
        #[derive(Clone, Copy)]
        enum StyleVal {
            N(f32),
            S(&'static str),
        }
        fn mk_style(id: NodeId, pairs: &[(&'static str, StyleVal)]) -> Op {
            let props: Vec<(&str, StyleValue<'_>)> = pairs
                .iter()
                .map(|&(k, v)| match v {
                    StyleVal::N(n) => (k, StyleValue::Number(n)),
                    StyleVal::S(s) => (k, StyleValue::Str(s)),
                })
                .collect();
            style_op(id, &props)
        }
        let mut nodes: HashMap<NodeId, Entry> = HashMap::new();
        nodes.insert(
            ROOT_ID,
            Entry {
                parent: ROOT_ID,
                text: None,
                style: Vec::new(),
                children: Vec::new(),
            },
        );
        let mut next_id: NodeId = 2;
        let mut c = Core::new(BaselineEngine, size_pt(320.0, 480.0));
        let mut frames: HashMap<NodeId, Bounds<Points>> = HashMap::new();

        let pick_style = |next: &mut dyn FnMut() -> u64, is_text: bool| {
            let mut s = Vec::new();
            if is_text {
                let sizes = [10.0, 16.0, 24.0, 32.0];
                s.push((
                    "fontSize",
                    StyleVal::N(sizes[(next() as usize) % sizes.len()]),
                ));
                if next().is_multiple_of(3) {
                    let hs = [16.0, 28.0];
                    s.push(("height", StyleVal::N(hs[(next() as usize) % hs.len()])));
                    if next().is_multiple_of(2) {
                        s.push(("width", StyleVal::N(48.0)));
                    }
                }
            } else {
                let dirs = ["row", "column"];
                s.push((
                    "flexDirection",
                    StyleVal::S(dirs[(next() as usize) % dirs.len()]),
                ));
                let displays = ["flex", "flex", "flex", "grid", "none"];
                let d = displays[(next() as usize) % displays.len()];
                if d != "flex" {
                    s.push(("display", StyleVal::S(d)));
                }
                let aligns = ["baseline", "baseline", "flex-end", "center", "stretch"];
                s.push((
                    "alignItems",
                    StyleVal::S(aligns[(next() as usize) % aligns.len()]),
                ));
                if next().is_multiple_of(4) {
                    s.push((
                        "paddingTop",
                        StyleVal::N([0.0, 3.0, 6.0][(next() as usize) % 3]),
                    ));
                }
                if next().is_multiple_of(4) {
                    s.push(("width", StyleVal::N(40.0)));
                    s.push(("height", StyleVal::N(24.0)));
                    s.push(("flexShrink", StyleVal::N(0.0)));
                }
            }
            if next().is_multiple_of(3) {
                let selfs = ["baseline", "flex-end", "center", "stretch"];
                s.push((
                    "alignSelf",
                    StyleVal::S(selfs[(next() as usize) % selfs.len()]),
                ));
            }
            if next().is_multiple_of(8) {
                s.push(("position", StyleVal::S("absolute")));
            }
            s
        };

        for step in 0..50usize {
            let mut live: Vec<NodeId> = nodes.keys().copied().filter(|&id| id != ROOT_ID).collect();
            live.sort_unstable();
            let views: Vec<NodeId> = live
                .iter()
                .copied()
                .filter(|id| nodes[id].text.is_none())
                .collect();
            let roll = if live.len() < 10 { 0 } else { next() % 100 };
            let mut ops = Vec::new();
            match roll {
                0..=39 if live.len() < 45 => {
                    let id = next_id;
                    next_id += 1;
                    let is_text = next().is_multiple_of(2);
                    let text: Option<(NodeId, String)> = if is_text {
                        let raw = next_id;
                        next_id += 1;
                        Some((raw, ["a", "50", "Heat win"][(next() as usize) % 3].into()))
                    } else {
                        None
                    };
                    let style = pick_style(&mut next, is_text);
                    let parent = if views.is_empty() || next().is_multiple_of(5) {
                        ROOT_ID
                    } else {
                        views[(next() as usize) % views.len()]
                    };
                    ops.push(Op::Create {
                        id,
                        tag: if is_text { Tag::Text } else { Tag::View },
                    });
                    ops.push(mk_style(id, &style));
                    if let Some((raw, ref body)) = text {
                        ops.push(Op::CreateText {
                            id: raw,
                            text: body.as_str().into(),
                        });
                        ops.push(Op::Insert {
                            parent: id,
                            child: raw,
                            before: None,
                        });
                    }
                    nodes.insert(
                        id,
                        Entry {
                            parent,
                            text,
                            style,
                            children: Vec::new(),
                        },
                    );
                    nodes.get_mut(&parent).unwrap().children.push(id);
                    ops.push(Op::Insert {
                        parent,
                        child: id,
                        before: None,
                    });
                }
                40..=74 => {
                    let id = live[(next() as usize) % live.len()];
                    let is_text = nodes[&id].text.is_some();
                    let style = pick_style(&mut next, is_text);
                    ops.push(mk_style(id, &style));
                    nodes.get_mut(&id).unwrap().style = style;
                }
                _ => {
                    let id = live[(next() as usize) % live.len()];
                    let is_descendant = |mut p: NodeId| {
                        while p != ROOT_ID {
                            if p == id {
                                return true;
                            }
                            p = nodes[&p].parent;
                        }
                        false
                    };
                    let targets: Vec<NodeId> = views
                        .iter()
                        .copied()
                        .filter(|&v| !is_descendant(v))
                        .chain([ROOT_ID])
                        .collect();
                    let new_parent = targets[(next() as usize) % targets.len()];
                    let old_parent = nodes[&id].parent;
                    nodes
                        .get_mut(&old_parent)
                        .unwrap()
                        .children
                        .retain(|&ch| ch != id);
                    nodes.get_mut(&id).unwrap().parent = new_parent;
                    nodes.get_mut(&new_parent).unwrap().children.push(id);
                    ops.push(Op::Remove {
                        parent: old_parent,
                        child: id,
                    });
                    ops.push(Op::Insert {
                        parent: new_parent,
                        child: id,
                        before: None,
                    });
                }
            }
            for op in ops {
                c.apply(op).unwrap();
            }
            c.layout.assert_aligned_invariants();
            if let Some(batch) = c.commit() {
                for item in &batch.items {
                    if let MountItem::Frame { id, frame } = *item {
                        frames.insert(id, frame);
                    }
                }
            }

            // Build fresh from scratch and compare every live node's frame.
            let mut fresh = Core::new(BaselineEngine, size_pt(320.0, 480.0));
            fn build_rec(nodes: &HashMap<NodeId, Entry>, id: NodeId, out: &mut Vec<Op>) {
                for &child in &nodes[&id].children {
                    let e = &nodes[&child];
                    out.push(Op::Create {
                        id: child,
                        tag: if e.text.is_some() {
                            Tag::Text
                        } else {
                            Tag::View
                        },
                    });
                    out.push(mk_style(child, &e.style));
                    if let Some((raw, ref body)) = e.text {
                        out.push(Op::CreateText {
                            id: raw,
                            text: body.as_str().into(),
                        });
                        out.push(Op::Insert {
                            parent: child,
                            child: raw,
                            before: None,
                        });
                    }
                    build_rec(nodes, child, out);
                    out.push(Op::Insert {
                        parent: id,
                        child,
                        before: None,
                    });
                }
            }
            let mut fresh_ops = Vec::new();
            build_rec(&nodes, ROOT_ID, &mut fresh_ops);
            for op in fresh_ops {
                fresh.apply(op).unwrap();
            }
            let mut expected: HashMap<NodeId, Bounds<Points>> = HashMap::new();
            if let Some(batch) = fresh.commit() {
                for item in &batch.items {
                    if let MountItem::Frame { id, frame } = *item {
                        expected.insert(id, frame);
                    }
                }
            }
            for &id in nodes.keys().filter(|&&id| id != ROOT_ID) {
                assert_eq!(
                    frames.get(&id).copied().unwrap_or_default(),
                    expected.get(&id).copied().unwrap_or_default(),
                    "seed {seed}, step {step}: node {id} diverged from fresh layout",
                );
            }
        }
    }
}

#[test]
fn span_padding_widens_its_box_in_the_line() {
    // <Text>a <Text bg paddingHorizontal=4>b</Text> c</Text>
    let mut c = core();
    let span_style = |padding: f32| {
        style_op(
            4,
            &[
                ("backgroundColor", StyleValue::Str("#ff0000")),
                ("paddingHorizontal", StyleValue::Number(padding)),
            ],
        )
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "a ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            span_style(4.0),
            Op::CreateText {
                id: 5,
                text: "b".into(),
            },
            Op::CreateText {
                id: 6,
                text: " c".into(),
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
                parent: 2,
                child: 6,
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
    let text = text_item(&batch).unwrap();
    // An empty attachment at each end of the span takes its padding in the
    // line, in the span's background, glued to the span's characters by a
    // word joiner on its inner side.
    assert_eq!(text.text, "a \u{FFFC}\u{2060}b\u{2060}\u{FFFC} c");
    let pads: Vec<_> = text
        .attachments
        .iter()
        .map(|a| (a.index, a.width, a.height))
        .collect();
    assert_eq!(
        pads,
        [(2, Points(4.0), Points(0.0)), (6, Points(4.0), Points(0.0))]
    );
    for i in 2..7 {
        assert_eq!(text.background_at(i).map(|b| b.node), Some(4));
    }
    assert_eq!(text.background_at(7), None);
    // Copies and reads without them.
    assert_eq!(text.copied_text(0..text.len_utf16()), "a b c");
    assert_eq!(text.copied_utf16_len(0..text.len_utf16()), 5);
    assert_eq!(text.copied_html(0..text.len_utf16()).0, "a b c");
    assert_eq!(text.visible_text(), "a b c");
    assert_eq!(text.text_without_attachments(0..text.len_utf16()), "a b c");
    // A line may break before the padding at the span's start and after
    // the one at its end, never between the padding and the span's
    // characters (UAX #14, as every engine breaks lines).
    let breaks: Vec<usize> = unicode_linebreak::linebreaks(&text.text)
        .map(|(i, _)| text.text[..i].encode_utf16().count())
        .collect();
    assert_eq!(breaks, [2, 8, 9]);
    // The app's offsets skip the padding and its glue.
    let layout = c.nodes[c.key(2).unwrap() as usize].layout.unwrap();
    let spacers = c.text_cx(layout).spacers.clone();
    assert_eq!(spacers, [2, 3, 5, 6]);
    let geometry = crate::text::TextGeometry::new(
        std::rc::Rc::new(crate::text::ApproxTextEngine),
        crate::text::ApproxTextEngine.layout(
            &crate::text::ApproxTextEngine.prepare(&text),
            size_pt(320.0, 20.0),
        ),
        text.clone(),
        &spacers,
    );
    let lines = geometry.lines();
    assert_eq!((lines[0].start, lines[0].end), (0, 5));
    assert_eq!(lines[0].text, "a b c");

    // Another padding lays the text out again.
    apply(&mut c, vec![span_style(6.0)]);
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.attachments[0].width, Points(6.0));

    // No padding, no attachments.
    apply(&mut c, vec![span_style(0.0)]);
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.text, "a b c");
    assert!(text.attachments.is_empty());

    // Vertical padding is the background's only: no attachments, the
    // room above and below in the background.
    apply(
        &mut c,
        vec![style_op(
            4,
            &[
                ("backgroundColor", StyleValue::Str("#ff0000")),
                ("paddingTop", StyleValue::Number(3.0)),
                ("paddingBottom", StyleValue::Number(1.0)),
            ],
        )],
    );
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.text, "a b c");
    assert!(text.attachments.is_empty());
    let b = text.background_at(2).unwrap();
    assert_eq!((b.top, b.bottom), (Points(3.0), Points(1.0)));
}

#[test]
fn span_vertical_align_shifts_its_baseline() {
    // <Text fontSize=15>a<Text super>2<Text verticalAlign=3>x</Text></Text>
    //   <Text sub>i</Text></Text>
    let mut c = core();
    let span = |id: NodeId, parent: NodeId| {
        [
            Op::Create { id, tag: Tag::Text },
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]
    };
    let raw = |id: NodeId, parent: NodeId, text: &str| {
        [
            Op::CreateText {
                id,
                text: text.into(),
            },
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = vec![Op::Create {
        id: 2,
        tag: Tag::Text,
    }];
    ops.push(style_op(2, &[("fontSize", StyleValue::Number(15.0))]));
    ops.extend(raw(3, 2, "a"));
    ops.extend(span(4, 2));
    ops.push(style_op(4, &[("verticalAlign", StyleValue::Str("super"))]));
    ops.extend(raw(5, 4, "2"));
    ops.extend(span(6, 4));
    ops.push(style_op(
        6,
        &[
            ("verticalAlign", StyleValue::Number(3.0)),
            ("fontSize", StyleValue::Number(10.0)),
        ],
    ));
    ops.extend(raw(7, 6, "x"));
    ops.extend(span(8, 2));
    ops.push(style_op(8, &[("verticalAlign", StyleValue::Str("sub"))]));
    ops.extend(raw(9, 8, "i"));
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.text, "a2xi");
    let shift = |i: u32| text.span_at(i).unwrap().style.baseline_shift;
    // Super: a third of the parent's 15 pt and a point; a length nested in
    // it adds to it; sub: a fifth and a point, down.
    assert_eq!(
        [shift(0), shift(1), shift(2), shift(3)],
        [Points(0.0), Points(6.0), Points(9.0), Points(-4.0)]
    );
    // A shift is layout: the text lays out again.
    let mut moved = (*text).clone();
    moved.spans[1].style.baseline_shift = Points(5.0);
    assert!(!moved.layout_eq(&text));
    assert_ne!(moved.layout_hash(), text.layout_hash());

    // Changing it builds the text again; a percentage is of the span's line
    // height.
    apply(
        &mut c,
        vec![style_op(
            8,
            &[
                ("verticalAlign", StyleValue::Str("-50%")),
                ("lineHeight", StyleValue::Number(20.0)),
            ],
        )],
    );
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.span_at(3).unwrap().style.baseline_shift, Points(-10.0));
    // The values that place by the font's edges shift no span.
    apply(
        &mut c,
        vec![style_op(
            8,
            &[("verticalAlign", StyleValue::Str("text-top"))],
        )],
    );
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.span_at(3).unwrap().style.baseline_shift, Points(0.0));
}

/// #1345: the issue's 300 × 50 table (15,000 cells, each a view holding
/// a text block and its raw text run), with and without runs folded into
/// their blocks.
/// `cargo test --release -p nsh-core --lib raw_text_table_bench --
/// --ignored --nocapture` (`NSH_RUNS=nodes` for every run as a node)
#[test]
#[ignore]
fn raw_text_table_bench() {
    use std::time::Instant;
    fn rss_kib() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("VmRSS:"))
                    .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
            })
            .unwrap_or(0)
    }
    let fold = std::env::var("NSH_RUNS").map_or(true, |v| v != "nodes");
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(1600.0, 900.0));
    c.fold_runs = fold;
    let before = rss_kib();
    let mut ops = Vec::new();
    let mut id: NodeId = 2;
    let table = id;
    ops.push(Op::Create {
        id: table,
        tag: Tag::View,
    });
    for r in 0..300 {
        id += 1;
        let row = id;
        ops.push(Op::Create {
            id: row,
            tag: Tag::View,
        });
        ops.push(style_op(row, &[("flexDirection", StyleValue::Str("row"))]));
        for col in 0..50 {
            let (cell, text, run) = (id + 1, id + 2, id + 3);
            id += 3;
            ops.push(Op::Create {
                id: cell,
                tag: Tag::View,
            });
            ops.push(style_op(
                cell,
                &[
                    ("width", StyleValue::Number(32.0)),
                    ("padding", StyleValue::Number(2.0)),
                ],
            ));
            ops.push(Op::Create {
                id: text,
                tag: Tag::Text,
            });
            ops.push(Op::CreateText {
                id: run,
                text: format!("{r}:{col}"),
            });
            for (parent, child) in [(text, run), (cell, text), (row, cell)] {
                ops.push(Op::Insert {
                    parent,
                    child,
                    before: None,
                });
            }
        }
        ops.push(Op::Insert {
            parent: table,
            child: row,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: table,
        before: None,
    });
    let t = Instant::now();
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let mount_ms = t.elapsed().as_secs_f64() * 1e3;
    let after = rss_kib();
    let texts = batch
        .items
        .iter()
        .filter(|i| matches!(i, MountItem::Text { .. }))
        .count();
    let node = std::mem::size_of::<super::Node>();
    println!(
        "{}: nodes {}, runs without nodes {}, slab capacity {}, Node {node} B, Run {} B, texts {texts}",
        if fold { "folded" } else { "nodes" },
        c.nodes.len(),
        c.runs.len(),
        c.nodes.capacity(),
        std::mem::size_of::<super::Run>(),
    );
    println!(
        "RSS growth {:.1} MiB, first mount + commit {mount_ms:.1} ms",
        (after - before) as f64 / 1024.0
    );
    let mut times = Vec::new();
    for i in 0..21 {
        let t = Instant::now();
        let _ = c.apply(Op::SetText {
            id: 6,
            text: format!("x{i}"),
        });
        let _ = c.commit();
        times.push(t.elapsed().as_secs_f64() * 1e6);
    }
    times.sort_by(f64::total_cmp);
    println!("set one run's text + commit: median {:.0} µs", times[10]);
    let mut times = Vec::new();
    for i in 0..5 {
        let t = Instant::now();
        c.set_viewport(size_pt(1500.0 + i as f32 * 10.0, 900.0));
        let _ = c.commit();
        times.push(t.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_by(f64::total_cmp);
    println!("resize + full relayout + commit: median {:.1} ms", times[2]);
}

/// A clamped `text-pretty` text is prepared without its clamp once, not
/// at each width it is broken at (a window dragged wider), until the
/// text changes.
#[test]
fn a_clamped_pretty_text_is_prepared_unclamped_once() {
    let engine = CountedLines::default();
    let text = "aaaa bbbb cccc dddd eeee ff";
    let mut cx = words_context(text, 2);
    cx.pretty = Some(Box::new(Pretty::new()));
    for width in [200.0, 204.0, 196.0, 210.0, 200.0] {
        let narrowed = pretty_width(
            &engine,
            &mut MeasureCache::default(),
            &mut cx,
            Points(width),
        );
        assert!(narrowed < Points(width), "at {width}: {narrowed:?}");
    }
    assert_eq!(engine.0.get(), 1, "prepared once");
    // The text changed: prepared again, once.
    cx.pretty.as_mut().unwrap().reset();
    pretty_width(
        &engine,
        &mut MeasureCache::default(),
        &mut cx,
        Points(200.0),
    );
    pretty_width(
        &engine,
        &mut MeasureCache::default(),
        &mut cx,
        Points(206.0),
    );
    assert_eq!(engine.0.get(), 2, "prepared again after a reset");
}

/// `text-pretty` breaks a paragraph whose last line holds a lone word
/// narrower, as many lines with a longer last one; a paragraph that ends
/// well, or fits on a line, keeps its box's width.
#[test]
fn pretty_text_takes_words_down_to_a_short_last_line() {
    // At 200: "aaaa bbbb cccc dddd eeee" (192) and "ff" (16).
    let text = "aaaa bbbb cccc dddd eeee ff";
    let mut cx = words_context(text, 0);
    cx.pretty = Some(Box::new(Pretty::new()));
    let width = pretty_width(
        &LinesEngine,
        &mut MeasureCache::default(),
        &mut cx,
        Points(200.0),
    );
    assert!(width < Points(200.0), "{width:?}");
    let lines = word_lines(text, width.0);
    assert_eq!(lines.len(), 2);
    assert!(
        lines[1] >= width.0 * PRETTY_LAST_LINE,
        "{lines:?} at {width:?}"
    );
    // Off the edge where "eeee" moves back up: a little wider breaks the
    // same, so a platform's glyphs a fraction wider keep the lines.
    let wider = word_lines(text, width.0 + PRETTY_MARGIN.0 * 0.9);
    assert_eq!(wider, lines, "at {width:?}");
    // Asked again: the same, from what it kept.
    assert_eq!(
        pretty_width(
            &LinesEngine,
            &mut MeasureCache::default(),
            &mut cx,
            Points(200.0)
        ),
        width
    );

    let mut cx = words_context("aaaa bbbb cccc dddd eeee ffff gggg", 0);
    assert_eq!(
        pretty_width(
            &LinesEngine,
            &mut MeasureCache::default(),
            &mut cx,
            Points(200.0)
        ),
        Points(200.0)
    );
    let mut cx = words_context("aaaa bbbb", 0);
    assert_eq!(
        pretty_width(
            &LinesEngine,
            &mut MeasureCache::default(),
            &mut cx,
            Points(200.0)
        ),
        Points(200.0)
    );
    // Within its clamp, a clamped text narrows the same; cut at its clamp,
    // it keeps its lines where they are.
    let mut cx = words_context(text, 2);
    cx.pretty = Some(Box::new(Pretty::new()));
    assert_eq!(
        pretty_width(
            &LinesEngine,
            &mut MeasureCache::default(),
            &mut cx,
            Points(200.0)
        ),
        width
    );
    let mut cx = words_context(text, 1);
    assert_eq!(
        pretty_width(
            &LinesEngine,
            &mut MeasureCache::default(),
            &mut cx,
            Points(200.0)
        ),
        Points(200.0)
    );
}

#[test]
fn text_pretty_wraps_and_inherits_with_white_space() {
    let mut c = core();
    view_with_classes(&mut c, 2, "text-pretty");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "hello".into(),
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
        ],
    );
    c.commit();
    let (no_wrap, _, _, pretty) = c.inherited_text_wrap(c.key(3).unwrap());
    assert_eq!((no_wrap, pretty), (Some(false), true));
    c.apply(class_op(3, "whitespace-normal")).unwrap();
    c.commit();
    assert!(!c.inherited_text_wrap(c.key(3).unwrap()).3);
}

/// Rust's `text_pretty` on a view reaches the texts in it, as the class
/// does; a text's own `whitespace_nowrap` takes it back.
#[test]
fn rust_text_pretty_inherits_as_the_class() {
    use crate::{element::Root, prelude::*};

    #[component]
    fn PrettyTexts() -> impl IntoElement {
        view()
            .text_pretty()
            .child(text("pretty"))
            .child(text("one line").whitespace_nowrap())
    }

    let mut c = core();
    c.mount_root(&Root::new::<PrettyTexts>(|| ()));
    let batch = c.commit().unwrap();
    let wrap = |label: &str| {
        let id = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Text { id, text, .. } if &*text.text == label => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no text {label:?}"));
        let (no_wrap, _, _, pretty) = c.inherited_text_wrap(c.key(id).unwrap());
        (no_wrap, pretty)
    };
    assert_eq!(wrap("pretty"), (Some(false), true));
    assert_eq!(wrap("one line"), (Some(true), false));
}

/// A box shorter than its lines (#4205) keeps the lines that fit, the last
/// one cut as the text says, on every engine: the mounted text carries the
/// line limit the box makes.
#[test]
fn a_box_shorter_than_its_lines_keeps_the_lines_that_fit() {
    // `(max_lines, ellipsize)` of a long wrapping text with `classes`.
    fn laid(classes: &str) -> (u32, crate::EllipsizeMode) {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
        c.set_tokens(crate::element::tokens::sample());
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 3,
                    tag: Tag::Text,
                },
                class_op(3, classes),
                Op::CreateText {
                    id: 4,
                    text: "The quick brown fox jumps over the lazy dog and keeps running far away"
                        .into(),
                },
                Op::Insert {
                    parent: 3,
                    child: 4,
                    before: None,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 3,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        batch
            .items
            .iter()
            .rev()
            .find_map(|i| match i {
                MountItem::Text { id: 3, text, .. } => Some((text.max_lines, text.ellipsize)),
                _ => None,
            })
            .unwrap()
    }
    use crate::EllipsizeMode::{Clip, Tail};
    // `h-10` holds one 24pt line of `text-base`.
    assert_eq!(laid("self-start w-40 h-10 text-base"), (1, Tail));
    assert_eq!(laid("self-start w-40 h-10 text-base text-clip"), (1, Clip));
    assert_eq!(laid("self-start w-40 h-14 text-base"), (2, Tail));
    // A smaller `numberOfLines` stays; a larger one is cut to the box.
    assert_eq!(
        laid("self-start w-40 h-14 text-base line-clamp-1"),
        (1, Tail)
    );
    assert_eq!(
        laid("self-start w-40 h-10 text-base line-clamp-3"),
        (1, Tail)
    );
    // Room for every line, or lines that never wrap: no limit.
    assert_eq!(laid("self-start w-40 text-base").0, 0);
    assert_eq!(
        laid("self-start w-40 h-10 text-base whitespace-nowrap").0,
        0
    );
}

/// A box as tall as its lines keeps them all when rounding its edges to
/// device pixels takes most of a pixel off it: four lines of 16.725pt
/// (66.9pt) at y 0.55 are in a box from 1 to 67, 66pt high.
#[test]
fn a_box_as_tall_as_its_lines_keeps_them_when_rounded_shorter() {
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
    c.set_tokens(crate::element::tokens::sample());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            class_op(3, "self-start mt-[0.55px] text-base leading-[16.725px]"),
            Op::CreateText {
                id: 4,
                text: "One\nTwo\nThree\nFour".into(),
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let (max_lines, height) = batch
        .items
        .iter()
        .rev()
        .find_map(|i| match i {
            MountItem::Text {
                id: 3,
                text,
                content,
                ..
            } => Some((text.max_lines, content.size.height.0)),
            _ => None,
        })
        .unwrap();
    assert!(height < 66.9 - 0.5, "the rounded box is {height} high");
    assert_eq!(max_lines, 0, "the lines were cut to the rounded box");
}

#[test]
fn locale_change_rebuilds_and_remeasures_existing_text_and_inputs() {
    use std::{cell::RefCell, rc::Rc};

    use crate::{
        element::Environment,
        platform::{Languages, Locale, LocaleSettings},
    };

    type PreparedLog = Rc<RefCell<Vec<(String, Option<Locale>)>>>;

    #[derive(Clone, Default)]
    struct LocaleSpyEngine {
        prepared: PreparedLog,
    }

    impl TextEngine for LocaleSpyEngine {
        type Prepared = (usize, Option<Locale>);

        fn prepare(&self, text: &AttributedText) -> Self::Prepared {
            self.prepared
                .borrow_mut()
                .push((text.text.clone(), text.locale));
            (text.text.chars().count(), text.locale)
        }

        fn measure(&self, prepared: &Self::Prepared, _: Option<Points>) -> Size<Points> {
            // Different height per locale so input layout visibly depends on locale.
            let height = match prepared.1.as_ref().map(Locale::as_str) {
                Some("ja") => 26.0,
                Some("zh-HK") => 32.0,
                _ => 20.0,
            };
            size_pt(prepared.0 as f32 * 8.0, height)
        }

        fn layout(&self, _: &Self::Prepared, _: Size<Points>) -> TextLayout {
            TextLayout(std::sync::Arc::new(()))
        }
    }

    let en = Locale::parse("en-US").unwrap();
    let ja = Locale::parse("ja").unwrap();
    let zh_cn = Locale::parse("zh-CN").unwrap();
    let zh_hk = Locale::parse("zh-HK").unwrap();

    let spy = LocaleSpyEngine::default();
    let mut c = Core::new(spy.clone(), Size::new(Points(400.0), Points(300.0)));
    c.set_environment(Environment {
        locale: en,
        ..Default::default()
    });
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "直骨海刃".into(),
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
            Op::Create {
                id: 3,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::Value("直骨".into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let initial = c.commit().expect("initial batch");
    let text_locale = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::Text { id: 2, text, .. } => text.locale,
            _ => None,
        })
    };
    let input_locale = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::Input { id: 3, config } => config.locale,
            _ => None,
        })
    };
    assert_eq!(text_locale(&initial), Some(en));
    assert_eq!(input_locale(&initial), Some(en));
    assert_eq!(
        frame_of(&initial, 3).expect("input frame").size.height,
        Points(20.0)
    );

    // Switching locale at runtime must invalidate layout_eq and re-measure
    // both the existing <Text> and the existing <Input>.
    spy.prepared.borrow_mut().clear();
    c.set_environment(Environment {
        locale: ja,
        ..Default::default()
    });
    let after_ja = c.commit().expect("ja locale batch");
    assert_eq!(text_locale(&after_ja), Some(ja));
    assert_eq!(input_locale(&after_ja), Some(ja));
    let prepared = spy.prepared.borrow();
    assert!(
        prepared
            .iter()
            .any(|(t, l)| t == "直骨海刃" && *l == Some(ja)),
        "expected existing Text to re-prepare with ja, got {prepared:?}"
    );
    assert!(
        prepared.iter().any(|(t, l)| t == "直骨" && *l == Some(ja)),
        "expected existing Input to re-prepare with ja, got {prepared:?}"
    );
    drop(prepared);
    assert_eq!(
        frame_of(&after_ja, 3).expect("ja input frame").size.height,
        Points(26.0)
    );

    // When translations exist, shaping follows the app's displayed language
    // (i18n::text_locale) rather than a mismatched regional format locale.
    let mut map = std::collections::HashMap::new();
    map.insert(
        "en".to_owned(),
        std::collections::HashMap::from([("k".to_owned(), "v".to_owned())]),
    );
    map.insert(
        "ja".to_owned(),
        std::collections::HashMap::from([("k".to_owned(), "値".to_owned())]),
    );
    map.insert(
        "zh-HK".to_owned(),
        std::collections::HashMap::from([("k".to_owned(), "值".to_owned())]),
    );
    c.set_translations(crate::i18n::Translations::from_map(map));
    c.set_environment(Environment {
        locale: zh_cn,
        locale_settings: LocaleSettings {
            languages: Languages::parse(["zh-HK", "zh-CN"]).unwrap(),
            ..Default::default()
        },
        ..Default::default()
    });
    let after_hk = c.commit().expect("zh-HK displayed language batch");
    assert_eq!(text_locale(&after_hk), Some(zh_hk));
    assert_eq!(input_locale(&after_hk), Some(zh_hk));
    assert_eq!(
        frame_of(&after_hk, 3)
            .expect("zh-HK input frame")
            .size
            .height,
        Points(32.0)
    );
}

#[test]
#[ignore = "requires excluded OFL-1.1 font fixture"]
fn a_woff2_font_waits_for_the_decoder_and_registers_in_order_once_it_is_there() {
    let pacifico_ttf = pacifico_ttf();
    let pacifico_woff2 = pacifico_woff2();
    let (mut c, fonts) = core_without_woff_decoder();
    c.register_font(&pacifico_woff2).expect("waits");
    // A font registered after it waits behind it, and the decoder is asked
    // for once.
    c.register_font(&pacifico_ttf).expect("waits");
    assert!(fonts.borrow().is_empty());
    assert_eq!(WOFF_REQUESTS.with(Cell::get), 1);
    // Another face finishing its load changes nothing while the decoder
    // loads.
    c.fonts_changed();
    assert!(fonts.borrow().is_empty());

    crate::text::woff::set_decoder(crate::text::woff::decode);
    assert!(crate::text::woff::take_request());
    c.fonts_changed();
    let decoded = crate::text::woff::decode(&pacifico_woff2).expect("decodes");
    assert_eq!(*fonts.borrow(), [decoded, pacifico_ttf.clone()]);
    // From now on a WOFF2 font registers at once.
    c.register_font(&pacifico_woff2).expect("registered");
    assert_eq!(fonts.borrow().len(), 3);
    assert_eq!(WOFF_REQUESTS.with(Cell::get), 1);
    crate::text::woff::reset_for_test(Some(crate::text::woff::decode), None);
}

#[test]
#[ignore = "requires excluded OFL-1.1 font fixture"]
fn register_font_answers_a_woff2_font_and_a_truetype_one_behind_it_once_the_decoder_is_there() {
    let pacifico_ttf = pacifico_ttf();
    let pacifico_woff2 = pacifico_woff2();
    let (mut c, fonts) = core_without_woff_decoder();
    let mut woff2 = register_font_answer(&mut c, &pacifico_woff2);
    // A TrueType font registered while it waits waits behind it, not to
    // be registered before it.
    let mut ttf = register_font_answer(&mut c, &pacifico_ttf);
    assert_eq!(answer_now(&mut woff2), None);
    assert_eq!(answer_now(&mut ttf), None);
    assert!(fonts.borrow().is_empty());
    assert_eq!(WOFF_REQUESTS.with(Cell::get), 1);

    // The side module's gate ran: the page answers twice (as it loads the
    // module, then as `loadData` ends), and only the first ends a request.
    crate::text::woff::set_decoder(crate::text::woff::decode);
    assert!(crate::text::woff::take_request());
    assert!(!crate::text::woff::take_request());
    c.fonts_changed();
    assert_eq!(answer_now(&mut woff2), Some(Ok("Pacifico".to_owned())));
    assert_eq!(answer_now(&mut ttf), Some(Ok("Pacifico".to_owned())));
    let decoded = crate::text::woff::decode(&pacifico_woff2).expect("decodes");
    assert_eq!(*fonts.borrow(), [decoded, pacifico_ttf.clone()]);
    // A font registered now is answered at once.
    let mut later = register_font_answer(&mut c, &pacifico_woff2);
    assert_eq!(answer_now(&mut later), Some(Ok("Pacifico".to_owned())));
    crate::text::woff::reset_for_test(Some(crate::text::woff::decode), None);
}

#[test]
#[ignore = "requires excluded OFL-1.1 font fixture"]
fn woff_fonts_that_waited_for_a_decoder_that_did_not_load_are_refused_and_the_next_asks_again() {
    let pacifico_ttf = pacifico_ttf();
    let pacifico_woff2 = pacifico_woff2();
    let (mut c, fonts) = core_without_woff_decoder();
    let mut answer = register_font_answer(&mut c, &pacifico_woff2);
    // A caller that reports its errors is given the error it would have
    // been returned.
    let reported = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let to = reported.clone();
    c.register_font_or_report(&pacifico_woff2, move |err| to.borrow_mut().push(err))
        .expect("waits");
    assert_eq!(answer_now(&mut answer), None);
    // The page answered without running the gate.
    assert!(crate::text::woff::take_request());
    c.fonts_changed();
    let refused = answer_now(&mut answer).expect("answered");
    assert!(refused.expect_err("refused").contains("WOFF decoder"));
    assert_eq!(reported.borrow().len(), 1);
    assert!(reported.borrow()[0].contains("WOFF decoder"));
    assert!(fonts.borrow().is_empty());
    // A TrueType font needs no decoder; the next WOFF2 font asks again.
    c.register_font(&pacifico_ttf).expect("registered");
    assert_eq!(fonts.borrow().len(), 1);
    c.register_font(&pacifico_woff2).expect("waits");
    assert_eq!(WOFF_REQUESTS.with(Cell::get), 2);
    crate::text::woff::reset_for_test(Some(crate::text::woff::decode), None);
}

#[test]
#[ignore = "requires excluded OFL-1.1 font fixture"]
fn a_woff_request_made_again_before_the_refusal_is_handled_keeps_the_fonts_waiting() {
    let pacifico_woff2 = pacifico_woff2();
    let (mut c, fonts) = core_without_woff_decoder();
    c.register_font(&pacifico_woff2).expect("waits");
    // The page answered without the decoder, and another WOFF2 font asked
    // again before the core handled the answer: both wait for the second.
    assert!(crate::text::woff::take_request());
    c.register_font(&pacifico_woff2).expect("waits");
    assert_eq!(WOFF_REQUESTS.with(Cell::get), 2);
    c.fonts_changed();
    assert!(fonts.borrow().is_empty());
    crate::text::woff::set_decoder(crate::text::woff::decode);
    assert!(crate::text::woff::take_request());
    c.fonts_changed();
    assert_eq!(fonts.borrow().len(), 2);
    crate::text::woff::reset_for_test(Some(crate::text::woff::decode), None);
}

#[test]
fn stacked_labels_with_a_fractional_line_height_end_where_views_do() {
    // Ten labels with a 22.75 point line height beside ten 22.75 point
    // Views: each label's height was rounded up to a device pixel, so the
    // column of labels ended 0.25 point (1x) to 0.33 point (1.5x) a label
    // lower (#4717). Both columns now snap once, at their edges.
    for ratio in [1.0, 1.25, 1.5, 2.0, 2.625] {
        let mut c = Core::new(FractionalLineEngine, size_pt(320.0, 480.0));
        at_ratio(&mut c, ratio);
        let mut ops = vec![];
        let column = |ops: &mut Vec<Op>, id: NodeId| {
            ops.push(Op::Create { id, tag: Tag::View });
            ops.push(Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            });
        };
        column(&mut ops, 2);
        column(&mut ops, 3);
        ops.push(style_op(
            ROOT_ID,
            &[("flexDirection", StyleValue::Str("row"))],
        ));
        for i in 0..11u32 {
            let (text, node, label) = (100 + i, 200 + i, 300 + i);
            ops.push(Op::Create {
                id: text,
                tag: Tag::Text,
            });
            ops.push(Op::CreateText {
                id: label,
                text: "A".into(),
            });
            ops.push(Op::Insert {
                parent: text,
                child: label,
                before: None,
            });
            ops.push(Op::Insert {
                parent: 2,
                child: text,
                before: None,
            });
            ops.push(Op::Create {
                id: node,
                tag: Tag::View,
            });
            ops.push(style_op(node, &[("height", StyleValue::Number(22.75))]));
            ops.push(Op::Insert {
                parent: 3,
                child: node,
                before: None,
            });
        }
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        let text_end = frame_of(&batch, 110).expect("text").origin.y.0;
        let view_end = frame_of(&batch, 210).expect("view").origin.y.0;
        assert!(
            (text_end - view_end).abs() < 1.0 / ratio + 1.0e-3,
            "at {ratio}: text {text_end}, view {view_end}"
        );
    }
}

#[test]
fn text_prepared_is_released_after_commit_and_reprepares_on_change() {
    let engine = CountingPreparedEngine::default();
    let mut c = Core::new(engine.clone(), Size::new(Points(400.0), Points(300.0)));

    let mut ops = Vec::new();
    let mut next_id = 2u32;
    let mut first_text_id = 0u32;
    let mut first_leaf_id = 0u32;
    for i in 0..1_000u32 {
        let text_id = next_id;
        let leaf_id = next_id + 1;
        next_id += 2;
        if i == 0 {
            first_text_id = text_id;
            first_leaf_id = leaf_id;
        }
        ops.push(Op::Create {
            id: text_id,
            tag: Tag::Text,
        });
        ops.push(Op::CreateText {
            id: leaf_id,
            text: format!("Order row {i:04} status: settled!!"),
        });
        ops.push(Op::Insert {
            parent: text_id,
            child: leaf_id,
            before: None,
        });
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: text_id,
            before: None,
        });
    }

    // Also cover Input (including field sample), no_wrap Text, hidden Text, and fitted Text.
    let input_id = next_id;
    let nowrap_id = next_id + 1;
    let nowrap_leaf = next_id + 2;
    let hidden_id = next_id + 3;
    let hidden_leaf = next_id + 4;
    let fit_id = next_id + 5;
    let fit_leaf = next_id + 6;
    next_id += 7;
    ops.extend([
        Op::Create {
            id: input_id,
            tag: Tag::Input,
        },
        Op::SetProp {
            id: input_id,
            prop: Prop::Value("hello world".into()),
        },
        Op::Insert {
            parent: ROOT_ID,
            child: input_id,
            before: None,
        },
        Op::Create {
            id: nowrap_id,
            tag: Tag::Text,
        },
        Op::SetProp {
            id: nowrap_id,
            prop: Prop::Class("whitespace-nowrap".into()),
        },
        Op::CreateText {
            id: nowrap_leaf,
            text: "single line text".into(),
        },
        Op::Insert {
            parent: nowrap_id,
            child: nowrap_leaf,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: nowrap_id,
            before: None,
        },
        Op::Create {
            id: hidden_id,
            tag: Tag::Text,
        },
        style_op(hidden_id, &[("display", StyleValue::Str("none"))]),
        Op::CreateText {
            id: hidden_leaf,
            text: "hidden text".into(),
        },
        Op::Insert {
            parent: hidden_id,
            child: hidden_leaf,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: hidden_id,
            before: None,
        },
        Op::Create {
            id: fit_id,
            tag: Tag::Text,
        },
        style_op(
            fit_id,
            &[
                ("width", StyleValue::Number(60.0)),
                ("height", StyleValue::Number(20.0)),
            ],
        ),
        Op::SetProp {
            id: fit_id,
            prop: Prop::AdjustsFontSizeToFit(true),
        },
        Op::CreateText {
            id: fit_leaf,
            text: "shrink to fit label".into(),
        },
        Op::Insert {
            parent: fit_id,
            child: fit_leaf,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: fit_id,
            before: None,
        },
    ]);

    apply(&mut c, ops);
    let initial = c.commit().expect("initial commit");
    assert!(engine.total_prepares.get() >= 1_000);
    assert_eq!(
        engine.live.get(),
        0,
        "all TextContext::prepared handles must be released after commit"
    );
    for (_, node) in c.nodes.iter() {
        if let Some(layout) = node.layout
            && let Some(LeafContext::Text(cx)) = c.layout.get_node_context(layout)
        {
            assert!(cx.prepared.is_none());
            assert!(cx.field.as_ref().is_none_or(|f| f.prepared.is_none()));
        }
    }
    assert_eq!(
        frame_of(&initial, first_text_id)
            .expect("first text frame")
            .size
            .height,
        Points(20.0)
    );

    // An unrelated commit that does not touch existing text must reuse cached
    // measurements without re-preparing and must leave live prepared == 0.
    let prepares_before_unrelated = engine.total_prepares.get();
    let extra_view = next_id;
    apply(
        &mut c,
        vec![
            Op::Create {
                id: extra_view,
                tag: Tag::View,
            },
            style_op(
                extra_view,
                &[
                    ("width", StyleValue::Number(10.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: extra_view,
                before: None,
            },
        ],
    );
    c.commit();
    assert_eq!(engine.total_prepares.get(), prepares_before_unrelated);
    assert_eq!(engine.live.get(), 0);

    // Narrowing the viewport forces re-wrapping: texts re-prepare cleanly and
    // produce the exact wrapped height. Laid out at another width, they keep
    // `prepared` for the next width of the burst, which the engine ends.
    c.set_viewport(Size::new(Points(120.0), Points(300.0)));
    let resized = c.commit().expect("resize commit");
    assert_eq!(
        frame_of(&resized, first_text_id)
            .expect("wrapped text frame")
            .size
            .height,
        Points(60.0)
    );
    assert!(c.take_text_kept());
    assert!(!c.take_text_kept());
    let kept = engine.live.get();
    assert!(
        kept >= 1_000,
        "the re-wrapped texts keep `prepared`: {kept}"
    );
    // The next width re-breaks them from it. Only the Input's field sample,
    // whose state is not a text's, is typeset again.
    let prepares_before_next = engine.total_prepares.get();
    c.set_viewport(Size::new(Points(100.0), Points(300.0)));
    c.commit().expect("second resize commit");
    assert_eq!(engine.total_prepares.get(), prepares_before_next + 1);
    assert!(c.take_text_kept());
    // Not a burst of resizes: ending one keeps them. The driver lets them go.
    c.set_resizing(false);
    assert!(engine.live.get() >= 1_000);
    c.release_kept_text();
    assert_eq!(
        engine.live.get(),
        0,
        "releasing the kept text releases every kept prepared handle"
    );
    // A commit that changes no width keeps nothing.
    c.set_viewport(Size::new(Points(100.0), Points(320.0)));
    c.commit();
    assert!(!c.take_text_kept());
    assert_eq!(engine.live.get(), 0);

    // Updating a single text node re-prepares it, mounts the new text, and
    // releases `prepared` again.
    apply(
        &mut c,
        vec![Op::SetText {
            id: first_leaf_id,
            text: "short".into(),
        }],
    );
    let updated = c.commit().expect("text update commit");
    let mounted_text = updated.items.iter().rev().find_map(|item| match item {
        MountItem::Text { id, text, .. } if *id == first_text_id => Some(text.text.as_str()),
        _ => None,
    });
    assert_eq!(mounted_text, Some("short"));
    assert_eq!(
        frame_of(&updated, first_text_id)
            .expect("short text frame")
            .size
            .height,
        Points(20.0)
    );
    assert_eq!(engine.live.get(), 0);

    // During a live window resize burst, near-screen wrapping texts keep
    // `prepared` across drag frames and release all of them on `set_resizing(false)`.
    c.set_resizing(true);
    c.set_viewport(Size::new(Points(80.0), Points(300.0)));
    c.commit();
    assert!(
        engine.live.get() > 0,
        "expected near-screen texts to retain prepared during active resize drag"
    );
    c.set_resizing(false);
    assert_eq!(
        engine.live.get(),
        0,
        "set_resizing(false) must release all retained prepared handles"
    );
    // Catching up lays the held texts out at the new width, which keeps
    // their state until the driver lets it go.
    c.commit();
    assert!(c.take_text_kept());
    c.release_kept_text();
    assert_eq!(engine.live.get(), 0);
}

/// A text hidden (`display: none`) or shown again is laid out at no width
/// or from none: no burst of widths it could continue, so it keeps no
/// typesetting state, as switching tabs or opening a disclosure shows a
/// page of text.
#[test]
fn text_shown_or_hidden_keeps_no_typesetting() {
    let engine = CountingPreparedEngine::default();
    let (mut c, ids) = kept_text_column(&engine, 3);
    let (text_id, _) = ids[0];

    apply(
        &mut c,
        vec![style_op(text_id, &[("display", StyleValue::Str("none"))])],
    );
    c.commit();
    assert!(!c.take_text_kept(), "hiding a text keeps nothing");
    assert_eq!(engine.live.get(), 0);

    let prepares_before = engine.total_prepares.get();
    apply(
        &mut c,
        vec![style_op(text_id, &[("display", StyleValue::Str("flex"))])],
    );
    let shown = c.commit().expect("shown commit");
    assert_eq!(
        frame_of(&shown, text_id).expect("shown frame").size.height,
        Points(20.0)
    );
    assert!(
        engine.total_prepares.get() > prepares_before,
        "the shown text was typeset"
    );
    assert!(!c.take_text_kept(), "showing a text keeps nothing");
    assert_eq!(engine.live.get(), 0);

    // At another width, it does.
    c.set_viewport(Size::new(Points(120.0), Points(300.0)));
    c.commit();
    assert!(c.take_text_kept());
    assert_eq!(engine.live.get(), 3);
    c.release_kept_text();
    assert_eq!(engine.live.get(), 0);
}

/// A text set while it keeps its typesetting state for the next width
/// gets its new state kept until the driver lets the burst's state go: it
/// stays in the region the widths change, and the release covers it.
#[test]
fn text_set_while_kept_keeps_its_new_state_until_released() {
    let engine = CountingPreparedEngine::default();
    let (mut c, ids) = kept_text_column(&engine, 3);
    let (text_id, leaf_id) = ids[0];

    c.set_viewport(Size::new(Points(120.0), Points(300.0)));
    c.commit();
    assert!(c.take_text_kept());
    assert_eq!(engine.live.get(), 3);

    let prepares_before = engine.total_prepares.get();
    apply(
        &mut c,
        vec![Op::SetText {
            id: leaf_id,
            text: "short".into(),
        }],
    );
    let updated = c.commit().expect("text update commit");
    assert_eq!(
        frame_of(&updated, text_id)
            .expect("short text frame")
            .size
            .height,
        Points(20.0)
    );
    assert_eq!(engine.total_prepares.get(), prepares_before + 1);
    // A new text was laid out at its first width, not another one.
    assert!(!c.take_text_kept());
    assert_eq!(
        engine.live.get(),
        3,
        "the old state went with its text, the new one is kept"
    );

    c.release_kept_text();
    assert_eq!(engine.live.get(), 0);
    // Let go, it is released after each commit again.
    apply(
        &mut c,
        vec![Op::SetText {
            id: leaf_id,
            text: "shorter".into(),
        }],
    );
    c.commit();
    assert!(!c.take_text_kept());
    assert_eq!(engine.live.get(), 0);
}

#[test]
#[ignore = "micro-benchmark"]
fn bench_text_prepared_retention() {
    let rows = 3_000u32;
    let cols = 5u32;
    let engine = CountingPreparedEngine::default();
    let mut c = Core::new(engine.clone(), Size::new(Points(1200.0), Points(800.0)));

    let mut ops = Vec::with_capacity((rows * (1 + cols * 2)) as usize * 2);
    let mut next_id = 2u32;
    for r in 0..rows {
        let row_id = next_id;
        next_id += 1;
        ops.push(Op::Create {
            id: row_id,
            tag: Tag::View,
        });
        ops.push(style_op(
            row_id,
            &[
                ("flexDirection", StyleValue::Str("row")),
                ("gap", StyleValue::Number(8.0)),
            ],
        ));
        for col in 0..cols {
            let text_id = next_id;
            let leaf_id = next_id + 1;
            next_id += 2;
            ops.push(Op::Create {
                id: text_id,
                tag: Tag::Text,
            });
            ops.push(Op::CreateText {
                id: leaf_id,
                text: format!("R{r:04}-C{col} value 123.45"),
            });
            ops.push(Op::Insert {
                parent: text_id,
                child: leaf_id,
                before: None,
            });
            ops.push(Op::Insert {
                parent: row_id,
                child: text_id,
                before: None,
            });
        }
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: row_id,
            before: None,
        });
    }

    apply(&mut c, ops);
    let t0 = std::time::Instant::now();
    c.commit().expect("mount commit");
    let mount_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let live_after_mount = engine.live.get();
    let prepares_after_mount = engine.total_prepares.get();

    c.set_viewport(Size::new(Points(480.0), Points(800.0)));
    let t1 = std::time::Instant::now();
    c.commit().expect("resize commit");
    let resize_ms = t1.elapsed().as_secs_f64() * 1000.0;
    // Kept for the next width until the burst of width changes ends.
    let live_after_resize = engine.live.get();
    let prepares_after_resize = engine.total_prepares.get();
    c.release_kept_text();
    let live_after_burst = engine.live.get();

    eprintln!(
        "bench_text_prepared_retention ({} texts): mount={mount_ms:.2}ms (prepares={prepares_after_mount}, live={live_after_mount}), resize={resize_ms:.2}ms (prepares={prepares_after_resize}, live={live_after_resize}, after the burst {live_after_burst})",
        rows * cols,
    );
    assert_eq!(live_after_mount, 0);
    assert_eq!(live_after_burst, 0);
}

#[test]
fn equal_texts_in_a_commit_share_one_typesetting() {
    let engine = CountingEngine::default();
    let mut c = Core::new(engine.clone(), size_pt(320.0, 480.0));
    list_of_labels(&mut c, 1000, &|_| "Same label".into());
    // Every row says the same: one preparation for all of them.
    assert_eq!(engine.prepares(), 1);
    assert!(c.measure_cache.shared.hits > 0);
    // Released with the rows' own once laid out.
    assert_eq!(c.measure_cache.shared.len(), 0);

    let engine = CountingEngine::default();
    let mut c = Core::new(engine.clone(), size_pt(320.0, 480.0));
    list_of_labels(&mut c, 1000, &|i| format!("Row {i}"));
    let rows = c.nodes.iter().filter(|(_, n)| n.kind == Kind::Text).count();
    assert!(rows > 16, "a screen of rows: {rows}");
    assert_eq!(engine.prepares(), rows);
}

/// The cells of a page shown again, each of a width its style gives it,
/// take the sizes and layouts kept from the time it was shown before: none
/// is prepared, in a batch or alone. In another width all are, in a batch.
#[test]
fn cells_shown_again_prepare_nothing() {
    let mut c = Core::new(
        FakeEngine {
            batches: true,
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    let page = |c: &mut Core<FakeEngine>, first: u32, class: &str| {
        let labels: Vec<String> = (0..12).map(|i| format!("label {i}")).collect();
        rows_of(c, first, &labels);
        let cells = (0..12).map(|i| class_op(first + 1 + 2 * i, class));
        apply(c, cells.collect());
        let sizes: Vec<_> = text_sizes(c.commit().unwrap())
            .into_iter()
            .map(|(_, size)| size)
            .collect();
        let remove = Op::Remove {
            parent: ROOT_ID,
            child: first,
        };
        apply(c, vec![remove]);
        c.commit();
        sizes
    };
    let first = page(&mut c, 100, "w-20 px-2");
    assert_eq!(first.len(), 12);
    assert_eq!(*c.text_engine.batched.borrow(), [12]);
    let prepares = c.text_engine.prepares.get();
    assert_eq!(page(&mut c, 200, "w-20 px-2"), first);
    assert_eq!(*c.text_engine.batched.borrow(), [12]);
    assert_eq!(c.text_engine.prepares.get(), prepares);
    page(&mut c, 300, "w-40 px-2");
    assert_eq!(*c.text_engine.batched.borrow(), [12, 12]);
}

/// Texts changed together (a list's rows taking other items) are prepared
/// in one batch before their new sizes are looked at, and are laid out as
/// an engine preparing each on its own lays them out. A text whose size is
/// known (rows moved by one) is not in a batch.
#[test]
fn changed_texts_prepared_in_one_batch() {
    let run = |batches: bool| {
        let mut c = Core::new(
            FakeEngine {
                batches,
                ..FakeEngine::default()
            },
            size_pt(320.0, 480.0),
        );
        let mut ops = Vec::new();
        // Of one width, so a text of more lines resizes its box.
        for i in 0..10u32 {
            let (text, chars) = (200 + i, 300 + i);
            ops.extend([
                Op::Create {
                    id: text,
                    tag: Tag::Text,
                },
                class_op(text, "w-20"),
                Op::CreateText {
                    id: chars,
                    text: "a".repeat(1 + i as usize),
                },
                Op::Insert {
                    parent: text,
                    child: chars,
                    before: None,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: text,
                    before: None,
                },
            ]);
        }
        apply(&mut c, ops);
        let sizes = |c: &mut Core<FakeEngine>| {
            let batch = c.commit().unwrap();
            batch
                .items
                .into_iter()
                .filter_map(|i| match i {
                    MountItem::Text {
                        id, text, content, ..
                    } => Some((id, text.text.to_string(), content.size)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut seen = vec![sizes(&mut c)];
        let mut prepares = vec![c.text_engine.prepares.get()];
        // Other texts, then those moved by one row.
        for shift in [0, 1] {
            let ops = (0..10u32)
                .map(|i| Op::SetText {
                    id: 300 + i,
                    text: "b".repeat(20 - ((i + shift) % 10) as usize),
                })
                .collect();
            apply(&mut c, ops);
            seen.push(sizes(&mut c));
            prepares.push(c.text_engine.prepares.get());
        }
        let batched = c.text_engine.batched.borrow().clone();
        (seen, prepares, batched)
    };
    let (expected, one_by_one, none) = run(false);
    let (seen, prepares, batched) = run(true);
    assert_eq!(expected[1].len(), 10);
    assert_eq!(expected[2].len(), 10);
    assert_eq!(seen, expected);
    assert_eq!(prepares, one_by_one, "each text prepared once");
    assert_eq!(none, [0usize; 0]);
    // None for the texts that moved: their sizes are known.
    assert_eq!(batched, [10, 10]);
}

/// An engine that prepares in batches gets a page's new texts in one batch
/// before the layout measures them, and lays them out as one preparing each
/// on its first measurement does; texts it has laid out are not prepared
/// again with the next page.
#[test]
fn new_texts_prepared_in_one_batch() {
    let page = |c: &mut Core<FakeEngine>, first: u32, count: u32| {
        let mut ops = vec![Op::Create {
            id: first,
            tag: Tag::View,
        }];
        for i in 0..count {
            let (text, chars) = (first + 1 + 2 * i, first + 2 + 2 * i);
            ops.push(Op::Create {
                id: text,
                tag: Tag::Text,
            });
            ops.push(Op::CreateText {
                id: chars,
                text: "x".repeat(1 + i as usize),
            });
            ops.push(Op::Insert {
                parent: text,
                child: chars,
                before: None,
            });
            ops.push(Op::Insert {
                parent: first,
                child: text,
                before: None,
            });
        }
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: first,
            before: None,
        });
        apply(c, ops);
        c.commit()
            .unwrap()
            .items
            .into_iter()
            .filter_map(|i| match i {
                MountItem::Text { id, content, .. } => Some((id, content.size)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut one_by_one = Core::new(FakeEngine::default(), size_pt(320.0, 480.0));
    let mut batched = Core::new(
        FakeEngine {
            batches: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    let expected = page(&mut one_by_one, 100, 12);
    assert_eq!(expected.len(), 12);
    assert_eq!(page(&mut batched, 100, 12), expected);
    assert_eq!(*batched.text_engine.batched.borrow(), [12]);
    assert_eq!(
        batched.text_engine.prepares.get(),
        one_by_one.text_engine.prepares.get(),
        "each text prepared once"
    );
    // A second page: only its own texts, in a batch of their own.
    let prepares = batched.text_engine.prepares.get();
    page(&mut batched, 200, 10);
    assert_eq!(*batched.text_engine.batched.borrow(), [12, 10]);
    assert_eq!(batched.text_engine.prepares.get(), prepares + 10);
    // Fewer than a batch's worth: prepared as the layout reaches them.
    page(&mut batched, 300, 3);
    assert_eq!(*batched.text_engine.batched.borrow(), [12, 10]);
    // New texts in a fixed-size view laid out before: its relayout (a
    // boundary's, not the root's) batches them too.
    let mut ops = vec![
        Op::Create {
            id: 400,
            tag: Tag::View,
        },
        style_op(
            400,
            &[
                ("width", StyleValue::Number(200.0)),
                ("height", StyleValue::Number(200.0)),
            ],
        ),
        Op::Insert {
            parent: ROOT_ID,
            child: 400,
            before: None,
        },
    ];
    apply(&mut batched, std::mem::take(&mut ops));
    batched.commit().unwrap();
    for i in 0..9u32 {
        let (text, chars) = (401 + 2 * i, 402 + 2 * i);
        ops.push(Op::Create {
            id: text,
            tag: Tag::Text,
        });
        ops.push(Op::CreateText {
            id: chars,
            text: "y".repeat(1 + i as usize),
        });
        ops.push(Op::Insert {
            parent: text,
            child: chars,
            before: None,
        });
        ops.push(Op::Insert {
            parent: 400,
            child: text,
            before: None,
        });
    }
    apply(&mut batched, ops);
    batched.commit().unwrap();
    assert_eq!(*batched.text_engine.batched.borrow(), [12, 10, 9]);
}

/// Equal texts of a batch make one request and share its state, among the
/// rows of one page and of two pages laid out in one commit. Nothing is kept
/// past the commit.
#[test]
fn equal_texts_in_a_batch_share_one_request() {
    let labels: Vec<String> = (0..12).map(|i| format!("label {}", i % 3)).collect();
    let mut batched = Core::new(
        FakeEngine {
            batches: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    rows_of(&mut batched, 100, &labels);
    rows_of(&mut batched, 200, &labels);
    let sizes = text_sizes(batched.commit().unwrap());
    assert_eq!(sizes.len(), 24);
    assert_eq!(*batched.text_engine.batched.borrow(), [3]);
    // The rows give their labels a width: no extra line-height probe
    // for fit-content sizing.
    assert_eq!(batched.text_engine.prepares.get(), 3);
    assert_eq!(batched.measure_cache.prepares, 3);

    let mut one_by_one = Core::new(FakeEngine::default(), size_pt(320.0, 480.0));
    rows_of(&mut one_by_one, 100, &labels);
    rows_of(&mut one_by_one, 200, &labels);
    assert_eq!(text_sizes(one_by_one.commit().unwrap()), sizes);

    // The next commit prepares its own: nothing is kept between commits.
    rows_of(&mut batched, 300, &labels);
    batched.commit().unwrap();
    assert_eq!(*batched.text_engine.batched.borrow(), [3, 3]);
}
#[test]
fn home_on_estimated_text_stays_at_the_start() {
    let mut c = long_document(400);
    let batch = c.commit().unwrap();
    let estimated = scroll_content_size(&batch, 2).unwrap().height.0;
    let end = estimated - 100.0;
    c.set_scroll_offset(2, point(Points::ZERO, Points(end)), 0);
    let batch = c.commit().unwrap();
    let at = scrolled_from(&batch, end);
    let issued = batch
        .items
        .iter()
        .filter(|i| matches!(i, MountItem::ScrollBy { id: 2, .. }))
        .count() as u32;
    c.set_scroll_offset(2, point(Points::ZERO, Points(at)), issued);
    // Home.
    c.set_scroll_offset(2, point(Points::ZERO, Points::ZERO), issued);
    let batch = c.commit().unwrap();
    assert_eq!(scrolled_from(&batch, 0.0), 0.0);
    assert!(created_in(&batch).contains(&10));
}
