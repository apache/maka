use super::*;

/// A text stretched across a column wraps at its content box: its padding
/// and border are not room for its lines. Measured at the width of its
/// border box, it got the height of fewer lines than its content box
/// holds, and the platforms cut the lines left over with an ellipsis.
#[test]
fn a_stretched_text_wraps_at_its_content_box() {
    for (padding, border) in [(10.0, 0.0), (0.0, 10.0), (6.0, 4.0)] {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::View,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Text,
                },
                // 11 characters, 88pt: one line in the column's 100pt, two
                // in the text's 80pt content box.
                Op::CreateText {
                    id: 4,
                    text: "hello world".into(),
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
                style_op(2, &[("width", StyleValue::Number(100.0))]),
                style_op(
                    3,
                    &[
                        ("paddingHorizontal", StyleValue::Number(padding)),
                        ("borderWidth", StyleValue::Number(border)),
                    ],
                ),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        let content = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: 3, content, .. } => Some(*content),
                _ => None,
            })
            .expect("the text mounted");
        let inset = padding + border;
        assert_eq!(
            content,
            Bounds::new(
                Point::new(Points(inset), Points(border)),
                size_pt(100.0 - 2.0 * inset, 32.0)
            ),
            "padding {padding}, border {border}"
        );
        assert_eq!(
            frame_of(&batch, 3).map(|f| f.size),
            Some(size_pt(100.0, 32.0 + 2.0 * border))
        );
    }
}

#[test]
fn a_spans_test_id_is_in_its_blocks_text() {
    let mut c = core();
    let text_of = |c: &mut Core<_>| {
        c.commit().unwrap().items.into_iter().find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text),
            _ => None,
        })
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::Listen {
                id: 2,
                event: EventKind::TextLayout,
                enabled: true,
            },
            Op::CreateText {
                id: 3,
                text: "see ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 5,
                text: "docs".into(),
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
    assert_eq!(text_of(&mut c).unwrap().test_ids, []);
    js_events(&mut c);
    let prepares = c.text_engine.prepares.get();
    let layouts = c.text_engine.layouts.get();
    let measures = c.text_engine.measures.get();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 4,
            prop: Prop::TestId(Some("docs".into())),
        }],
    );
    assert_eq!(
        text_of(&mut c).unwrap().test_ids,
        [crate::SpanTestId {
            start: 4,
            end: 8,
            test_id: "docs".into(),
        }]
    );
    assert_eq!(
        c.text_engine.layouts.get(),
        layouts,
        "test IDs are metadata, not glyphs"
    );
    assert_eq!(c.text_engine.prepares.get(), prepares);
    assert_eq!(c.text_engine.measures.get(), measures);
    assert!(js_events(&mut c).is_empty(), "no onTextLayout for test IDs");
    for id in [Some("renamed"), None] {
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 4,
                prop: Prop::TestId(id.map(Into::into)),
            }],
        );
        let text = text_of(&mut c).unwrap();
        assert_eq!(text.test_ids.first().map(|s| s.test_id.as_ref()), id);
        assert_eq!(c.text_engine.layouts.get(), layouts);
        assert_eq!(c.text_engine.prepares.get(), prepares);
        assert_eq!(c.text_engine.measures.get(), measures);
        assert!(js_events(&mut c).is_empty());
    }
    // A simultaneous content change still rebuilds the native text.
    apply(
        &mut c,
        vec![
            Op::SetText {
                id: 5,
                text: "updated docs".into(),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::TestId(Some("updated".into())),
            },
        ],
    );
    let text = text_of(&mut c).unwrap();
    assert_eq!(text.text, "see updated docs");
    assert_eq!(text.test_ids[0].test_id.as_ref(), "updated");
    assert!(c.text_engine.layouts.get() > layouts);
    assert!(
        js_events(&mut c)
            .iter()
            .any(|e| e.1 == EventKind::TextLayout)
    );
}

#[test]
fn an_attachments_copy_text_is_copied_in_its_place() {
    let mut c = core();
    let text_of = |c: &mut Core<_>| {
        c.commit().unwrap().items.into_iter().find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text),
            _ => None,
        })
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::Listen {
                id: 2,
                event: EventKind::TextLayout,
                enabled: true,
            },
            Op::CreateText {
                id: 3,
                text: "Area is ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::SetProp {
                id: 4,
                prop: Prop::CopyText(Some("$x^2$".into())),
            },
            Op::CreateText {
                id: 5,
                text: " here.".into(),
            },
            insert(2, 3),
            insert(2, 4),
            insert(2, 5),
            insert(ROOT_ID, 2),
        ],
    );
    let text = text_of(&mut c).unwrap();
    assert_eq!(text.text, "Area is \u{FFFC} here.");
    assert_eq!(text.copied_text(0..text.len_utf16()), "Area is $x^2$ here.");
    js_events(&mut c);
    let prepares = c.text_engine.prepares.get();
    let layouts = c.text_engine.layouts.get();
    let measures = c.text_engine.measures.get();
    // A new copy text, or none, is the text's metadata: mounted again
    // without typesetting it again.
    for (copy, copied) in [
        (Some("$y$"), "Area is $y$ here."),
        (Some(""), "Area is  here."),
        (Some("$z$"), "Area is $z$ here."),
        (None, "Area is  here."),
    ] {
        apply(
            &mut c,
            vec![Op::SetProp {
                id: 4,
                prop: Prop::CopyText(copy.map(Into::into)),
            }],
        );
        let text = text_of(&mut c).unwrap();
        assert_eq!(text.copied_text(0..text.len_utf16()), copied);
        assert_eq!(c.text_engine.layouts.get(), layouts);
        assert_eq!(c.text_engine.prepares.get(), prepares);
        assert_eq!(c.text_engine.measures.get(), measures);
        assert!(js_events(&mut c).is_empty(), "no onTextLayout");
    }
    // A view outside a text: nothing to rebuild.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            insert(ROOT_ID, 6),
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 6,
            prop: Prop::CopyText(Some("unused".into())),
        }],
    );
    assert!(c.commit().is_none());
}

#[test]
fn a_fitted_texts_new_copy_text_is_mounted() {
    // A text fitted to its box mounts its laid out (scaled) text again for
    // new metadata: the new copy texts come with it.
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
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
            Op::CreateText {
                id: 3,
                text: "long enough to shrink ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::SetProp {
                id: 4,
                prop: Prop::CopyText(Some("$x$".into())),
            },
            insert(2, 3),
            insert(2, 4),
            insert(ROOT_ID, 2),
        ],
    );
    let text_of = |c: &mut Core<_>| {
        c.commit().unwrap().items.into_iter().find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text),
            _ => None,
        })
    };
    let text = text_of(&mut c).unwrap();
    assert!(
        text.spans[0].style.font_size < Points(20.0),
        "the text is fitted"
    );
    assert_eq!(
        text.copied_text(0..text.len_utf16()),
        "long enough to shrink $x$"
    );
    let layouts = c.text_engine.layouts.get();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 4,
            prop: Prop::CopyText(Some("$y$".into())),
        }],
    );
    let text = text_of(&mut c).expect("mounted again");
    assert_eq!(
        text.copied_text(0..text.len_utf16()),
        "long enough to shrink $y$"
    );
    assert!(text.spans[0].style.font_size < Points(20.0));
    assert_eq!(c.text_engine.layouts.get(), layouts);
}

#[test]
fn text_update_emits_only_text_and_frames() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "a".into(),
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
    c.commit().unwrap();
    c.apply(Op::SetText {
        id: 3,
        text: "abc".into(),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(matches!(&batch.items[0], MountItem::Text { id: 2, text, .. } if text.text == "abc"));
    // Text blocks stretch to the column width, so only the content changes.
    assert_eq!(batch.items.len(), 1);
}

#[test]
fn text_out_of_the_layout_shows_no_glyphs() {
    // `display: none` leaves a text no box, and a platform that does not
    // clip text to its box (a browser) would draw what was laid out in it:
    // a checkbox's hidden check over its shown dash.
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
                text: "✓".into(),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            class_op(4, "hidden"),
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
    // The text and how many of its characters are laid out.
    let text_of = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text {
                id: 4,
                text,
                layout,
                ..
            } => Some((
                text.text.clone(),
                layout.downcast::<FakeLayout>().unwrap().chars,
            )),
            _ => None,
        })
    };
    // The text stays what it is (tests and screen readers read it); none of
    // it is laid out.
    let hidden = Some(("✓".to_owned(), 0));
    let shown = Some(("✓".to_owned(), 1));
    assert_eq!(text_of(&c.commit().unwrap()), hidden);
    let mut toggle = |id, classes, expected: &Option<(String, usize)>| {
        c.apply(class_op(id, classes)).unwrap();
        assert_eq!(&text_of(&c.commit().unwrap()), expected, "{id}: {classes}");
    };
    toggle(4, "flex", &shown);
    // Hidden by its own class, then by its parent's.
    toggle(4, "hidden", &hidden);
    toggle(4, "flex", &shown);
    toggle(2, "hidden", &hidden);
    toggle(2, "flex", &shown);
    // New text while hidden: sent, still laid out empty.
    apply(
        &mut c,
        vec![
            class_op(2, "hidden"),
            Op::SetText {
                id: 5,
                text: "–".into(),
            },
        ],
    );
    assert_eq!(text_of(&c.commit().unwrap()), Some(("–".to_owned(), 0)));
}

#[test]
fn a_clamped_column_is_as_tall_as_its_wrapped_text() {
    let max = [("maxWidth", StyleValue::Number(200.0))];
    // `flex: 1` text beside 40pt: 400pt in 160pt is three lines.
    let (column, text) = max_width_column(&max, true, 50);
    assert_eq!(
        column.map(|f| (f.size.width.0, f.size.height.0)),
        Some((200.0, 48.0))
    );
    assert_eq!(
        text.map(|f| (f.size.width.0, f.size.height.0)),
        Some((160.0, 48.0))
    );
    // The same when the `flex: 1` item is in a slot holder laid out through.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            style_op(7, &[("alignItems", StyleValue::Str("flex-start"))]),
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &max),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("flexDirection", StyleValue::Str("row"))]),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(6, &[("width", StyleValue::Number(40.0))]),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 8,
                prop: Prop::ComponentSlot("default".into()),
            },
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
                parent: 8,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 8,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: 7,
                child: 2,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 7,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 2).map(|f| (f.size.width.0, f.size.height.0)),
        Some((200.0, 48.0))
    );
    assert_eq!(
        frame_of(&batch, 4).map(|f| (f.size.width.0, f.size.height.0)),
        Some((160.0, 48.0))
    );
    // Text alone: 400pt in 200pt is two lines.
    let (column, _) = max_width_column(&max, false, 50);
    assert_eq!(
        column.map(|f| (f.size.width.0, f.size.height.0)),
        Some((200.0, 32.0))
    );
    // With a minimum, and padding inside the limit: 400pt in 140pt.
    let (column, _) = max_width_column(
        &[
            ("minWidth", StyleValue::Number(100.0)),
            ("maxWidth", StyleValue::Number(200.0)),
            ("padding", StyleValue::Number(10.0)),
        ],
        true,
        50,
    );
    assert_eq!(
        column.map(|f| (f.size.width.0, f.size.height.0)),
        Some((200.0, 68.0))
    );
    // Out of flow, where nothing clamps the space it is measured in.
    let (column, _) = max_width_column(
        &[
            ("position", StyleValue::Str("absolute")),
            ("maxWidth", StyleValue::Number(200.0)),
        ],
        true,
        50,
    );
    assert_eq!(
        column.map(|f| (f.size.width.0, f.size.height.0)),
        Some((200.0, 48.0))
    );
    // A limit nothing reaches changes nothing.
    let (column, _) = max_width_column(&max, false, 10);
    assert_eq!(
        column.map(|f| (f.size.width.0, f.size.height.0)),
        Some((80.0, 16.0))
    );
}

#[test]
fn nested_spans_merge_with_styles() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "Count: ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            style_op(4, &[("fontWeight", StyleValue::Str("bold"))]),
            Op::CreateText {
                id: 5,
                text: "1".into(),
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
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text.text, "Count: 1");
    assert_eq!(text.spans.len(), 2);
    assert_eq!(text.spans[1].style.font_weight, 700);
    // The span has no native view.
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { id: 4, .. }))
    );
}

#[test]
fn span_backgrounds_style_their_characters() {
    // <Text>a <Text bg r=4>b<Text bold>c</Text></Text> d</Text>
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            style_op(2, &[("backgroundColor", StyleValue::Str("#00ff00"))]),
            Op::CreateText {
                id: 3,
                text: "a ".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            style_op(
                4,
                &[
                    ("backgroundColor", StyleValue::Str("#ff0000")),
                    ("borderRadius", StyleValue::Number(4.0)),
                ],
            ),
            Op::CreateText {
                id: 5,
                text: "b".into(),
            },
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            style_op(6, &[("fontWeight", StyleValue::Str("bold"))]),
            Op::CreateText {
                id: 7,
                text: "c".into(),
            },
            Op::CreateText {
                id: 8,
                text: " d".into(),
            },
            Op::Insert {
                parent: 6,
                child: 7,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 4,
                child: 6,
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
                child: 8,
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
    assert_eq!(text.text, "a bc d");
    let backgrounds: Vec<_> = text.spans.iter().map(|s| s.style.background).collect();
    let red = Some(crate::text::TextBackground {
        color: Color(0xff00_00ff),
        radius: Points(4.0),
        node: 4,
        top: Default::default(),
        bottom: Default::default(),
    });
    // The block's own background is its view's; the bold span inside the
    // red one keeps the red one's.
    assert_eq!(backgrounds, [None, red, red, None]);
    assert!(text.has_backgrounds());
    // The view draws the block's background.
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0x00ff_00ff)
    );

    // A new color draws again without measuring again.
    apply(
        &mut c,
        vec![style_op(
            4,
            &[("backgroundColor", StyleValue::Str("#0000ff"))],
        )],
    );
    let batch = c.commit().unwrap();
    let text = text_item(&batch).unwrap();
    assert_eq!(
        text.spans[1].style.background.map(|b| (b.color, b.radius)),
        Some((Color(0x0000_ffff), Points(0.0)))
    );
    assert!(frame_of(&batch, 2).is_none());

    // Transparent is none.
    apply(
        &mut c,
        vec![style_op(
            4,
            &[("backgroundColor", StyleValue::Str("transparent"))],
        )],
    );
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert!(!text.has_backgrounds());
}

#[test]
fn copied_text_puts_attachments_copy_texts_in_their_place() {
    let plain = ResolvedTextStyle::default();
    let mut t = AttributedText::default();
    t.push("Area is ", plain);
    t.copy_texts
        .push(crate::AttachmentCopyText::new(t.len_utf16(), "$x^2$"));
    t.push_attachment(crate::geometry::size_pt(20.0, 10.0), plain);
    t.push(" and ", plain);
    // No copy text: left out, as before.
    t.push_attachment(crate::geometry::size_pt(8.0, 8.0), plain);
    t.push("\u{1F600}", plain);
    t.copy_texts
        .push(crate::AttachmentCopyText::new(t.len_utf16(), "\u{2764}"));
    t.push_attachment(crate::geometry::size_pt(8.0, 8.0), plain.hide());
    t.push(" here.", plain);
    let len = t.len_utf16();
    assert_eq!(t.copied_text(0..len), "Area is $x^2$ and \u{1F600} here.");
    // Only an attachment inside the range is copied.
    assert_eq!(t.copied_text(8..9), "$x^2$");
    assert_eq!(t.copied_text(0..8), "Area is ");
    assert_eq!(t.copied_text(9..len), " and \u{1F600} here.");
    // What accessibility reads of the text itself leaves them all out.
    assert_eq!(
        t.text_without_attachments(0..len),
        "Area is  and \u{1F600} here."
    );
}

#[test]
fn copied_text_skips_hidden_runs_and_attachments() {
    let plain = ResolvedTextStyle::default();
    let mut t = AttributedText::default();
    t.push("a\u{1F600}", plain);
    t.push("bc", plain.hide());
    t.push_attachment(crate::geometry::size_pt(4.0, 4.0), plain);
    t.push("d\u{1F600}e", plain);
    // a 😀(2) b c ￼ d 😀(2) e: 10 UTF-16 units.
    assert_eq!(t.len_utf16(), 10);
    assert_eq!(t.copied_text(0..10), "a\u{1F600}d\u{1F600}e");
    assert_eq!(t.visible_text(), "a\u{1F600}\u{FFFC}d\u{1F600}e");
    assert_eq!(t.copied_text(1..4), "\u{1F600}");
    assert_eq!(t.copied_text(3..7), "d");
    // A range past the end is clamped; one inside a surrogate pair starts
    // at the pair.
    assert_eq!(t.copied_text(8..99), "\u{1F600}e");
    assert_eq!(t.copied_text(12..20), "");
}

#[test]
fn background_boxes_join_pieces_of_one_span() {
    let mut t = AttributedText::default();
    let plain = ResolvedTextStyle::default();
    let bg = |node| crate::text::TextBackground {
        color: Color(0xff00_00ff),
        radius: Points(3.0),
        node,
        top: Points::ZERO,
        bottom: Points::ZERO,
    };
    let code = ResolvedTextStyle {
        background: Some(bg(4)),
        ..plain
    };
    let bold = ResolvedTextStyle {
        font_weight: 700,
        ..code
    };
    // "a " "bc" (one background, two runs) "d" " e" (a span of its own,
    // looking the same) " "
    t.push("a ", plain);
    t.push("b", code);
    t.push("c", bold);
    t.push(
        "d",
        ResolvedTextStyle {
            background: Some(bg(6)),
            ..plain
        },
    );
    t.push(" e ", plain);
    let piece = |i: u32, ascent: f32| crate::text::LinePiece {
        x: Points(i as f32 * 10.0),
        width: Points(10.0),
        background: t.background_at(i),
        ascent: Points(ascent),
        descent: Points(2.0),
    };
    let pieces = (0..7).map(|i| piece(i, if i == 3 { 12.0 } else { 10.0 }));
    let mut boxes = Vec::new();
    crate::text::BackgroundBox::join(pieces, (Points(0.0), Points(70.0)), |b| boxes.push(b));
    assert_eq!(boxes.len(), 2);
    assert_eq!((boxes[0].x.0, boxes[0].width.0), (20.0, 20.0));
    assert_eq!((boxes[0].ascent.0, boxes[0].descent.0), (12.0, 2.0));
    assert_eq!(boxes[0].background.node, 4);
    assert_eq!((boxes[1].x.0, boxes[1].width.0), (40.0, 10.0));
    assert_eq!(boxes[1].background.node, 6);
    // At most half its height.
    assert_eq!(boxes[0].radius(), Points(3.0));
    assert_eq!(
        crate::text::BackgroundBox {
            ascent: Points(2.0),
            descent: Points(1.0),
            ..boxes[0]
        }
        .radius(),
        Points(1.5)
    );
    // Cut to the line.
    let mut boxes = Vec::new();
    crate::text::BackgroundBox::join(
        (0..7).map(|i| piece(i, 10.0)),
        (Points(0.0), Points(25.0)),
        |b| boxes.push(b),
    );
    assert_eq!(boxes.len(), 1);
    assert_eq!((boxes[0].x.0, boxes[0].width.0), (20.0, 5.0));
    // A background's top and bottom room (its span's vertical padding)
    // grows the box past the font's ascent and descent.
    let padded = |i: u32| crate::text::LinePiece {
        background: t.background_at(i).map(|b| crate::text::TextBackground {
            top: Points(3.0),
            bottom: Points(1.0),
            ..b
        }),
        ..piece(i, 10.0)
    };
    let mut boxes = Vec::new();
    crate::text::BackgroundBox::join((0..7).map(padded), (Points(0.0), Points(70.0)), |b| {
        boxes.push(b)
    });
    assert_eq!((boxes[0].ascent.0, boxes[0].descent.0), (13.0, 3.0));
}

#[test]
fn texts_with_the_same_content_share_one_layout_where_colors_are_drawn_from_the_text() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    let ops: Vec<Op> = [10, 12, 14]
        .into_iter()
        .flat_map(|id| text_block(id, "same"))
        .collect();
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(c.text_engine.layouts.get(), 1, "typeset once");
    let first = layout_of(&batch, 10).expect("mounted");
    for id in [12, 14] {
        let layout = layout_of(&batch, id).expect("mounted");
        assert!(
            Arc::ptr_eq(&layout.0, &first.0),
            "text {id} shows the layout"
        );
    }
}

#[test]
fn texts_equal_but_for_their_decoration_do_not_share_a_layout() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    apply(&mut c, boxed_text(10, "Open"));
    apply(
        &mut c,
        styled_boxed_text(20, "Open", &[("color", StyleValue::Str("red"))]),
    );
    apply(
        &mut c,
        styled_boxed_text(30, "Open", &[decoration("underline")]),
    );
    let batch = c.commit().unwrap();
    // Equal but for the color: one layout. The underline is another.
    assert_eq!(c.text_engine.layouts.get(), 2);
    let [a, b, d] = [10, 20, 30].map(|id| layout_of(&batch, id).expect("mounted"));
    assert!(Arc::ptr_eq(&a.0, &b.0), "colors are drawn, not laid");
    assert!(!Arc::ptr_eq(&a.0, &d.0));
}

#[test]
fn texts_new_to_the_tree_are_prepared_in_a_batch_whatever_layouts_are_kept() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            batches: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    const LABELS: u32 = 40;
    let label = |n: u32| format!("label-{n}");
    let mount = |base: u32, width: f32| -> Vec<Op> {
        (0..LABELS)
            .flat_map(|n| {
                let id = base + n * 2;
                let mut ops = text_block(id, &label(n));
                ops.push(style_op(
                    id,
                    &[
                        ("width", StyleValue::Number(width)),
                        ("height", StyleValue::Number(16.0)),
                    ],
                ));
                ops
            })
            .collect()
    };
    apply(&mut c, mount(10, 120.0));
    c.commit().unwrap();
    assert_eq!(*c.text_engine.batched.borrow(), [LABELS as usize]);
    // The same strings in another box: no layout fits, all go in one batch.
    let before = c.work_counts();
    apply(&mut c, mount(1000, 200.0));
    c.commit().unwrap();
    let work = c.work_counts().since(before);
    assert_eq!(
        *c.text_engine.batched.borrow(),
        [LABELS as usize, LABELS as usize],
        "one batch"
    );
    assert_eq!(work.text_layout_shared, 0, "no layout fits another box");
    // The same strings in the first box: prepared as a batch, and each
    // takes the final layout kept for its box.
    let layouts = c.text_engine.layouts.get();
    let before = c.work_counts();
    apply(&mut c, mount(2000, 120.0));
    c.commit().unwrap();
    let work = c.work_counts().since(before);
    assert_eq!(work.text_layout_shared, LABELS as u64);
    assert_eq!(c.text_engine.layouts.get(), layouts, "nothing laid out");
}

#[test]
fn a_text_that_shows_an_earlier_content_again_is_not_typeset_again() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    apply(&mut c, text_block(10, "on"));
    let first = layout_of(&c.commit().unwrap(), 10).expect("mounted");
    apply(
        &mut c,
        vec![Op::SetText {
            id: 11,
            text: "off".into(),
        }],
    );
    c.commit().unwrap();
    assert_eq!(c.text_engine.layouts.get(), 2);
    apply(
        &mut c,
        vec![Op::SetText {
            id: 11,
            text: "on".into(),
        }],
    );
    let back = layout_of(&c.commit().unwrap(), 10).expect("mounted");
    assert_eq!(c.text_engine.layouts.get(), 2, "\"on\" is laid out still");
    assert!(Arc::ptr_eq(&back.0, &first.0));
}

#[test]
fn texts_drawn_with_their_own_colors_are_typeset_on_their_own() {
    let mut c = Core::new(FakeEngine::default(), size_pt(320.0, 480.0));
    apply(&mut c, text_block(10, "same"));
    apply(&mut c, text_block(12, "same"));
    apply(
        &mut c,
        vec![style_op(12, &[("color", StyleValue::Str("red"))])],
    );
    c.commit().unwrap();
    assert_eq!(c.text_engine.layouts.get(), 2);
}

#[test]
fn texts_with_attachments_are_typeset_on_their_own() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    for id in [10u32, 20] {
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::Text },
                Op::CreateText {
                    id: id + 1,
                    text: "icon".into(),
                },
                Op::Create {
                    id: id + 2,
                    tag: Tag::View,
                },
                Op::Insert {
                    parent: id,
                    child: id + 1,
                    before: None,
                },
                Op::Insert {
                    parent: id,
                    child: id + 2,
                    before: None,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    let batch = c.commit().unwrap();
    let (a, b) = (layout_of(&batch, 10), layout_of(&batch, 20));
    let (a, b) = (a.expect("mounted"), b.expect("mounted"));
    assert!(
        !Arc::ptr_eq(&a.0, &b.0),
        "each attachment text is its own layout"
    );
}

#[test]
#[ignore = "micro-benchmark"]
fn bench_ticking_labels() {
    // Labels whose values tick over 16 values: most ticks show a content
    // some label showed before, so its final layout is kept.
    const LABELS: u32 = 300;
    const TICKS: u32 = 60;
    let value =
        |label: u32, tick: u32| format!("{:.1}%", ((label * 7 + tick * 3) % 16) as f32 * 0.5);
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        Size::new(Points(320.0), Points(16.0 * LABELS as f32)),
    );
    let mount: Vec<Op> = (0..LABELS)
        .flat_map(|i| text_block(10 + i * 2, &value(i, 0)))
        .collect();
    apply(&mut c, mount);
    c.commit().expect("mount commit");
    let (prepares0, layouts0) = (c.text_engine.prepares.get(), c.text_engine.layouts.get());
    let t0 = std::time::Instant::now();
    for tick in 1..=TICKS {
        let ops: Vec<Op> = (0..LABELS)
            .map(|i| Op::SetText {
                id: 11 + i * 2,
                text: value(i, tick),
            })
            .collect();
        apply(&mut c, ops);
        c.commit().expect("tick commit");
    }
    let us = t0.elapsed().as_secs_f64() * 1e6 / f64::from(TICKS);
    eprintln!(
        "bench_ticking_labels ({LABELS} labels, {TICKS} ticks): {us:.0}us per commit, prepares={}, layouts={}",
        c.text_engine.prepares.get() - prepares0,
        c.text_engine.layouts.get() - layouts0,
    );
}

#[test]
fn spans_differing_only_in_colors_are_told_apart_from_other_changes() {
    let style = ResolvedTextStyle::default();
    let red = ResolvedTextStyle {
        color: Color(0xff00_00ff),
        ..style
    };
    let text = |words: &[(&str, ResolvedTextStyle)]| {
        let mut t = AttributedText::default();
        for &(w, s) in words {
            t.push(w, s);
        }
        t
    };
    let plain = text(&[("ab", style), ("cd", style)]);
    let split = text(&[("ab", style), ("cd", red)]);
    assert_eq!((plain.spans.len(), split.spans.len()), (1, 2));
    assert!(plain.same_but_colors(&split) && split.same_but_colors(&plain));
    let bold = ResolvedTextStyle {
        font_weight: 700,
        ..red
    };
    assert!(!plain.same_but_colors(&text(&[("ab", style), ("cd", bold)])));
    assert!(!plain.same_but_colors(&text(&[("ab", style), ("ce", red)])));
    let underlined = ResolvedTextStyle {
        decoration: crate::TextDecoration {
            underline: true,
            ..Default::default()
        },
        ..style
    };
    assert!(!plain.same_but_colors(&text(&[("abcd", underlined)])));
    let lined = |color| ResolvedTextStyle {
        decoration_color: color,
        ..underlined
    };
    let green = Some(Color(0x00ff_00ff));
    assert!(text(&[("ab", lined(None))]).same_but_colors(&text(&[("ab", lined(green))])));
    // Hidden characters keep their place: a run hidden or shown again is
    // only drawn differently, as one recolored.
    let hidden = text(&[("ab", style), ("cd", red.hide())]);
    assert!(plain.same_but_colors(&hidden) && hidden.same_but_colors(&split));
    assert!(!hidden.same_but_colors(&text(&[("ab", style), ("cd", bold.hide())])));
}

/// A 340pt word in a 240pt column. Only an unwrapped line or a box
/// sized by the word itself should give the scroll view another 100pt.
#[test]
fn wrapped_text_scroll_width() {
    use StyleValue::Number;

    let word = size_pt(340.0, 20.0);
    let wrapped = size_pt(240.0, 40.0);
    let single = size_pt(240.0, 20.0);
    for (container, text, frame, extent) in [
        ("flex-col", "whitespace-nowrap", single, 340.0),
        ("flex-col items-start", "w-min", word, 340.0),
        ("flex-col items-start", "", word, 340.0),
        ("grid grid-cols-1 place-items-start", "", word, 340.0),
        ("flex-col", "", wrapped, 240.0),
        ("flex-col items-start", "w-[240px]", wrapped, 240.0),
        ("flex-row items-start", "flex-1 min-w-0", wrapped, 240.0),
        ("flex-row items-start", "shrink min-w-0", wrapped, 240.0),
        ("flex-col", "px-[16px]", wrapped, 240.0),
        ("flex-col", "line-clamp-1", single, 240.0),
        ("flex-col", "truncate", single, 240.0),
    ] {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(240.0, 100.0));
        c.set_tokens(crate::element::tokens::sample());
        add(&mut c, 2, Tag::Scroll, ROOT_ID, &[("height", Number(80.0))]);
        c.apply(Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        })
        .unwrap();
        add(&mut c, 3, Tag::View, 2, &[("width", Number(240.0))]);
        c.apply(class_op(3, container)).unwrap();
        // 10pt per character, including across the span boundary.
        let font = [
            ("fontSize", Number(10.0 / 0.55)),
            ("lineHeight", Number(20.0)),
        ];
        add(&mut c, 4, Tag::Text, 3, &font);
        c.apply(class_op(4, text)).unwrap();
        add(&mut c, 5, Tag::Text, 4, &[("fontWeight", Number(700.0))]);
        for (id, parent, run) in [(6, 5, "long_identifier_"), (7, 4, "in_a_narrow_column")] {
            c.apply(Op::CreateText {
                id,
                text: run.into(),
            })
            .unwrap();
            c.apply(Op::Insert {
                parent,
                child: id,
                before: None,
            })
            .unwrap();
        }
        let batch = c.commit().unwrap();
        let content = scroll_content_size(&batch, 2).unwrap();
        assert_eq!(
            frame_of(&batch, 4).unwrap().size,
            frame,
            "{container} {text}"
        );
        assert_eq!(content.width, px(extent), "{container} {text}");
    }
}

/// `smoothWheel`, `wheelMomentum` and `wheelLineHeight` reach the scroll view's mounted
/// behavior (the desktops scroll mouse wheels from it): off and the
/// platform's line by default, set when the app says so (a negative height
/// as none), and back to the defaults once the app drops them (the reset
/// the runtime sets for a removed prop).
#[test]
fn smooth_wheel_and_wheel_line_height_reach_the_scroll_behavior() {
    use crate::js::host::{HostCx, HostProps};
    fn behavior(batch: &MountBatch) -> Option<ScrollBehavior> {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ScrollBehavior { id: 2, behavior } => Some((**behavior).clone()),
            _ => None,
        })
    }
    let b = ScrollBehavior::default();
    assert!(!b.smooth_wheel && !b.wheel_momentum);
    assert_eq!(b.wheel_line_height, Points::ZERO);
    // Props of every platform: their own names decode.
    let mut cx = HostCx::for_element(Tag::Scroll);
    let smooth = <Prop as HostProps>::decode("smoothWheel", &HostTestValue::Bool(true), &mut cx)
        .expect("a scroll prop")
        .expect("a value");
    assert_eq!(smooth, Prop::Scroll(ScrollProp::SmoothWheel(true)));
    let momentum =
        <Prop as HostProps>::decode("wheelMomentum", &HostTestValue::Bool(true), &mut cx)
            .expect("a scroll prop")
            .expect("a value");
    assert_eq!(momentum, Prop::Scroll(ScrollProp::WheelMomentum(true)));
    let line =
        <Prop as HostProps>::decode("wheelLineHeight", &HostTestValue::Number(40.0), &mut cx)
            .expect("a scroll prop")
            .expect("a value");
    assert_eq!(
        line,
        Prop::Scroll(ScrollProp::WheelLineHeight(Points(40.0)))
    );
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::SetProp {
                id: 2,
                prop: smooth.clone(),
            },
            Op::SetProp {
                id: 2,
                prop: momentum.clone(),
            },
            Op::SetProp {
                id: 2,
                prop: line.clone(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let b = behavior(&c.commit().unwrap()).unwrap();
    assert!(b.smooth_wheel && b.wheel_momentum);
    assert_eq!(b.wheel_line_height, Points(40.0));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Scroll(ScrollProp::WheelLineHeight(Points(-5.0))),
        }],
    );
    let b = behavior(&c.commit().unwrap()).unwrap();
    assert_eq!(
        b.wheel_line_height,
        Points::ZERO,
        "a negative height is none"
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: <Prop as HostProps>::reset(&smooth).unwrap(),
            },
            Op::SetProp {
                id: 2,
                prop: <Prop as HostProps>::reset(&momentum).unwrap(),
            },
            Op::SetProp {
                id: 2,
                prop: <Prop as HostProps>::reset(&line).unwrap(),
            },
        ],
    );
    let b = behavior(&c.commit().unwrap()).unwrap();
    assert!(!b.smooth_wheel && !b.wheel_momentum);
    assert_eq!(b.wheel_line_height, Points::ZERO);
}

#[test]
fn multiline_inputs_grow_with_their_text() {
    let mut c = input_core();
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(true),
    })
    .unwrap();
    c.commit();
    // 50 characters at 8pt in 308pt: two lines.
    c.input_changed(2, &"x".repeat(50), 1);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(44.0));
    // A trailing line break starts an empty line that still takes space.
    c.input_changed(2, "x\n", 2);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(28.0));
}

#[test]
fn font_scale_scales_text_that_allows_it() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "abc".into(),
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
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 5,
                text: "abc".into(),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::AllowFontScaling(false),
            },
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 1,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c.set_font_scale(2.0);
    let batch = c.commit().unwrap();
    let size = |id| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { id: i, text, .. } if *i == id => {
                Some(text.spans[0].style.font_size.0)
            }
            _ => None,
        })
    };
    assert_eq!(size(2), Some(28.0));
    assert_eq!(size(4), None, "text without font scaling is unchanged");
}

/// A label that follows app state goes alone, not with all the view's
/// props; any other change (or the first props) sends them all.
#[test]
fn a_changing_label_is_sent_alone() {
    use crate::props::AccessibilityProp;
    let label = |v: &str| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::Label(Some(v.into()))),
    };
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            label("0 items"),
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(i, MountItem::ViewProps { id: 2, props } if props.accessibility.label.as_deref() == Some("0 items"))));
    apply(&mut c, vec![label("1 item")]);
    let batch = c.commit().unwrap();
    assert_eq!(batch.items.len(), 1, "{:?}", batch.items);
    assert!(
        matches!(&batch.items[0], MountItem::AccessibilityLabel { id: 2, label: Some(l) } if &**l == "1 item")
    );
    // With another prop in the same commit, everything goes once.
    apply(
        &mut c,
        vec![
            label("2 items"),
            Op::SetProp {
                id: 2,
                prop: Prop::TestId(Some("counter".into())),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(batch.items.len(), 1, "{:?}", batch.items);
    assert!(
        matches!(&batch.items[0], MountItem::ViewProps { id: 2, props } if props.accessibility.label.as_deref() == Some("2 items"))
    );
}

#[test]
fn controls_exclude_inline_text_spans_but_keep_inline_attachment_views() {
    let mut c = core();
    let (ctrl, para, span, raw, badge) = (2, 4, 6, 8, 10);
    views(&mut c, &[(ctrl, ROOT_ID, "")]);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: para,
                tag: Tag::Text,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: para,
                before: None,
            },
            Op::Create {
                id: span,
                tag: Tag::Text,
            },
            Op::Insert {
                parent: para,
                child: span,
                before: None,
            },
            Op::CreateText {
                id: raw,
                text: "Label ".into(),
            },
            Op::Insert {
                parent: span,
                child: raw,
                before: None,
            },
            Op::Create {
                id: badge,
                tag: Tag::View,
            },
            class_op(badge, "w-[10px] h-[10px]"),
            Op::Insert {
                parent: span,
                child: badge,
                before: None,
            },
            controls_op(ctrl, &[span, raw, badge]),
        ],
    );
    let batch = c.commit().unwrap();
    let created = created_in(&batch);
    assert!(created.contains(&para));
    assert!(created.contains(&badge));
    assert!(!created.contains(&span));
    assert!(!created.contains(&raw));
    assert_eq!(
        a11y_in(&batch, ctrl).map(|a| a.controls.as_slice()),
        Some(&[badge][..])
    );
}

#[test]
fn right_to_left_text_alignment_stays_physical() {
    let mut c = core();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let mut ops = Vec::new();
    // Classes and style keys alike: `left` and `right` keep their sides,
    // `start` and `end` follow the direction (CSS).
    for (id, classes, align) in [
        (2, "text-left", None),
        (4, "text-end", None),
        (6, "text-right", None),
        (8, "", Some("left")),
        (10, "", Some("end")),
        (12, "", Some("start")),
    ] {
        ops.extend([
            Op::Create { id, tag: Tag::Text },
            class_op(id, classes),
            style_op(
                id,
                &align
                    .map(|a| vec![("textAlign", StyleValue::Str(a))])
                    .unwrap_or_default(),
            ),
            Op::CreateText {
                id: id + 1,
                text: "hello".into(),
            },
            Op::Insert {
                parent: id,
                child: id + 1,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let align = |id| {
        batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: i, text, .. } if *i == id => Some(text.align),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(align(2), TextAlign::Left);
    assert_eq!(align(4), TextAlign::Left);
    assert_eq!(align(6), TextAlign::Right);
    assert_eq!(align(8), TextAlign::Left);
    assert_eq!(align(10), TextAlign::Left);
    assert_eq!(align(12), TextAlign::Right);
}

/// A text without a `transition` of its own eases the color it inherits
/// with the view that sets it, as CSS's inherited `color` follows its
/// parent's animated value (#5076); its own transition, or a nearer view
/// setting the color without one, wins.
#[test]
fn a_text_eases_its_inherited_color_with_the_view_that_sets_it() {
    use crate::TransitionProps;
    let text = |id: NodeId, raw: NodeId, parent: NodeId| {
        vec![
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: raw,
                text: "Hello".into(),
            },
            Op::Insert {
                parent: id,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]
    };
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "text-red-600 transition-colors duration-[10000] ease-linear",
    );
    apply(&mut c, text(3, 4, 2));
    // A nearer view sets the color with no transition: the color snaps.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            class_op(5, "text-blue-600"),
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    apply(&mut c, text(6, 7, 5));
    // Its own transition wins.
    apply(&mut c, text(8, 9, 2));
    apply(&mut c, vec![class_op(8, "transition-opacity")]);
    let batch = c.commit().unwrap();
    let t = view_style_of(&batch, 3)
        .and_then(|s| s.transition)
        .expect("the inherited color transition");
    assert_eq!(t.properties, TransitionProps(TransitionProps::COLORS));
    assert_eq!(t.duration, 10000.0);
    assert!(view_style_of(&batch, 6).is_none_or(|s| s.transition.is_none()));
    let own = view_style_of(&batch, 8).and_then(|s| s.transition).unwrap();
    assert_eq!(own.properties, TransitionProps(TransitionProps::OPACITY));

    // The view drops its transition: the text follows.
    apply(&mut c, vec![class_op(2, "text-blue-600")]);
    let batch = c.commit().unwrap();
    let s = view_style_of(&batch, 3).expect("the text's style is sent again");
    assert!(s.transition.is_none());
}

#[test]
fn zoomable_decodes_per_element() {
    use crate::js::host::{HostCx, HostProps};
    // Scroll views and web views share the name: each decodes it as its
    // own prop.
    let decode = |tag: Tag| {
        let mut cx = HostCx::for_element(tag);
        <Prop as HostProps>::decode("zoomable", &HostTestValue::Bool(true), &mut cx)
            .expect("a zoomable prop")
            .expect("a value")
    };
    assert_eq!(
        decode(Tag::WebView),
        Prop::Native(NativeProp::Zoomable(true))
    );
    assert_eq!(decode(Tag::Scroll), Prop::Scroll(ScrollProp::Pinch(true)));
    // Cleared from JS: a web view does not zoom, a scroll view does.
    assert_eq!(
        Prop::Native(NativeProp::Zoomable(true)).reset(),
        Some(Prop::Native(NativeProp::Zoomable(false)))
    );
    assert_eq!(
        Prop::Scroll(ScrollProp::Pinch(false)).reset(),
        Some(Prop::Scroll(ScrollProp::Pinch(true)))
    );
}

#[test]
fn macos_backdrop_decodes_and_survives_restyling() {
    use crate::{
        MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState,
        js::host::{HostCx, HostProps},
    };
    let decode = |value: HostTestValue<'_>| {
        let mut cx = HostCx::for_element(Tag::View);
        <Prop as HostProps>::decode("backdrop", &value, &mut cx)
            .expect("a macOS backdrop prop")
            .expect("a value")
    };
    // Its fields default to AppKit's popover material, within the window,
    // active.
    assert_eq!(
        MacOsBackdrop::default(),
        MacOsBackdrop {
            material: MacOsBackdropMaterial::Popover,
            blending: MacOsBackdropBlending::WithinWindow,
            state: MacOsBackdropState::Active,
        }
    );
    // Every material AppKit's roles name decodes from the API's camel case.
    for (name, material) in [
        ("titlebar", MacOsBackdropMaterial::Titlebar),
        ("selection", MacOsBackdropMaterial::Selection),
        ("menu", MacOsBackdropMaterial::Menu),
        ("popover", MacOsBackdropMaterial::Popover),
        ("sidebar", MacOsBackdropMaterial::Sidebar),
        ("headerView", MacOsBackdropMaterial::HeaderView),
        ("sheet", MacOsBackdropMaterial::Sheet),
        ("windowBackground", MacOsBackdropMaterial::WindowBackground),
        ("hudWindow", MacOsBackdropMaterial::HudWindow),
        ("fullScreenUI", MacOsBackdropMaterial::FullScreenUI),
        ("toolTip", MacOsBackdropMaterial::ToolTip),
        (
            "contentBackground",
            MacOsBackdropMaterial::ContentBackground,
        ),
        (
            "underWindowBackground",
            MacOsBackdropMaterial::UnderWindowBackground,
        ),
        (
            "underPageBackground",
            MacOsBackdropMaterial::UnderPageBackground,
        ),
    ] {
        let prop = decode(HostTestValue::object([(
            "material",
            HostTestValue::String(name),
        )]));
        assert_eq!(
            prop,
            Prop::MacOsBackdrop(Some(MacOsBackdrop {
                material,
                ..MacOsBackdrop::default()
            })),
            "{name}"
        );
    }
    for (name, blending) in [
        ("withinWindow", MacOsBackdropBlending::WithinWindow),
        ("behindWindow", MacOsBackdropBlending::BehindWindow),
    ] {
        let prop = decode(HostTestValue::object([(
            "blending",
            HostTestValue::String(name),
        )]));
        assert_eq!(
            prop,
            Prop::MacOsBackdrop(Some(MacOsBackdrop {
                material: MacOsBackdropMaterial::default(),
                blending,
                state: MacOsBackdropState::default(),
            })),
            "{name}"
        );
    }
    for (name, state) in [
        (
            "followsWindowActiveState",
            MacOsBackdropState::FollowsWindowActiveState,
        ),
        ("active", MacOsBackdropState::Active),
        ("inactive", MacOsBackdropState::Inactive),
    ] {
        let prop = decode(HostTestValue::object([(
            "state",
            HostTestValue::String(name),
        )]));
        assert_eq!(
            prop,
            Prop::MacOsBackdrop(Some(MacOsBackdrop {
                material: MacOsBackdropMaterial::default(),
                blending: MacOsBackdropBlending::default(),
                state,
            })),
            "{name}"
        );
    }
    // The host prop's object names AppKit's roles, blending and state.
    let prop = decode(HostTestValue::object([
        ("material", HostTestValue::String("hudWindow")),
        ("blending", HostTestValue::String("behindWindow")),
        ("state", HostTestValue::String("followsWindowActiveState")),
    ]));
    let backdrop = MacOsBackdrop {
        material: MacOsBackdropMaterial::HudWindow,
        blending: MacOsBackdropBlending::BehindWindow,
        state: MacOsBackdropState::FollowsWindowActiveState,
    };
    assert_eq!(prop, Prop::MacOsBackdrop(Some(backdrop)));
    // Left out fields take their defaults.
    assert_eq!(
        decode(HostTestValue::Object(Vec::new())),
        Prop::MacOsBackdrop(Some(MacOsBackdrop::default()))
    );
    // An unknown name, the kebab case the API no longer writes included,
    // and a field of another type keep the default: a prop never fails.
    for value in [
        HostTestValue::String("unknown"),
        HostTestValue::String("hud-window"),
        HostTestValue::String("behind-window"),
        HostTestValue::Number(1.0),
    ] {
        assert_eq!(
            decode(HostTestValue::object([("material", value)])),
            Prop::MacOsBackdrop(Some(MacOsBackdrop::default()))
        );
    }
    // A value that is not an object clears the prop, as null does.
    assert_eq!(
        decode(HostTestValue::String("hudWindow")),
        Prop::MacOsBackdrop(None)
    );

    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: prop.clone(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .macos_backdrop,
        Some(backdrop)
    );
    // Restyling preserves the platform prop, whether or not it has a blur.
    c.apply(style_op(
        2,
        &[("backdropFilter", StyleValue::Str("blur(30px)"))],
    ))
    .unwrap();
    assert_eq!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .macos_backdrop,
        Some(backdrop)
    );
    // A cleared key resets the prop to none.
    c.apply(Op::SetProp {
        id: 2,
        prop: <Prop as HostProps>::reset(&prop).unwrap(),
    })
    .unwrap();
    assert_eq!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .macos_backdrop,
        None
    );
    // The host decoder's null does the same.
    assert_eq!(decode(HostTestValue::Null), Prop::MacOsBackdrop(None));
}

/// `overflow-hidden text-ellipsis whitespace-nowrap` is cut as `truncate`;
/// without clipping or an ellipsis set, the line overflows.
#[test]
fn a_clipped_nowrap_text_with_an_ellipsis_is_cut_at_its_box() {
    // `(max_lines, no_wrap, width)` of a long text in an 80pt view.
    fn laid(view: &str, text: Op) -> (u32, bool, f32) {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
        c.set_tokens(crate::element::tokens::sample());
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::View,
                },
                class_op(2, view),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Text,
                },
                text,
                Op::CreateText {
                    id: 4,
                    text: "hello world this is a long title".into(),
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
        let batch = c.commit().unwrap();
        mounted_text(&batch).unwrap()
    }
    fn mounted_text(batch: &MountBatch) -> Option<(u32, bool, f32)> {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Text {
                id: 3,
                text,
                content,
                ..
            } => Some((text.max_lines, text.no_wrap, content.size.width.0)),
            _ => None,
        })
    }
    let cut = (1, false, 80.0);
    let truncate = laid("w-20", class_op(3, "truncate"));
    assert_eq!(truncate, cut);
    for classes in [
        "overflow-hidden text-ellipsis whitespace-nowrap",
        "overflow-hidden text-ellipsis whitespace-nowrap line-clamp-none",
    ] {
        assert_eq!(laid("w-20", class_op(3, classes)), cut, "{classes}");
    }
    // `white-space` inherits; `overflow` and `text-overflow` are the text's.
    assert_eq!(
        laid(
            "w-20 whitespace-nowrap",
            class_op(3, "overflow-hidden text-ellipsis")
        ),
        cut
    );
    assert_eq!(
        laid(
            "w-20 whitespace-nowrap",
            style_op(
                3,
                &[
                    ("overflow", StyleValue::Str("hidden")),
                    ("textOverflow", StyleValue::Str("ellipsis")),
                ],
            ),
        ),
        cut
    );
    for classes in [
        "overflow-hidden text-clip whitespace-nowrap",
        "text-ellipsis whitespace-nowrap",
        "overflow-hidden whitespace-nowrap",
    ] {
        let (max_lines, no_wrap, width) = laid("w-20", class_op(3, classes));
        assert_eq!((max_lines, no_wrap), (0, true), "{classes}");
        assert!(width > 80.0, "{classes}: one line past the box, {width}");
    }

    // Toggling the clipping updates the line.
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
    c.set_tokens(crate::element::tokens::sample());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "w-20"),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            class_op(3, "overflow-hidden text-ellipsis whitespace-nowrap"),
            Op::CreateText {
                id: 4,
                text: "hello world this is a long title".into(),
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
    assert_eq!(mounted_text(&c.commit().unwrap()), Some(cut));
    c.apply(class_op(3, "text-ellipsis whitespace-nowrap"))
        .unwrap();
    let (max_lines, no_wrap, _) = mounted_text(&c.commit().unwrap()).unwrap();
    assert_eq!((max_lines, no_wrap), (0, true));
    c.apply(class_op(
        3,
        "overflow-hidden text-ellipsis whitespace-nowrap",
    ))
    .unwrap();
    assert_eq!(mounted_text(&c.commit().unwrap()), Some(cut));
}

#[test]
fn text_inherits_from_views_and_classes_set_props() {
    let mut c = core();
    view_with_classes(&mut c, 2, "text-white text-lg text-center");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            class_op(3, "line-clamp-2 font-bold"),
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
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id: 3, text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text.spans[0].style.color, Color(0xffff_ffff));
    assert_eq!(text.spans[0].style.font_size, Points(18.0));
    assert_eq!(text.spans[0].style.font_weight, 700);
    assert_eq!(text.align, TextAlign::Center);
    assert_eq!(text.max_lines, 2);
    // A container's text style change reaches the text inside.
    c.apply(class_op(2, "text-black text-lg")).unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(i, MountItem::Text { id: 3, text, .. } if text.spans[0].style.color == Color(0x0000_00ff))));
}

#[test]
fn font_feature_settings_are_available_on_mounted_text() {
    let mut c = core();
    view_with_classes(&mut c, 2, "font-features-['ss01'_2,'liga'_off]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            style_op(3, &[("fontVariant", StyleValue::Str("lining-nums"))]),
            Op::CreateText {
                id: 4,
                text: "Lining figures".into(),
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
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Text { id: 3, text, .. } => Some(text),
            _ => None,
        })
        .unwrap();
    let style = &text.spans[0].style;
    assert!(style.font_variant.has(crate::FontVariant::LINING_NUMS));
    assert_eq!(style.font_feature_settings.css(), "\"liga\" 0, \"ss01\" 2");
    c.apply(style_op(
        3,
        &[("fontFeatureSettings", StyleValue::Str("normal"))],
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(i, MountItem::Text { id: 3, text, .. } if text.spans[0].style.font_feature_settings == Default::default())));
}

#[test]
fn font_variation_settings_inherit_as_a_whole_and_reset() {
    let mut c = core();
    view_with_classes(&mut c, 2, "[font-variation-settings:'GRAD'_150,'wdth'_75]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "Selected".into(),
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
    let mounted = |c: &mut Core<_>| {
        let batch = c.commit().unwrap();
        batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Text { id: 3, text, .. } => {
                    Some(text.spans[0].style.font_variation_settings.css())
                }
                _ => None,
            })
            .expect("the text is mounted again")
    };
    assert_eq!(mounted(&mut c), "\"GRAD\" 150, \"wdth\" 75");
    for (own, css) in [
        (StyleValue::Str("'wdth' 60"), "\"wdth\" 60"),
        (StyleValue::Str("normal"), "normal"),
        (StyleValue::Null, "\"GRAD\" 150, \"wdth\" 75"),
    ] {
        c.apply(style_op(3, &[("fontVariationSettings", own)]))
            .unwrap();
        assert_eq!(mounted(&mut c), css);
    }
}

#[test]
fn font_smoothing_defaults_to_platform_rendering_and_a_span_can_use_auto() {
    assert_eq!(crate::FontSmoothing::default(), crate::FontSmoothing::Auto);
    // Only `auto` and `antialiased`: CSS's `subpixel-antialiased` draws as
    // `auto`, and `none` would do nothing outside macOS.
    for value in ["none", "subpixel-antialiased"] {
        assert_eq!(
            crate::StyleKey::FontSmoothing.parse_value(StyleValue::Str(value)),
            Err(crate::StyleError::InvalidValue),
            "{value}"
        );
    }
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "hello ".into(),
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::Text,
            },
            style_op(5, &[("fontSmoothing", StyleValue::Str("auto"))]),
            Op::CreateText {
                id: 6,
                text: "world".into(),
            },
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 5,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let smoothing = |batch: &MountBatch| {
        batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: 3, text, .. } => Some(
                    text.spans
                        .iter()
                        .map(|s| s.style.font_smoothing)
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .unwrap()
    };
    let default_and_auto = [None, Some(crate::FontSmoothing::Auto)];
    let batch = c.commit().unwrap();
    assert_eq!(smoothing(&batch), default_and_auto);
    c.apply(class_op(2, "antialiased")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        smoothing(&batch),
        [
            Some(crate::FontSmoothing::Antialiased),
            Some(crate::FontSmoothing::Auto),
        ]
    );
    // Tailwind's `subpixel-antialiased` is `-webkit-font-smoothing: auto`
    // (the runs, alike now, are one).
    c.apply(class_op(2, "subpixel-antialiased")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(smoothing(&batch), [Some(crate::FontSmoothing::Auto)]);
    c.apply(class_op(2, "")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(smoothing(&batch), default_and_auto);
}

#[test]
fn text_indent_reaches_the_engine() {
    let engine = IndentEngine::default();
    let mut c = Core::new(engine.clone(), size_pt(320.0, 480.0));
    c.set_tokens(crate::element::tokens::sample());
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
                    ("fontSize", StyleValue::Number(20.0)),
                    ("textIndent", StyleValue::Str("2em")),
                ],
            ),
            Op::CreateText {
                id: 3,
                text: "hello".into(),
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
    c.commit().unwrap();
    // `em` is of the block's font size.
    assert_eq!(engine.indent.get(), Some(Some(Points(40.0))));

    // A content box inherits the indent of the views around it, and a
    // change of it reaches the engine again.
    let engine = IndentEngine::default();
    let mut c = Core::new(engine.clone(), size_pt(320.0, 480.0));
    c.set_tokens(crate::element::tokens::sample());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("textIndent", StyleValue::Number(12.0))]),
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
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert_eq!(engine.indent.get(), Some(Some(Points(12.0))));
    // A change of it reaches the engine again.
    apply(
        &mut c,
        vec![style_op(2, &[("textIndent", StyleValue::Number(20.0))])],
    );
    c.commit().unwrap();
    assert_eq!(engine.indent.get(), Some(Some(Points(20.0))));

    // `em` of a font size that is itself relative: 10 × 1.5 × 2.
    let engine = IndentEngine::default();
    let mut c = Core::new(engine.clone(), size_pt(320.0, 480.0));
    c.set_tokens(crate::element::tokens::sample());
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("fontSize", StyleValue::Number(10.0))]),
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            style_op(
                3,
                &[
                    ("fontSize", StyleValue::Str("1.5em")),
                    ("textIndent", StyleValue::Str("2em")),
                ],
            ),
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
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    assert_eq!(engine.indent.get(), Some(Some(Points(30.0))));
}

#[test]
fn the_approx_engine_indents_a_paragraphs_first_line() {
    use crate::text::{ApproxTextEngine, TextOptions};
    let engine = ApproxTextEngine;
    let mut text = AttributedText::default();
    text.push(
        "abc",
        ResolvedTextStyle {
            font_size: Points(10.0),
            ..Default::default()
        },
    );
    // Three characters 5.5 wide, 12 high.
    let plain = engine.measure(&engine.prepare(&text), None);
    assert_eq!(plain, size_pt(16.5, 12.0));
    let indented = engine.prepare_with(
        &text,
        &Default::default(),
        &TextOptions::default().indent(Points(7.0)),
    );
    let size = engine.measure(&indented, None);
    assert!((size.width.0 - 23.5).abs() < 0.01, "{size:?}");
    // The first line holds 13: two characters, and the third wraps.
    let wrapped = engine.measure(&indented, Some(Points(20.0)));
    assert_eq!(wrapped.height, Points(24.0));
    assert!((wrapped.width.0 - 20.0).abs() < 0.01, "{wrapped:?}");
    // A negative indent is no indent (`TextOptions` drops it).
    let hanging = engine.prepare_with(
        &text,
        &Default::default(),
        &TextOptions::default().indent(Points(-7.0)),
    );
    assert_eq!(engine.measure(&hanging, None), plain);
}

#[test]
fn texts_inherit_white_space_and_user_select_from_views() {
    let mut c = core();
    view_with_classes(&mut c, 2, "whitespace-nowrap select-text");
    let mut ops = Vec::new();
    for (id, classes) in [
        (3, ""),
        (5, "select-none whitespace-normal"),
        (7, "select-none md:select-auto"),
    ] {
        ops.extend([
            Op::Create { id, tag: Tag::Text },
            class_op(id, classes),
            Op::CreateText {
                id: id + 1,
                text: "hello".into(),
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
    let text = |batch: &MountBatch, id| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Text { id: i, text, .. } if *i == id => {
                Some((text.no_wrap, text.selectable))
            }
            _ => None,
        })
    };
    // As CSS's `white-space` and `user-select: auto`, a view's reach the
    // texts in it; a text's own win.
    assert_eq!(text(&batch, 3), Some((true, Some(true))));
    assert_eq!(text(&batch, 5), Some((false, Some(false))));
    assert_eq!(text(&batch, 7), Some((true, Some(false))));
    // `select-auto` takes the view's again (the window is 320 wide; at md
    // it applies).
    c.set_viewport(size_pt(800.0, 480.0));
    let batch = c.commit().unwrap();
    assert_eq!(text(&batch, 7), Some((true, Some(true))));
    // The view's change reaches them.
    c.apply(class_op(2, "truncate")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(text(&batch, 3), Some((true, None)));
}

#[test]
fn text_inherits_a_rows_positional_classes() {
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    let add_row = |c: &mut Core<FakeEngine>, row: NodeId| {
        apply(
            c,
            vec![
                Op::Create {
                    id: row,
                    tag: Tag::View,
                },
                class_op(row, "text-black last:text-white"),
                Op::Create {
                    id: row + 1,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: row + 2,
                    text: "label".into(),
                },
                Op::Insert {
                    parent: row + 1,
                    child: row + 2,
                    before: None,
                },
                Op::Insert {
                    parent: row,
                    child: row + 1,
                    before: None,
                },
                Op::Insert {
                    parent: 2,
                    child: row,
                    before: None,
                },
            ],
        );
    };
    let color = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { id: t, text, .. } if *t == id => Some(text.spans[0].style.color),
            _ => None,
        })
    };
    add_row(&mut c, 10);
    add_row(&mut c, 20);
    let batch = c.commit().unwrap();
    assert_eq!(color(&batch, 11), Some(Color(0x0000_00ff)));
    assert_eq!(color(&batch, 21), Some(Color(0xffff_ffff)));
    // A row after it: the label of the row that was last turns back.
    add_row(&mut c, 30);
    let batch = c.commit().unwrap();
    assert_eq!(color(&batch, 21), Some(Color(0x0000_00ff)));
    assert_eq!(color(&batch, 31), Some(Color(0xffff_ffff)));
}

/// `accessibilityState.invalid` from its JS shape: only `true` marks the
/// content invalid.
#[test]
fn invalid_decodes_from_js() {
    use crate::{
        AccessibilityProp,
        js::host::{HostCx, HostProps},
    };
    let invalid = |v: serde_json::Value| match AccessibilityProp::decode(
        "accessibilityState",
        &J(v),
        &mut HostCx::default(),
    )
    .expect("accessibilityState")
    .expect("a value")
    {
        AccessibilityProp::State(s) => s.invalid,
        p => panic!("{p:?}"),
    };
    assert!(invalid(serde_json::json!({ "invalid": true })));
    assert!(!invalid(serde_json::json!({ "invalid": false })));
    assert!(!invalid(serde_json::json!({})));
    assert!(!invalid(serde_json::json!({ "invalid": "yes" })));
}

/// `accessibilityLiveRegion` from its JS shape, on every platform now that
/// it is one prop (Android's bag took it before).
#[test]
fn a_live_region_decodes_from_js() {
    use crate::{
        AccessibilityProp, LiveRegion,
        js::host::{HostCx, HostProps},
    };
    let decode = |v: serde_json::Value| {
        AccessibilityProp::decode("accessibilityLiveRegion", &J(v), &mut HostCx::default())
            .expect("accessibilityLiveRegion")
            .expect("a value")
    };
    assert_eq!(
        decode(serde_json::json!("polite")),
        AccessibilityProp::LiveRegion(LiveRegion::Polite)
    );
    assert_eq!(
        decode(serde_json::json!("assertive")),
        AccessibilityProp::LiveRegion(LiveRegion::Assertive)
    );
    assert_eq!(
        decode(serde_json::json!("none")),
        AccessibilityProp::LiveRegion(LiveRegion::None)
    );
    assert_eq!(
        decode(serde_json::Value::Null),
        AccessibilityProp::LiveRegion(LiveRegion::None)
    );
    assert_eq!(
        decode(serde_json::json!("yes")),
        AccessibilityProp::LiveRegion(LiveRegion::None)
    );
}

/// `accessibilityDescription` from JS, and what platforms with one place
/// for everything read after the name get from it.
#[test]
fn a_description_decodes_and_joins_the_hint() {
    use crate::{
        Accessibility, AccessibilityProp,
        js::host::{HostCx, HostProps},
    };
    let decode = |v: serde_json::Value| {
        AccessibilityProp::decode("accessibilityDescription", &J(v), &mut HostCx::default())
            .expect("decodes")
            .expect("a value")
    };
    assert_eq!(
        decode(serde_json::json!("This can't be undone.")),
        AccessibilityProp::Description(Some("This can't be undone.".into()))
    );
    assert_eq!(
        decode(serde_json::Value::Null),
        AccessibilityProp::Description(None)
    );
    let mut a = Accessibility::default();
    assert_eq!(a.help_text(None), None);
    a.description = Some("The whole album".into());
    assert_eq!(a.help_text(None).as_deref(), Some("The whole album"));
    a.hint = Some("Plays it".into());
    assert_eq!(
        a.help_text(None).as_deref(),
        Some("The whole album. Plays it")
    );
    assert_eq!(
        a.help_text(Some("3 of 10")).as_deref(),
        Some("3 of 10. The whole album. Plays it")
    );
    // An empty one adds nothing.
    a.description = Some("".into());
    assert_eq!(a.help_text(None).as_deref(), Some("Plays it"));
    // A part that ends its sentence keeps its own mark, not a second one.
    a.description = Some("This can't be undone.".into());
    a.hint = Some("Opens it".into());
    assert_eq!(
        a.help_text(None).as_deref(),
        Some("This can't be undone. Opens it")
    );
    a.description = Some("Really?".into());
    assert_eq!(a.help_text(None).as_deref(), Some("Really? Opens it"));
    // Full-width marks take no space after them.
    a.description = Some("此操作无法撤销。".into());
    a.hint = Some("打开它".into());
    assert_eq!(a.help_text(None).as_deref(), Some("此操作无法撤销。打开它"));
    a.description = Some("确定删除吗？".into());
    assert_eq!(a.help_text(None).as_deref(), Some("确定删除吗？打开它"));
}

#[test]
fn text_shrinks_to_fit_its_lines() {
    let mut c = Core::new(crate::text::ApproxTextEngine, size_pt(320.0, 480.0));
    let ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Text,
        },
        Op::SetStyle {
            id: 2,
            style: style(&[
                ("width", StyleValue::Number(60.0)),
                ("fontSize", StyleValue::Number(20.0)),
                ("numberOfLines", StyleValue::Number(1.0)),
            ]),
            patch: Default::default(),
        },
        Op::SetProp {
            id: 2,
            prop: Prop::AdjustsFontSizeToFit(true),
        },
        Op::CreateText {
            id: 3,
            text: "Hello world".into(),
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
    ];
    for op in ops {
        c.apply(op).unwrap();
    }
    let batch = c.commit().unwrap();
    let size = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text.spans[0].style.font_size.0),
            _ => None,
        })
        .unwrap();
    // 11 characters at 0.55 em in 60pt: at most ~9.9pt.
    assert!(size < 10.0 && size > 9.0, "{size}");
}

#[test]
fn approx_engine_and_offscreen_text_estimate_agree_on_line_height() {
    let mut text = crate::AttributedText::default();
    text.push(
        "hello",
        crate::ResolvedTextStyle {
            font_size: px(14.0),
            line_height: px(28.0),
            ..Default::default()
        },
    );
    let estimated = super::estimate_text(&text, None, None);
    assert_eq!(estimated.height, px(28.0));

    let mut c = Core::new(crate::text::ApproxTextEngine, size_pt(320.0, 480.0));
    for op in [
        Op::Create {
            id: 2,
            tag: Tag::Text,
        },
        Op::SetStyle {
            id: 2,
            style: style(&[
                ("fontSize", StyleValue::Number(14.0)),
                ("lineHeight", StyleValue::Number(28.0)),
            ]),
            patch: Default::default(),
        },
        Op::CreateText {
            id: 3,
            text: "hello\nworld".into(),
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
    ] {
        c.apply(op).unwrap();
    }
    let batch = c.commit().unwrap();
    let frame = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Frame { id: 2, frame } => Some(*frame),
            _ => None,
        })
        .unwrap();
    assert_eq!(frame.size.height, px(56.0));
}

#[test]
fn texts_inside_attachments_take_the_color_of_the_text_around() {
    // `<Text style={{ color }}>a <Text>b <View><Text>chip</Text></View></Text></Text>`:
    // the chip's text is the paragraph's color (CSS `color` inherits into
    // an inline block), its font size its own, and it follows a change.
    let mut c = core();
    let raw = |id, text: &str| Op::CreateText {
        id,
        text: text.into(),
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let text = |id| Op::Create { id, tag: Tag::Text };
    apply(
        &mut c,
        vec![
            text(2),
            style_op(
                2,
                &[
                    ("color", StyleValue::Str("#ff0000")),
                    ("fontSize", StyleValue::Number(20.0)),
                ],
            ),
            raw(3, "a "),
            text(4),
            raw(5, "b "),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            text(7),
            raw(8, "chip"),
            // A second chip whose text sets its own color.
            Op::Create {
                id: 9,
                tag: Tag::View,
            },
            text(10),
            style_op(10, &[("color", StyleValue::Str("#0000ff"))]),
            raw(11, "own"),
            insert(7, 8),
            insert(6, 7),
            insert(10, 11),
            insert(9, 10),
            insert(4, 5),
            insert(4, 6),
            insert(4, 9),
            insert(2, 3),
            insert(2, 4),
            insert(ROOT_ID, 2),
        ],
    );
    let style_of = |batch: &MountBatch, id| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { id: i, text, .. } if *i == id => Some(text.spans[0].style),
            _ => None,
        })
    };
    let (red, green, blue) = (Color(0xff00_00ff), Color(0x00ff_00ff), Color(0x0000_ffff));
    let batch = c.commit().unwrap();
    let chip = style_of(&batch, 7).expect("the chip's text");
    assert_eq!(chip.color, red);
    assert_eq!(chip.font_size, ResolvedTextStyle::default().font_size);
    assert_eq!(style_of(&batch, 10).map(|s| s.color), Some(blue));
    // The paragraph's color changes: the chip's text follows.
    c.apply(style_op(2, &[("color", StyleValue::Str("#00ff00"))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(style_of(&batch, 7).map(|s| s.color), Some(green));
    // A span's color is nearer.
    c.apply(style_op(4, &[("color", StyleValue::Str("#ffff00"))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        style_of(&batch, 7).map(|s| s.color),
        Some(Color(0xffff_00ff))
    );
    // The one with a color of its own keeps it (and is not sent again).
    assert_ne!(
        style_of(&batch, 10).map(|s| s.color),
        Some(Color(0xffff_00ff))
    );
}

#[test]
fn a_text_built_apart_takes_what_it_inherits_where_it_joins() {
    // A text and an input built while out of the tree (a component's
    // children wait for its view to be made, a slot's content for its
    // target) and placed later under a view styling its text: built again
    // with what that view passes on, as CSS's cascade follows a node moved;
    // so are a text and an input moved from one view to another, and ones
    // removed and put back under a view passing nothing. Put back where they
    // take the same, they are not sent again.
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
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
                    ("color", StyleValue::Str("#ff0000")),
                    ("fontSize", StyleValue::Number(20.0)),
                    ("textAlign", StyleValue::Str("center")),
                ],
            ),
            insert(ROOT_ID, 2),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("color", StyleValue::Str("#0000ff"))]),
            insert(ROOT_ID, 3),
            // A view holding the text, out of the tree.
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 11,
                text: "late".into(),
            },
            insert(10, 11),
            insert(4, 10),
            Op::Create {
                id: 12,
                tag: Tag::Input,
            },
            insert(4, 12),
        ],
    );
    c.commit();
    let mounted = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Text { id: 10, text, .. } => Some(text.clone()),
            _ => None,
        })
    };
    let input = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Input { id: 12, config } => Some(config.style),
            _ => None,
        })
    };
    c.apply(insert(2, 4)).unwrap();
    let batch = c.commit().unwrap();
    let text = mounted(&batch).expect("the text mounted");
    assert_eq!(text.spans[0].style.color, Color(0xff00_00ff));
    assert_eq!(text.spans[0].style.font_size, Points(20.0));
    assert_eq!(text.align, TextAlign::Center);
    let style = input(&batch).expect("the input mounted");
    assert_eq!(style.color, Color(0xff00_00ff));
    assert_eq!(style.font_size, Points(20.0));
    c.apply(insert(3, 4)).unwrap();
    let batch = c.commit().unwrap();
    let text = mounted(&batch).expect("the text mounted again");
    assert_eq!(text.spans[0].style.color, Color(0x0000_ffff));
    assert_eq!(text.align, TextAlign::Auto);
    let style = input(&batch).expect("the input mounted again");
    assert_eq!(style.color, Color(0x0000_ffff));
    // Out of the tree for a commit, as a closed `Collapsible`'s content.
    c.apply(Op::Remove {
        parent: 3,
        child: 4,
    })
    .unwrap();
    c.commit();
    c.apply(insert(ROOT_ID, 4)).unwrap();
    let batch = c.commit().unwrap();
    let text = mounted(&batch).expect("the text mounted once more");
    assert_eq!(text.spans[0].style.color, Color(0x0000_00ff));
    let style = input(&batch).expect("the input mounted once more");
    assert_eq!(style.color, Color(0x0000_00ff));
    c.apply(Op::Remove {
        parent: ROOT_ID,
        child: 4,
    })
    .unwrap();
    c.commit();
    c.apply(insert(ROOT_ID, 4)).unwrap();
    let batch = c.commit().unwrap();
    assert!(mounted(&batch).is_none());
    assert!(input(&batch).is_none());
}

/// A text sized by its content holding an attachment sized by the text's
/// width (a cyclic percentage, as CSS calls it) settles: its attachments
/// take its width once per commit, it keeps the width it then takes, and
/// later changes that leave that width alone do not fit them again (each
/// fit would widen the text again).
#[test]
fn an_attachment_sized_by_a_text_sized_by_it_settles() {
    let mut c = Core::new(AttachmentWidthEngine, size_pt(320.0, 480.0));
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
                    ("flexDirection", StyleValue::Str("row")),
                    ("alignItems", StyleValue::Str("flex-start")),
                ],
            ),
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "abcd".into(),
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(
                5,
                &[
                    ("width", StyleValue::Str("100%")),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 3,
                child: 5,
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
    let batch = c.commit().unwrap();
    // Its 4 characters (32pt), then the attachment in that width.
    assert_eq!(frame_of(&batch, 5).map(|f| f.size.width.0), Some(32.0));
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.width.0), Some(64.0));
    assert!(c.commit().is_none(), "nothing changed");
    // Text of the same width, laid out again: neither grows.
    for text in ["abce", "abcd"] {
        apply(
            &mut c,
            vec![Op::SetText {
                id: 4,
                text: text.into(),
            }],
        );
        let batch = c.commit().unwrap();
        assert_eq!(frame_of(&batch, 5), None, "the attachment keeps its size");
        assert_eq!(frame_of(&batch, 3), None, "the text keeps its size");
    }
}

#[test]
fn dirty_attachment_in_shrink_to_fit_text_expands_past_cached_width() {
    let mut c = Core::new(AttachmentWidthEngine, size_pt(500.0, 480.0));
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
                    ("flexDirection", StyleValue::Str("column")),
                    ("alignItems", StyleValue::Str("flex-end")),
                    ("width", StyleValue::Number(500.0)),
                ],
            ),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("flexDirection", StyleValue::Str("column")),
                    ("maxWidth", StyleValue::Str("78%")),
                ],
            ),
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Str("100%")),
                    ("maxWidth", StyleValue::Str("100%")),
                ],
            ),
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(
                5,
                &[
                    ("width", StyleValue::Str("100%")),
                    ("maxWidth", StyleValue::Str("100%")),
                ],
            ),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("width", StyleValue::Number(0.0)),
                    ("maxWidth", StyleValue::Str("100%")),
                    ("height", StyleValue::Number(20.0)),
                ],
            ),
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
    let initial = c.commit().unwrap();
    assert_eq!(frame_of(&initial, 5).map(|f| f.size.width.0), Some(0.0));

    apply(
        &mut c,
        vec![style_op(
            6,
            &[
                ("width", StyleValue::Number(240.0)),
                ("maxWidth", StyleValue::Str("100%")),
                ("height", StyleValue::Number(120.0)),
            ],
        )],
    );
    let loaded = c.commit().unwrap();
    assert_eq!(frame_of(&loaded, 5).map(|f| f.size.width.0), Some(240.0));
    assert_eq!(frame_of(&loaded, 3).map(|f| f.size.width.0), Some(240.0));

    apply(
        &mut c,
        vec![style_op(
            6,
            &[
                ("width", StyleValue::Number(800.0)),
                ("maxWidth", StyleValue::Str("100%")),
                ("height", StyleValue::Number(200.0)),
            ],
        )],
    );
    let clamped = c.commit().unwrap();
    assert_eq!(frame_of(&clamped, 5).map(|f| f.size.width.0), Some(390.0));
    assert_eq!(frame_of(&clamped, 3).map(|f| f.size.width.0), Some(390.0));
}

/// An attachment is laid out in the width of its text's content box, as
/// CSS lays out an `inline-block` in its containing block: a percentage
/// width is of that width, content wider than it wraps, and content
/// narrower than it keeps its own size. A narrower text lays them out
/// again.
#[test]
fn attachments_are_laid_out_in_their_texts_width() {
    let mut c = core();
    let raw = |id, text: &str| Op::CreateText {
        id,
        text: text.into(),
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            raw(3, "ab"),
            // Half the text's width.
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Str("50%")),
                    ("height", StyleValue::Number(10.0)),
                ],
            ),
            // A card holding 60 characters (480pt on one line), in words
            // that wrap: a single word that long would keep its width, as
            // an `inline-block`'s min-content does.
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            raw(7, &"xxx ".repeat(15)),
            insert(6, 7),
            insert(5, 6),
            // A badge of its own size.
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(
                8,
                &[
                    ("width", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(12.0)),
                ],
            ),
            insert(2, 3),
            insert(2, 4),
            insert(2, 5),
            insert(2, 8),
            style_op(2, &[("padding", StyleValue::Number(10.0))]),
            insert(ROOT_ID, 2),
        ],
    );
    let sizes = |c: &mut Core<FakeEngine>| {
        let batch = c.commit().unwrap();
        let texts = batch
            .items
            .iter()
            .filter(|i| matches!(i, MountItem::Text { id: 2, .. }))
            .count();
        assert_eq!(
            texts, 1,
            "the text is sent once, with its attachments' sizes"
        );
        let text = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: 2, text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("the text is built again");
        let sizes: Vec<_> = text
            .attachments
            .iter()
            .map(|a| (a.width.0, a.height.0))
            .collect();
        (batch, sizes)
    };
    // 320pt wide, 300pt of content.
    let (batch, attached) = sizes(&mut c);
    assert_eq!(attached, vec![(150.0, 10.0), (300.0, 32.0), (20.0, 12.0)]);
    assert_eq!(frame_of(&batch, 4).map(|f| f.size.width.0), Some(150.0));
    assert_eq!(
        frame_of(&batch, 6).map(|f| (f.size.width.0, f.size.height.0)),
        Some((300.0, 32.0))
    );

    // 200pt wide, 180pt of content.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(200.0)),
                ("padding", StyleValue::Number(10.0)),
            ],
        )],
    );
    let (batch, attached) = sizes(&mut c);
    assert_eq!(attached, vec![(90.0, 10.0), (180.0, 48.0), (20.0, 12.0)]);
    assert_eq!(frame_of(&batch, 4).map(|f| f.size.width.0), Some(90.0));
    assert_eq!(
        frame_of(&batch, 5).map(|f| (f.size.width.0, f.size.height.0)),
        Some((180.0, 48.0))
    );
}

/// A label in an attachment as wide as a share of the paragraph around it
/// takes its new box each time the paragraph's width changes: the attachment
/// is laid out again while the texts of the commit make their final layouts,
/// and the texts that queues are not lost.
#[test]
fn a_label_in_an_attachment_follows_the_paragraphs_width() {
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let raw = |id, text: &str| Op::CreateText {
        id,
        text: text.into(),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            class_op(2, "w-80"),
            raw(3, "ab"),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "w-[50%]"),
            Op::Create {
                id: 5,
                tag: Tag::Text,
            },
            raw(6, "label"),
            insert(5, 6),
            insert(4, 5),
            insert(2, 3),
            insert(2, 4),
            insert(ROOT_ID, 2),
        ],
    );
    // The width the label's text is last mounted in, by a commit that leaves
    // nothing for the next one.
    let label = |c: &mut Core<FakeEngine>| {
        let width = c.commit().and_then(|batch| {
            batch.items.iter().rev().find_map(|i| match i {
                MountItem::Text { id: 5, content, .. } => Some(content.size.width.0),
                _ => None,
            })
        });
        assert!(c.commit().is_none(), "nothing is left to lay out");
        width
    };
    let mut widths = vec![label(&mut c)];
    for class in ["w-60", "w-40", "w-80"] {
        apply(&mut c, vec![class_op(2, class)]);
        widths.push(label(&mut c));
    }
    // Its own characters change, in the same box.
    apply(
        &mut c,
        vec![Op::SetText {
            id: 6,
            text: "other".into(),
        }],
    );
    widths.push(label(&mut c));
    assert_eq!(
        widths,
        [160.0, 120.0, 80.0, 160.0, 160.0].map(Some),
        "half the paragraph's width"
    );
}

#[test]
fn max_width_inline_attachment_constrains_percentage_capped_descendants() {
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let push_capped = |ops: &mut Vec<Op>,
                       outer: u32,
                       mid: u32,
                       inner: u32,
                       outer_style: &[(&str, StyleValue)],
                       mid_width: f32| {
        ops.extend([
            Op::Create {
                id: outer,
                tag: Tag::View,
            },
            style_op(outer, outer_style),
            Op::Create {
                id: mid,
                tag: Tag::View,
            },
            style_op(
                mid,
                &[
                    ("width", StyleValue::Number(mid_width)),
                    ("maxWidth", StyleValue::Str("100%")),
                ],
            ),
            Op::Create {
                id: inner,
                tag: Tag::View,
            },
            style_op(
                inner,
                &[
                    ("width", StyleValue::Str("100%")),
                    ("aspectRatio", StyleValue::Number(2.0)),
                ],
            ),
            insert(mid, inner),
            insert(outer, mid),
            insert(2, outer),
        ]);
    };
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Text,
        },
        Op::CreateText {
            id: 3,
            text: "x".into(),
        },
        insert(2, 3),
        style_op(2, &[("padding", StyleValue::Number(10.0))]),
    ];
    // Wide 100%-capped, narrow 100%-capped (shrink-to-fit), fixed 150px-capped,
    // and padded 150px-capped (130px content box with 135px child).
    push_capped(
        &mut ops,
        4,
        5,
        10,
        &[("maxWidth", StyleValue::Str("100%"))],
        1200.0,
    );
    push_capped(
        &mut ops,
        6,
        7,
        11,
        &[("maxWidth", StyleValue::Str("100%"))],
        80.0,
    );
    push_capped(
        &mut ops,
        8,
        9,
        12,
        &[("maxWidth", StyleValue::Number(150.0))],
        600.0,
    );
    push_capped(
        &mut ops,
        13,
        14,
        15,
        &[
            ("maxWidth", StyleValue::Number(150.0)),
            ("padding", StyleValue::Number(10.0)),
        ],
        135.0,
    );
    ops.push(insert(ROOT_ID, 2));
    apply(&mut c, ops);

    let commit_sizes = |c: &mut Core<FakeEngine>| {
        let batch = c.commit().unwrap();
        let text = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: 2, text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("text built");
        let sizes: Vec<_> = text
            .attachments
            .iter()
            .map(|a| (a.width.0, a.height.0))
            .collect();
        (batch, sizes)
    };
    let frame_size =
        |batch: &MountBatch, id| frame_of(batch, id).map(|f| (f.size.width.0, f.size.height.0));

    // 320pt wide, 300pt content width.
    let (batch, sizes) = commit_sizes(&mut c);
    assert_eq!(
        sizes,
        vec![(300.0, 150.0), (80.0, 40.0), (150.0, 75.0), (150.0, 85.0)]
    );
    assert_eq!(frame_size(&batch, 5), Some((300.0, 150.0)));
    assert_eq!(frame_size(&batch, 7), Some((80.0, 40.0)));
    assert_eq!(frame_size(&batch, 9), Some((150.0, 75.0)));
    assert_eq!(frame_size(&batch, 14), Some((130.0, 65.0)));

    // 200pt wide, 180pt content width: re-caps the wide attachment only.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(200.0)),
                ("padding", StyleValue::Number(10.0)),
            ],
        )],
    );
    let (_, sizes) = commit_sizes(&mut c);
    assert_eq!(
        sizes,
        vec![(180.0, 90.0), (80.0, 40.0), (150.0, 75.0), (150.0, 85.0)]
    );

    // 120pt wide, 100pt content width: narrows fixed max-width attachments to
    // the text's content width without hitting a stale synthetic-width cache.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(120.0)),
                ("padding", StyleValue::Number(10.0)),
            ],
        )],
    );
    let (batch, sizes) = commit_sizes(&mut c);
    assert_eq!(
        sizes,
        vec![(100.0, 50.0), (80.0, 40.0), (100.0, 50.0), (100.0, 60.0)]
    );
    assert_eq!(frame_size(&batch, 9), Some((100.0, 50.0)));
    assert_eq!(frame_size(&batch, 14), Some((80.0, 40.0)));

    // Widening back restores the 150pt cap and leaves no dirty attachments.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(320.0)),
                ("padding", StyleValue::Number(10.0)),
            ],
        )],
    );
    let (batch, sizes) = commit_sizes(&mut c);
    assert_eq!(
        sizes,
        vec![(300.0, 150.0), (80.0, 40.0), (150.0, 75.0), (150.0, 85.0)]
    );
    assert_eq!(frame_size(&batch, 9), Some((150.0, 75.0)));
    assert_eq!(frame_size(&batch, 14), Some((130.0, 65.0)));
    assert!(
        c.commit().is_none(),
        "capped attachments must not stay dirty across idle commits"
    );
}

#[test]
fn revealing_an_inline_attachment_first_lays_out_its_culled_text() {
    for nested in [false, true] {
        let mut c = core();
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            class_op(2, "h-[100px]"),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ];
        for row in 0..60 {
            let id = 10 + row * 2;
            ops.extend([
                Op::Create { id, tag: Tag::Text },
                Op::CreateText {
                    id: id + 1,
                    text: format!("Row {row}"),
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
        ops.extend([
            Op::Create {
                id: 200,
                tag: Tag::View,
            },
            class_op(200, "w-[1px] h-[1px]"),
            Op::Insert {
                parent: 128,
                child: 200,
                before: None,
            },
        ]);
        let target = if nested {
            ops.extend([
                Op::Create {
                    id: 201,
                    tag: Tag::View,
                },
                class_op(201, "w-[1px] h-[1px]"),
                Op::Insert {
                    parent: 200,
                    child: 201,
                    before: None,
                },
            ]);
            201
        } else {
            200
        };
        apply(&mut c, ops);
        c.commit().unwrap();
        assert!(c.measure(target).is_none());
        c.apply(Op::Command {
            id: target,
            command: Command::Reveal(crate::RevealOptions::default()),
        })
        .unwrap();
        let batch = c.commit().unwrap();
        let offset = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { y, .. },
                } => Some(*y),
                _ => None,
            })
            .expect("the containing scroll view reveals the attachment");
        c.set_scroll_offset(2, point(Points::ZERO, offset), u32::MAX);
        c.commit();
        let shown = c.measure(target).unwrap();
        assert!((0.0..=100.0).contains(&shown.page.y.0), "{shown:?}");
    }
}

#[test]
fn grids_place_items_by_line_name() {
    let s = StyleValue::Str;
    let grid = [
        ("display", s("grid")),
        ("width", StyleValue::Number(300.0)),
        ("gridTemplateColumns", s("[a] 40px [b] 60px [c] 1fr [d]")),
    ];
    let f = grid_frames(
        &grid,
        &[
            &[("gridColumnStart", s("b"))],
            &[("gridColumn", s("a / c"))],
            &[("gridColumn", s("b / span d"))],
            &[("gridColumnStart", s("c")), ("gridColumnEnd", s("d"))],
        ],
    );
    let xw = |r: Bounds<Points>| (r.origin.x.0, r.size.width.0);
    assert_eq!(xw(f[0]), (40.0, 60.0));
    assert_eq!(xw(f[1]), (0.0, 100.0));
    assert_eq!(xw(f[2]), (40.0, 260.0));
    assert_eq!(xw(f[3]), (100.0, 200.0));

    // Several names per line, names in repetitions.
    let f = grid_frames(
        &[
            ("display", s("grid")),
            ("width", StyleValue::Number(300.0)),
            (
                "gridTemplateColumns",
                s("[full-start] 20px [main-start] repeat(2, [col] 1fr) [main-end] 20px [full-end]"),
            ),
        ],
        &[
            &[("gridColumn", s("main-start / main-end"))],
            &[("gridColumn", s("2 col / full-end"))],
            &[("gridColumn", s("full-start / full-end"))],
        ],
    );
    assert_eq!(xw(f[0]), (20.0, 260.0));
    assert_eq!(xw(f[1]), (150.0, 150.0));
    assert_eq!(xw(f[2]), (0.0, 300.0));
}

#[test]
fn prose_is_65ch_of_the_font() {
    let mut c = Core::new(SizedEngine, size_pt(2000.0, 480.0));
    // Built from the inside out, as JSX does: the font is in place when
    // the commit comes.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "max-w-prose w-full h-[10px]"),
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "max-w-prose w-full h-[10px] text-[10px]"),
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "text-[20px]"),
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
    let width = |batch: &MountBatch, id| frame_of(batch, id).map(|f| f.size.width.0);
    // 65 times the `0` of the font: the inherited 20pt one's (10pt), its
    // own 10pt one's (5pt).
    assert_eq!(width(&batch, 3), Some(650.0));
    assert_eq!(width(&batch, 4), Some(325.0));
    // The font around it changes: so does `ch`.
    c.apply(class_op(2, "text-[16px]")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(width(&batch, 3), Some(520.0));
    // The same family, size, weight and slant can have another zero advance
    // when OpenType features change, including features inherited from a view.
    c.apply(class_op(2, "text-[16px] font-features-['tnum']"))
        .unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(1040.0));
    c.apply(class_op(2, "text-[16px] font-features-[normal]"))
        .unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(520.0));
    c.apply(class_op(2, "text-[16px] tabular-nums")).unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(3).unwrap().frame.size.width, px(1040.0));
}

#[test]
fn a_plain_text_tooltip_names_an_element_without_a_name_of_its_own() {
    use StyleValue::Number;
    let label = |id, text: Option<&str>| Op::SetProp {
        id,
        prop: Prop::Accessibility(AccessibilityProp::Label(text.map(Into::into))),
    };
    let mut c = core();
    // An icon-only button: an unlabelled image inside.
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    add(&mut c, 4, Tag::Image, 2, &[("width", Number(16.0))]);
    c.commit();
    give_tooltip(&mut c, 2, 20, "Save");
    let batch = c.commit().unwrap();
    assert_eq!(named_in(&batch, 2), Some(Some("Save".into())));
    // Its own label wins, and the tooltip names it again once it goes.
    apply(&mut c, vec![label(2, Some("Save file"))]);
    let batch = c.commit().unwrap();
    assert_eq!(named_in(&batch, 2), Some(Some("Save file".into())));
    apply(&mut c, vec![label(2, None)]);
    let batch = c.commit().unwrap();
    assert_eq!(named_in(&batch, 2), Some(Some("Save".into())));
    // The tooltip's text follows it.
    apply(
        &mut c,
        vec![Op::SetText {
            id: 22,
            text: "Save all".into(),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(named_in(&batch, 2), Some(Some("Save all".into())));
    // No tooltip, no name; a label given meanwhile is its own again.
    apply(
        &mut c,
        vec![
            label(2, Some("Keep")),
            Op::SetProp {
                id: 2,
                prop: Prop::Tooltip(crate::overlay::TooltipContent::None),
            },
        ],
    );
    c.commit();
    let key = c.key(2).unwrap();
    assert_eq!(
        c.nodes[key as usize]
            .props
            .as_ref()
            .and_then(|p| p.accessibility.label.as_deref()),
        Some("Keep")
    );
    apply(&mut c, vec![label(2, None)]);
    let batch = c.commit().unwrap();
    assert_eq!(named_in(&batch, 2), Some(None));
}

#[test]
fn text_a_hair_over_a_pixel_wide_keeps_its_line() {
    // A label CoreText measures 78.00049 points wide, in a view as wide as
    // its content. Rounded to 78 points, the text was measured again in 78
    // and wrapped onto a second line.
    for ratio in [1.0, 2.0, 2.625] {
        let mut c = Core::new(HairEngine(78.000_49), size_pt(320.0, 480.0));
        at_ratio(&mut c, ratio);
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::View,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 4,
                    text: "label".into(),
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
                style_op(2, &[("alignSelf", StyleValue::Str("flex-start"))]),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        let size = frame_of(&batch, 3).expect("frame").size;
        assert_eq!(size.height.0, 16.0, "at {ratio}: {size:?}");
        assert!(size.width.0 >= 78.000_49, "at {ratio}: {size:?}");
    }
}

#[test]
fn padded_text_as_wide_as_its_content_keeps_its_line_at_fractional_ratios() {
    // A bordered and padded label (a stamp on a tile), absolutely placed at
    // a fractional offset: its border and padding were each rounded from
    // the outer edge, so at 1.1 pixels per point they took a pixel more
    // than the 8.25 pixels they are, and the 24 point text wrapped in the
    // content box left.
    for ratio in [1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.625, 0.9] {
        for tenth in 0..10 {
            let left = 160.0 + tenth as f32 / 10.0;
            let mut c = Core::new(HairEngine(24.0), size_pt(320.0, 480.0));
            at_ratio(&mut c, ratio);
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: 3,
                        tag: Tag::Text,
                    },
                    Op::CreateText {
                        id: 4,
                        text: "label".into(),
                    },
                    Op::Insert {
                        parent: 3,
                        child: 4,
                        before: None,
                    },
                    style_op(
                        3,
                        &[
                            ("position", StyleValue::Str("absolute")),
                            ("left", StyleValue::Number(left)),
                            ("top", StyleValue::Number(6.0)),
                            ("paddingHorizontal", StyleValue::Number(6.0)),
                            ("paddingVertical", StyleValue::Number(1.0)),
                            ("borderWidth", StyleValue::Number(1.5)),
                        ],
                    ),
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 3,
                        before: None,
                    },
                ],
            );
            let batch = c.commit().unwrap();
            let content = batch
                .items
                .iter()
                .find_map(|i| match i {
                    MountItem::Text { id: 3, content, .. } => Some(*content),
                    _ => None,
                })
                .expect("text content");
            // Whole pixels, but for the last bits of an `f32` (30 pixels
            // at 1.25 come to 23.999998 points).
            assert!(
                content.size.width.0 >= 24.0 - 1.0e-3,
                "at {ratio}, left {left}: {content:?}"
            );
        }
    }
}

#[test]
fn bordered_view_sized_by_its_label_keeps_one_line_at_fractional_ratios() {
    // A label whose glyphs measure an exact number of device pixels and points
    // (such as four 16 pt CJK characters: 64 pt = 112 px at 1.75) inside a
    // self-sized bordered and padded View: Taffy adds the snapped fractional
    // border and padding (`64.0 + 32.0 + 2.0 / 1.75`) and subtracts them back
    // (`63.999996`), leaving the content box a few ULPs narrower than 64.0.
    for ratio in [1.1, 1.25, 1.5, 1.75, 2.25, 2.625] {
        for direction in ["column", "row"] {
            for padding in [4.0, 8.0, 12.0, 16.0, 20.0] {
                for width in [24.0, 32.0, 48.0, 64.0, 96.0, 128.0] {
                    let mut c = Core::new(BorderlineEngine(width), size_pt(320.0, 480.0));
                    at_ratio(&mut c, ratio);
                    apply(
                        &mut c,
                        vec![
                            Op::Create {
                                id: 2,
                                tag: Tag::View,
                            },
                            Op::Create {
                                id: 3,
                                tag: Tag::Text,
                            },
                            Op::CreateText {
                                id: 4,
                                text: "简体中文".into(),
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
                            style_op(
                                2,
                                &[
                                    ("alignSelf", StyleValue::Str("flex-start")),
                                    ("flexDirection", StyleValue::Str(direction)),
                                    ("borderWidth", StyleValue::Number(1.0)),
                                    ("paddingHorizontal", StyleValue::Number(padding)),
                                ],
                            ),
                            Op::Insert {
                                parent: ROOT_ID,
                                child: 2,
                                before: None,
                            },
                        ],
                    );
                    let batch = c.commit().unwrap();
                    let text_frame = frame_of(&batch, 3).expect("text frame");
                    assert_eq!(
                        text_frame.size.height.0,
                        round(16.0, ratio),
                        "wrapped at ratio {ratio}, {direction}, pad {padding}, width {width}: {text_frame:?}"
                    );
                    let layout = batch
                        .items
                        .iter()
                        .find_map(|i| match i {
                            MountItem::Text { id: 3, layout, .. } => Some(layout),
                            _ => None,
                        })
                        .expect("text layout");
                    let typeset = *layout.downcast::<f32>().expect("typeset width");
                    assert!(
                        typeset >= width,
                        "typeset narrower than measured at ratio {ratio}, {direction}, pad {padding}, width {width}: {typeset}"
                    );
                }
            }
        }
    }
}

/// A `text-pretty` text whose lone last word moves down less than a pixel
/// inside its box is typeset at the width it was narrowed to, with room to
/// spare, not taken back to the box it was measured in, where the word
/// goes back up.
#[test]
fn pretty_text_is_typeset_at_its_narrowed_width() {
    for ratio in [2.0, 3.0, 2.75, 1.0] {
        for inset in [21.0, 10.5, 14.3] {
            let measured = 320.0 - inset;
            let mut c = Core::new(LoneWordEngine(measured - 0.3), size_pt(320.0, 480.0));
            at_ratio(&mut c, ratio);
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: 2,
                        tag: Tag::View,
                    },
                    Op::Create {
                        id: 3,
                        tag: Tag::Text,
                    },
                    Op::CreateText {
                        id: 4,
                        text: "paragraph".into(),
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
                    class_op(3, "text-pretty"),
                    style_op(2, &[("paddingLeft", StyleValue::Number(inset))]),
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            let batch = c.commit().unwrap();
            let (layout, content) = batch
                .items
                .iter()
                .find_map(|i| match i {
                    MountItem::Text {
                        id: 3,
                        layout,
                        content,
                        ..
                    } => Some((layout.clone(), *content)),
                    _ => None,
                })
                .expect("text layout");
            let typeset = *layout.downcast::<f32>().expect("typeset width");
            assert!(
                typeset <= measured - 0.3 - PRETTY_MARGIN.0 + 1.0,
                "at {ratio}, inset {inset}: typeset in {typeset}, measured in {measured}"
            );
            assert_eq!(
                typeset, content.size.width.0,
                "at {ratio}, inset {inset}: drawn in the box it was typeset in"
            );
        }
    }
}

#[test]
fn stretched_text_is_typeset_in_the_width_it_was_measured_in() {
    // A paragraph stretched across a list item's content, 21 points in
    // (57.75 pixels at 2.75): its box rounds to a pixel narrower than the
    // 299 points Taffy measured it in. A last word that fit by less than
    // that pixel wrapped onto a line the box had no height for, drawn over
    // the item after it.
    for ratio in [2.75, 3.5, 2.625, 1.1, 1.0] {
        for inset in [21.0, 10.5, 14.3] {
            let measured = 320.0 - inset;
            let mut c = Core::new(BorderlineEngine(measured - 0.005), size_pt(320.0, 480.0));
            at_ratio(&mut c, ratio);
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: 2,
                        tag: Tag::View,
                    },
                    Op::Create {
                        id: 3,
                        tag: Tag::Text,
                    },
                    Op::CreateText {
                        id: 4,
                        text: "paragraph".into(),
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
                    style_op(2, &[("paddingLeft", StyleValue::Number(inset))]),
                    Op::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                ],
            );
            let batch = c.commit().unwrap();
            let (layout, content) = batch
                .items
                .iter()
                .find_map(|i| match i {
                    MountItem::Text {
                        id: 3,
                        layout,
                        content,
                        ..
                    } => Some((layout.clone(), *content)),
                    _ => None,
                })
                .expect("text layout");
            let typeset = *layout.downcast::<f32>().expect("typeset width");
            // Measured in one line.
            assert!(
                content.size.height.0 < 24.0,
                "at {ratio}, inset {inset}: {content:?}"
            );
            assert!(
                typeset + 0.01 >= measured - 0.005,
                "at {ratio}, inset {inset}: typeset in {typeset}, measured in {measured}, box {content:?}"
            );
            // Never further than a pixel from its box.
            assert!(
                ((typeset - content.size.width.0) * ratio).abs() < 1.0,
                "at {ratio}, inset {inset}: typeset in {typeset}, box {content:?}"
            );
        }
    }
}

/// The tokens' `font-sans` is the font text is drawn with unless it sets
/// its own, as a page's `--font-sans` is in Tailwind; a new one lays the
/// text out again.
#[test]
fn text_takes_the_tokens_sans_font() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "hello".into(),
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
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(text.spans[0].style.font_family, None);
    let mut tokens = crate::element::tokens::sample();
    tokens.set_font(crate::element::FONT_SANS, "Inter");
    c.set_tokens(tokens);
    let text = text_item(&c.commit().unwrap()).unwrap();
    assert_eq!(
        text.spans[0].style.font_family,
        Some(crate::style::FontFamily::new("Inter"))
    );
}

#[test]
fn headless_text_frames_respect_inherited_and_updated_line_heights() {
    for nested in [false, true] {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(300.0, 400.0));
        c.apply(Op::Create {
            id: 2,
            tag: Tag::Text,
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        })
        .unwrap();
        if nested {
            c.apply(Op::Create {
                id: 3,
                tag: Tag::Text,
            })
            .unwrap();
            c.apply(Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            })
            .unwrap();
        }
        c.apply(Op::CreateText {
            id: 4,
            text: "Direct or nested".into(),
        })
        .unwrap();
        c.apply(Op::Insert {
            parent: if nested { 3 } else { 2 },
            child: 4,
            before: None,
        })
        .unwrap();
        for (height, expected) in [(50.0, 50.0), (30.0, 30.0), (0.0, 17.0)] {
            c.apply(Op::SetStyle {
                id: 2,
                style: style(&[
                    ("fontSize", StyleValue::Number(14.0)),
                    ("lineHeight", StyleValue::Number(height)),
                ]),
                patch: Default::default(),
            })
            .unwrap();
            c.commit().unwrap();
            assert_eq!(
                c.measure(2).unwrap().frame.size.height,
                px(expected),
                "nested={nested}, height={height}"
            );
        }
    }
}

/// Nested spans resolve a unitless line height against their own font, but
/// the paragraph keeps the root `<Text>`'s resolved strut separately.
#[test]
fn nested_spans_do_not_redefine_the_root_line_height() {
    for first_small in [true, false] {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
        let insert = |parent, child| Op::Insert {
            parent,
            child,
            before: None,
        };
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::SetStyle {
                id: 2,
                style: style(&[
                    ("fontSize", StyleValue::Number(14.0)),
                    // Strings are CSS-like unitless multiples; numbers are points.
                    ("lineHeight", StyleValue::Str("1.625")),
                ]),
                patch: Default::default(),
            },
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::SetStyle {
                id: 3,
                style: style(&[("fontSize", StyleValue::Str("0.9em"))]),
                patch: Default::default(),
            },
            Op::CreateText {
                id: 4,
                text: "`code`".into(),
            },
            Op::CreateText {
                id: 5,
                text: " 中文正文".into(),
            },
            insert(3, 4),
        ];
        if first_small {
            ops.extend([insert(2, 3), insert(2, 5)]);
        } else {
            ops.extend([insert(2, 5), insert(2, 3)]);
        }
        ops.push(insert(ROOT_ID, 2));
        for op in ops {
            c.apply(op).unwrap();
        }
        let batch = c.commit().unwrap();
        let text = batch
            .items
            .iter()
            .find_map(|i| match i {
                MountItem::Text { id: 2, text, .. } => Some(text),
                _ => None,
            })
            .unwrap();
        let strut = text.paragraph_strut.expect("core sets the root strut");
        assert!(
            (strut.line_height.0 - 22.75).abs() < 0.001,
            "{first_small}: {:?}",
            strut.line_height
        );
        assert_eq!(strut.font_size, px(14.0));
        let small = text
            .spans
            .iter()
            .map(|s| s.style.line_height.0)
            .fold(f32::INFINITY, f32::min);
        assert!((small - 20.475).abs() < 0.001, "{first_small}: {small}");
        assert_eq!(
            c.measure(2).unwrap().frame.size.height,
            px(23.0),
            "{first_small}"
        );
    }
}

/// A view 2 of `parent` classes holding a text 3 of `text` classes (the
/// characters "label"), committed.
fn label_in_a_view(parent: &str, text: &str) -> Core<FakeEngine> {
    let mut c = Core::new(FakeEngine::default(), size_pt(320.0, 480.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        class_op(2, parent),
        Op::Create {
            id: 3,
            tag: Tag::Text,
        },
        class_op(3, text),
        Op::CreateText {
            id: 4,
            text: "label".into(),
        },
        insert(3, 4),
        insert(2, 3),
        insert(ROOT_ID, 2),
    ];
    apply(&mut c, ops);
    c.commit().unwrap();
    c
}

/// The content box text 3 was mounted in by the next commit, if it was.
fn label_content(c: &mut Core<FakeEngine>) -> Option<Bounds<Points>> {
    c.commit()?.items.iter().rev().find_map(|i| match i {
        MountItem::Text { id: 3, content, .. } => Some(*content),
        _ => None,
    })
}

/// A box of a fixed size keeps its frame when its padding or border
/// changes, but its text goes elsewhere in it: it is placed again.
#[test]
fn text_moves_in_a_box_whose_frame_stays() {
    for (before, after, content) in [
        ("w-20", "w-20 px-2", rect(8.0, 0.0, 64.0, 16.0)),
        ("w-20 px-2", "w-20", rect(0.0, 0.0, 80.0, 16.0)),
        ("w-20 pl-2", "w-20 pr-2", rect(0.0, 0.0, 72.0, 16.0)),
        ("w-20", "w-20 border-x-2", rect(2.0, 0.0, 76.0, 16.0)),
        ("w-20 h-10", "w-20 h-10 py-2", rect(0.0, 8.0, 80.0, 24.0)),
    ] {
        let mut c = label_in_a_view("w-40", before);
        let frame = c.measure(3).unwrap().frame;
        apply(&mut c, vec![class_op(3, after)]);
        assert_eq!(label_content(&mut c), Some(content), "{before} to {after}");
        assert_eq!(c.measure(3).unwrap().frame, frame, "{before} to {after}");
        assert!(c.commit().is_none(), "{before} to {after}: placed once");
    }
    // A share of the width of the view around it, which alone changes.
    let mut c = label_in_a_view("w-40", "w-20 pl-[10%]");
    apply(&mut c, vec![class_op(2, "w-60")]);
    assert_eq!(label_content(&mut c), Some(rect(24.0, 0.0, 56.0, 16.0)));
}

/// A text laid out again in the content box it has is not even looked at
/// for its final layout, also when its lines are placed in less than that
/// box (`align-middle`, `text-pretty`, `text-nowrap`).
#[test]
fn text_whose_content_box_stays_is_not_queued() {
    for class in ["", "align-middle", "text-pretty", "text-nowrap"] {
        let mut c = label_in_a_view("w-40", &format!("w-20 h-10 px-2 {class}"));
        let made = |c: &Core<FakeEngine>| {
            let engine = &c.text_engine;
            (engine.prepares.get(), engine.layouts.get())
        };
        let before = made(&c);
        // Its frame is looked at again, as after a layout of its box.
        let key = c.key(3).unwrap();
        c.nodes[key as usize].emitted = None;
        c.emit_frames(key);
        assert!(c.pending_text.is_empty(), "{class}: queued");
        // Laid out again: a margin that nothing gives way to.
        apply(
            &mut c,
            vec![class_op(3, &format!("w-20 h-10 px-2 mb-1 {class}"))],
        );
        assert_eq!(label_content(&mut c), None, "{class}: mounted");
        assert_eq!(made(&c), before, "{class}: typeset");
    }
}

/// Text inside an inline attachment `<View>` (directly in the paragraph or
/// inside a nested `<Text>` span) zeroes its frame and layout under
/// `display: none`, remounts its glyphs when shown again after a color-only
/// change while hidden, and emits no redundant items when the visible
/// paragraph only moves.
#[test]
fn text_in_an_inline_view_changed_while_hidden_shows_again() {
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let mounted_inner = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Text {
                id: 6,
                text,
                layout,
                content,
            } => Some((
                text.spans[0].style.color,
                layout.downcast::<FakeLayout>().unwrap().chars,
                *content,
            )),
            _ => None,
        })
    };
    for colors_at_draw in [false, true] {
        for in_span in [false, true] {
            let mut c = Core::new(
                FakeEngine {
                    colors_at_draw,
                    ..FakeEngine::default()
                },
                size_pt(320.0, 480.0),
            );
            let mut ops = vec![
                Op::Create {
                    id: 2,
                    tag: Tag::View,
                },
                Op::Create {
                    id: 9,
                    tag: Tag::View,
                },
                style_op(9, &[("height", StyleValue::Number(10.0))]),
                Op::Create {
                    id: 3,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 10,
                    text: "a ".into(),
                },
                Op::Create {
                    id: 5,
                    tag: Tag::View,
                },
                Op::Create {
                    id: 6,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 7,
                    text: "wave".into(),
                },
                Op::CreateText {
                    id: 11,
                    text: " b".into(),
                },
                insert(6, 7),
                insert(5, 6),
                insert(3, 10),
            ];
            if in_span {
                ops.extend([
                    Op::Create {
                        id: 4,
                        tag: Tag::Text,
                    },
                    insert(4, 5),
                    insert(3, 4),
                ]);
            } else {
                ops.push(insert(3, 5));
            }
            ops.extend([
                insert(3, 11),
                insert(2, 9),
                insert(2, 3),
                insert(ROOT_ID, 2),
            ]);
            apply(&mut c, ops);
            let batch = c.commit().unwrap();
            assert_eq!(frame_of(&batch, 5), Some(rect(16.0, 2.0, 32.0, 16.0)));
            assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 0.0, 32.0, 16.0)));
            assert_eq!(
                mounted_inner(&batch),
                Some((Color::BLACK, 4, rect(0.0, 0.0, 32.0, 16.0)))
            );

            // Hiding the ancestor zeroes the attachment and its inner text.
            apply(
                &mut c,
                vec![style_op(2, &[("display", StyleValue::Str("none"))])],
            );
            let batch = c.commit().unwrap();
            assert_eq!(frame_of(&batch, 5), Some(Bounds::default()));
            assert_eq!(frame_of(&batch, 6), Some(Bounds::default()));
            assert_eq!(
                mounted_inner(&batch),
                Some((Color::BLACK, 0, Bounds::default()))
            );

            // Changing color while hidden updates the hidden text metadata
            // while keeping its laid-out glyphs empty.
            let red = Color(0xcc00_00ff);
            apply(
                &mut c,
                vec![style_op(6, &[("color", StyleValue::Str("#cc0000"))])],
            );
            let batch = c.commit().unwrap();
            assert_eq!(mounted_inner(&batch), Some((red, 0, Bounds::default())));

            // Showing the ancestor restores the inner text's frame, content
            // bounds and non-empty layout with the updated color.
            apply(
                &mut c,
                vec![style_op(
                    2,
                    &[
                        ("display", StyleValue::Str("flex")),
                        ("flexDirection", StyleValue::Str("column")),
                    ],
                )],
            );
            let batch = c.commit().unwrap();
            assert_eq!(frame_of(&batch, 5), Some(rect(16.0, 2.0, 32.0, 16.0)));
            assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 0.0, 32.0, 16.0)));
            assert_eq!(
                mounted_inner(&batch),
                Some((red, 4, rect(0.0, 0.0, 32.0, 16.0)))
            );
            assert!(c.commit().is_none());

            // Moving the visible paragraph vertically sends no frame or text
            // mount items for the standing attachment or its inner text.
            apply(
                &mut c,
                vec![style_op(9, &[("height", StyleValue::Number(30.0))])],
            );
            let batch = c.commit().unwrap();
            assert_eq!(frame_of(&batch, 3).map(|f| f.origin.y), Some(Points(30.0)));
            assert_eq!(frame_of(&batch, 5), None);
            assert_eq!(frame_of(&batch, 6), None);
            assert_eq!(mounted_inner(&batch), None);
        }
    }
}

/// Resizing the inner `<Text>` of an inline attachment while hidden (via
/// `fontSize` under an ancestor's `display: none`, or via text changes under
/// `display: none` on the paragraph itself) restores both the attachment's and
/// the inner text's updated non-zero frames and non-empty text layout.
#[test]
fn text_in_an_inline_view_resized_while_hidden_shows_again() {
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(320.0, 480.0));
    let mounted_inner = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Text {
                id: 6,
                layout,
                content,
                ..
            } => Some((crate::ApproxTextEngine.lines(layout)[0].end, *content)),
            _ => None,
        })
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "a ".into(),
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 7,
                text: "wave".into(),
            },
            Op::CreateText {
                id: 8,
                text: " b".into(),
            },
            insert(6, 7),
            insert(5, 6),
            insert(3, 4),
            insert(3, 5),
            insert(3, 8),
            insert(2, 3),
            insert(ROOT_ID, 2),
        ],
    );
    let batch = c.commit().unwrap();
    let initial = frame_of(&batch, 6).unwrap();
    assert!(initial.size.width > Points::ZERO && initial.size.height > Points::ZERO);
    assert_eq!(
        mounted_inner(&batch),
        Some((4, Bounds::new(Point::default(), initial.size)))
    );

    // Hide the ancestor, grow `fontSize` while hidden, then show again.
    apply(
        &mut c,
        vec![style_op(2, &[("display", StyleValue::Str("none"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(mounted_inner(&batch), Some((0, Bounds::default())));

    apply(
        &mut c,
        vec![style_op(6, &[("fontSize", StyleValue::Number(25.0))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(mounted_inner(&batch), Some((0, Bounds::default())));

    apply(
        &mut c,
        vec![style_op(2, &[("display", StyleValue::Str("flex"))])],
    );
    let batch = c.commit().unwrap();
    let grown = frame_of(&batch, 6).unwrap();
    assert!(grown.size.width > initial.size.width && grown.size.height > initial.size.height);
    assert_eq!(frame_of(&batch, 5).map(|f| f.size), Some(grown.size));
    assert_eq!(
        mounted_inner(&batch),
        Some((4, Bounds::new(Point::default(), grown.size)))
    );

    // Toggle `display: none` on the outer `<Text>` directly and change the
    // inner text's characters while hidden.
    apply(
        &mut c,
        vec![style_op(3, &[("display", StyleValue::Str("none"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 5), Some(Bounds::default()));
    assert_eq!(frame_of(&batch, 6), Some(Bounds::default()));
    assert_eq!(mounted_inner(&batch), Some((0, Bounds::default())));

    c.apply(Op::SetText {
        id: 7,
        text: "waving".into(),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(mounted_inner(&batch), Some((0, Bounds::default())));

    apply(
        &mut c,
        vec![style_op(3, &[("display", StyleValue::Str("flex"))])],
    );
    let batch = c.commit().unwrap();
    let wider = frame_of(&batch, 6).unwrap();
    assert!(wider.size.width > grown.size.width);
    assert_eq!(frame_of(&batch, 5).map(|f| f.size), Some(wider.size));
    assert_eq!(
        mounted_inner(&batch),
        Some((6, Bounds::new(Point::default(), wider.size)))
    );
}

/// Mounting a paragraph with nested inline attachments and a direct `<Input>`
/// attachment while under `display: none` mounts non-zero frames, content
/// boxes and text layouts once shown, without requiring inner edits.
#[test]
fn inline_attachments_mounted_under_display_none_mount_their_subtrees_when_shown() {
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let text_layout_of = |batch: &MountBatch, target: NodeId| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Text {
                id,
                layout,
                content,
                ..
            } if *id == target => Some((layout.downcast::<FakeLayout>().unwrap().chars, *content)),
            _ => None,
        })
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("display", StyleValue::Str("none"))]),
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "a ".into(),
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 7,
                text: "x ".into(),
            },
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            Op::Create {
                id: 9,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 10,
                text: "nested".into(),
            },
            Op::Create {
                id: 11,
                tag: Tag::Input,
            },
            style_op(
                11,
                &[
                    ("width", StyleValue::Number(80.0)),
                    ("height", StyleValue::Number(24.0)),
                    ("padding", StyleValue::Number(4.0)),
                ],
            ),
            Op::CreateText {
                id: 12,
                text: " b".into(),
            },
            insert(9, 10),
            insert(8, 9),
            insert(6, 7),
            insert(6, 8),
            insert(5, 6),
            insert(3, 4),
            insert(3, 5),
            insert(3, 11),
            insert(3, 12),
            insert(2, 3),
            insert(ROOT_ID, 2),
        ],
    );
    let batch = c.commit().unwrap();
    for id in [3, 5, 6, 8, 9, 11] {
        assert_eq!(frame_of(&batch, id), Some(Bounds::default()), "node {id}");
    }
    for id in [3, 6, 9] {
        assert_eq!(text_layout_of(&batch, id), Some((0, Bounds::default())));
    }

    // Show without touching any inner node.
    apply(
        &mut c,
        vec![style_op(2, &[("display", StyleValue::Str("flex"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 9), Some(rect(0.0, 0.0, 48.0, 16.0)));
    assert_eq!(
        text_layout_of(&batch, 9),
        Some((6, rect(0.0, 0.0, 48.0, 16.0)))
    );
    assert_eq!(frame_of(&batch, 8), Some(rect(16.0, 2.0, 48.0, 16.0)));
    assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 0.0, 24.0, 16.0)));
    assert_eq!(
        text_layout_of(&batch, 6),
        Some((3, rect(0.0, 0.0, 24.0, 16.0)))
    );
    assert_eq!(
        frame_of(&batch, 11).map(|f| f.size),
        Some(size_pt(80.0, 24.0))
    );
    assert_eq!(
        input_content_of(&batch, 11),
        Some(rect(4.0, 4.0, 72.0, 16.0))
    );

    // Hide and show again: the inline `<Input>` attachment zeroes and
    // restores its content box alongside the nested texts.
    apply(
        &mut c,
        vec![style_op(2, &[("display", StyleValue::Str("none"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(input_content_of(&batch, 11), Some(Bounds::default()));
    assert_eq!(text_layout_of(&batch, 9), Some((0, Bounds::default())));

    apply(
        &mut c,
        vec![style_op(2, &[("display", StyleValue::Str("flex"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        input_content_of(&batch, 11),
        Some(rect(4.0, 4.0, 72.0, 16.0))
    );
    assert_eq!(
        text_layout_of(&batch, 9),
        Some((6, rect(0.0, 0.0, 48.0, 16.0)))
    );
}
