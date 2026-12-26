use super::*;

#[test]
fn functions_for_the_main_thread_wait_for_the_engine_in_order() {
    use std::sync::{Arc, Mutex};

    use crate::element::{RustCall, RustOp, ToJs, run_on_main_thread, spawn};
    let mut c = core();
    let ran = Arc::new(Mutex::new(Vec::new()));
    let (op, task) = (ran.clone(), ran.clone());
    c.apply(Op::Rust(RustOp {
        call: 0,
        run: RustCall::Op(Box::new(move |cx| {
            let first = op.clone();
            drop(cx.run_on_main_thread(move || first.lock().unwrap().push("op")));
            spawn(async move {
                let _ = run_on_main_thread(move || task.lock().unwrap().push("task")).await;
            });
            Ok(Box::new(()) as Box<dyn ToJs>)
        })),
    }))
    .unwrap();
    c.run_component_tasks();
    // Nothing runs in the core: the engine hands them to the platform.
    assert!(ran.lock().unwrap().is_empty());
    for task in c.take_main_thread_tasks() {
        task.run();
    }
    assert_eq!(*ran.lock().unwrap(), ["op", "task"]);
    assert!(c.take_main_thread_tasks().is_empty());
}

#[test]
fn hidden_spans_keep_their_place_and_stay_out_of_copies() {
    let mut shown = core();
    apply(&mut shown, hidden_span_ops(false));
    let batch = shown.commit().unwrap();
    let visible = text_item(&batch).unwrap();
    let visible_frame = frame_of(&batch, 2).unwrap();
    assert!(!visible.has_hidden());

    let mut c = core();
    apply(&mut c, hidden_span_ops(true));
    let batch = c.commit().unwrap();
    let text = text_item(&batch).unwrap();
    // The characters stay in the text and lay out as visible ones.
    assert_eq!(text.text, "a bc d");
    assert!(text.layout_eq(&visible));
    assert_eq!(frame_of(&batch, 2), Some(visible_frame));
    // The span and the one inside it are hidden: nothing of them is drawn.
    let hidden: Vec<_> = text.spans.iter().map(|s| s.style.hidden).collect();
    assert_eq!(hidden, [false, true, true, false]);
    for s in &text.spans[1..3] {
        assert_eq!(s.style.color, Color::TRANSPARENT);
        assert_eq!(s.style.background, None);
    }
    assert_eq!(text.spans[2].style.font_weight, 700);
    // No press for hidden characters, nor a color transition over them.
    assert!(text.links.is_empty());
    assert_eq!(visible.links.len(), 1);
    assert_eq!(text.uniform_color(), None);
    // Copies and screen readers leave them out.
    assert_eq!(text.visible_text(), "a  d");
    assert_eq!(text.copied_text(0..6), "a  d");
    assert_eq!(text.copied_text(2..4), "");
    assert_eq!(text.copied_text(1..5), "  ");
    assert_eq!(visible.copied_text(1..5), " bc ");
    assert_eq!(visible.visible_text(), "a bc d");

    // Shown again: drawn again, without measuring or moving anything.
    apply(
        &mut c,
        vec![style_op(
            4,
            &[
                ("visibility", StyleValue::Str("visible")),
                ("color", StyleValue::Str("#ff0000")),
                ("backgroundColor", StyleValue::Str("#00ff00")),
            ],
        )],
    );
    let batch = c.commit().unwrap();
    let text = text_item(&batch).unwrap();
    assert!(!text.has_hidden());
    assert_eq!(text.spans[1].style.color, Color(0xff00_00ff));
    assert_eq!(text.links.len(), 1);
    assert!(frame_of(&batch, 2).is_none());
}

#[test]
fn attachments_of_hidden_spans_are_hidden_with_them() {
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let size = |id| {
        style_op(
            id,
            &[
                ("width", StyleValue::Number(20.0)),
                ("height", StyleValue::Number(10.0)),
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
                text: "ab".into(),
            },
            // A hidden span holding a view, and a span inside it holding
            // an image.
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            style_op(4, &[("visibility", StyleValue::Str("hidden"))]),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            size(6),
            Op::Listen {
                id: 6,
                event: EventKind::Press,
                enabled: true,
            },
            Op::Create {
                id: 8,
                tag: Tag::Text,
            },
            Op::Create {
                id: 10,
                tag: Tag::Image,
            },
            size(10),
            // A view of the block itself stays.
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            size(12),
            insert(8, 10),
            insert(4, 6),
            insert(4, 8),
            insert(2, 3),
            insert(2, 4),
            insert(2, 12),
            insert(ROOT_ID, 2),
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(hidden_in(&batch, 6), (Some(true), Some(true)));
    assert_eq!(hidden_in(&batch, 10), (Some(true), Some(true)));
    assert_eq!(hidden_in(&batch, 12), (None, None));
    // They keep their place (laid out as when shown); a hidden view takes
    // no presses.
    assert!(frame_of(&batch, 6).is_some());
    assert!(frame_of(&batch, 10).is_some());

    // Shown again with the span.
    apply(
        &mut c,
        vec![style_op(4, &[("visibility", StyleValue::Str("visible"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(hidden_in(&batch, 6), (Some(false), Some(false)));
    assert_eq!(hidden_in(&batch, 10), (Some(false), Some(false)));

    // Hidden again, then moved out of the text into a plain view: shown
    // there.
    apply(
        &mut c,
        vec![style_op(4, &[("visibility", StyleValue::Str("hidden"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(hidden_in(&batch, 6), (Some(true), Some(true)));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 14,
                tag: Tag::View,
            },
            insert(ROOT_ID, 14),
            Op::Remove {
                parent: 4,
                child: 6,
            },
            insert(14, 6),
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(hidden_in(&batch, 6), (Some(false), Some(false)));
}

#[test]
fn a_block_with_attachments_moved_into_a_detached_span_settles() {
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let size = |id, width| {
        style_op(
            id,
            &[
                ("width", StyleValue::Number(width)),
                ("height", StyleValue::Number(10.0)),
            ],
        )
    };
    // A block holding a view (an attachment), and a text with an empty span.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "icon".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            size(5, 10.0),
            insert(4, 5),
            insert(2, 3),
            insert(2, 4),
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 7,
                text: "outer".into(),
            },
            Op::Create {
                id: 8,
                tag: Tag::Text,
            },
            insert(6, 7),
            insert(6, 8),
            insert(ROOT_ID, 2),
            insert(ROOT_ID, 6),
        ],
    );
    c.commit().unwrap();

    // In one turn the span leaves its text, the block (now a span) moves
    // into it and the attachment's content changes: the block keeps no
    // attachments it no longer lays out, so the commit settles.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 6,
                child: 8,
            },
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            insert(8, 2),
            Op::Remove {
                parent: 4,
                child: 5,
            },
            Op::Create {
                id: 9,
                tag: Tag::View,
            },
            size(9, 20.0),
            insert(4, 9),
        ],
    );
    c.commit().unwrap();

    // Back in the tree, the text around lays the view out again.
    apply(&mut c, vec![insert(6, 8)]);
    let batch = c.commit().unwrap();
    assert!(frame_of(&batch, 4).is_some());
}

#[test]
fn visible_ranges_leave_hidden_runs_out() {
    let plain = ResolvedTextStyle::default();
    let mut t = AttributedText::default();
    t.push("ab", plain);
    t.push("cd", plain.hide());
    t.push("ef", plain);
    t.push("g", plain.hide());
    assert_eq!(t.visible_ranges(0..7), vec![0..2, 4..6]);
    assert_eq!(t.visible_ranges(1..5), vec![1..2, 4..5]);
    assert_eq!(t.visible_ranges(2..4), Vec::<std::ops::Range<u32>>::new());
    assert!(t.hidden_at(2) && t.hidden_at(6) && !t.hidden_at(4));
    let mut shown = AttributedText::default();
    shown.push("abc", plain);
    assert_eq!(shown.visible_ranges(1..3), vec![1..3]);
}

#[test]
fn a_shared_layout_reports_its_lines_to_a_text_that_listens() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    apply(&mut c, text_block(10, "same"));
    c.commit().unwrap();
    let mut ops = text_block(12, "same");
    ops.push(Op::Listen {
        id: 12,
        event: EventKind::TextLayout,
        enabled: true,
    });
    apply(&mut c, ops);
    c.commit().unwrap();
    assert_eq!(
        c.text_engine.layouts.get(),
        1,
        "the second text shares the layout"
    );
    let events = js_events(&mut c);
    assert!(
        events
            .iter()
            .any(|(id, kind, _)| *id == 12 && *kind == EventKind::TextLayout),
        "the listening text gets its lines"
    );
}

#[test]
fn a_new_pixel_ratio_lays_out_shared_texts_again() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    apply(&mut c, text_block(10, "same"));
    let first = layout_of(&c.commit().unwrap(), 10).expect("mounted");
    at_ratio(&mut c, 2.0);
    apply(&mut c, text_block(20, "same"));
    let fresh = layout_of(&c.commit().unwrap(), 20).expect("mounted");
    assert!(
        !Arc::ptr_eq(&fresh.0, &first.0),
        "laid out at the new ratio"
    );
}

#[test]
fn hidden_words_drawn_from_the_text_keep_its_typesetting() {
    let visibility = |id, v| style_op(id, &[("visibility", StyleValue::Str(v))]);
    // The last two words are queued: hidden, in their place in the lines.
    let mut c = three_words(
        true,
        vec![visibility(14, "hidden"), visibility(16, "hidden")],
    );
    let (text, first, content) = mounted_words(&c.commit().unwrap()).expect("mounted");
    assert_eq!(text.visible_text(), "fade ");
    let before = engine_counts(&c);
    let show = |c: &mut Core<FakeEngine>, ops: Vec<Op>| {
        apply(c, ops);
        let batch = c.commit().unwrap();
        assert_eq!(batch.items.len(), 1, "only the text: {:?}", batch.items);
        mounted_words(&batch).expect("the new text mounted")
    };
    // A word starts: shown, as a color would change, with the layout
    // already drawn and nothing typeset, measured or laid out again.
    let (text, layout, moved) = show(&mut c, vec![visibility(14, "visible")]);
    assert_eq!(text.visible_text(), "fade in ");
    assert!(Arc::ptr_eq(&layout.0, &first.0), "the layout drawn before");
    assert_eq!(moved, content);
    assert_eq!(engine_counts(&c), before);
    // The next one starts in a color of its own, and is hidden again.
    let fading = vec![
        visibility(16, "visible"),
        style_op(16, &[("color", StyleValue::Str("rgba(255, 0, 0, 0.5)"))]),
    ];
    let (text, layout, _) = show(&mut c, fading);
    assert_eq!(text.visible_text(), "fade in words");
    assert!(Arc::ptr_eq(&layout.0, &first.0));
    let (text, layout, _) = show(&mut c, vec![visibility(16, "hidden")]);
    assert_eq!(text.visible_text(), "fade in ");
    assert!(Arc::ptr_eq(&layout.0, &first.0));
    assert_eq!(engine_counts(&c), before);
    // New characters, or a new size, are typeset again.
    c.apply(Op::SetText {
        id: 17,
        text: "word".into(),
    })
    .unwrap();
    let (_, layout, _) = mounted_words(&c.commit().unwrap()).expect("the new text mounted");
    assert!(!Arc::ptr_eq(&layout.0, &first.0));
    let typeset = engine_counts(&c).0;
    assert!(typeset > before.0);
    apply(
        &mut c,
        vec![style_op(16, &[("fontSize", StyleValue::Number(20.0))])],
    );
    mounted_words(&c.commit().unwrap()).expect("the new text mounted");
    assert!(engine_counts(&c).0 > typeset);
}

#[test]
fn hidden_words_are_typeset_again_where_colors_are_typeset() {
    let mut c = three_words_with(
        false,
        true,
        vec![style_op(14, &[("visibility", StyleValue::Str("hidden"))])],
    );
    let (_, first, content) = mounted_words(&c.commit().unwrap()).expect("mounted");
    let before = engine_counts(&c);
    apply(
        &mut c,
        vec![style_op(14, &[("visibility", StyleValue::Str("visible"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(batch.items.len(), 1, "only the text: {:?}", batch.items);
    let (text, layout, moved) = mounted_words(&batch).expect("the new text mounted");
    assert!(!text.has_hidden());
    assert!(!Arc::ptr_eq(&layout.0, &first.0));
    assert_eq!(moved, content);
    assert_eq!(
        engine_counts(&c),
        (before.0 + 1, before.1, before.2 + 1),
        "typeset again without measuring again"
    );
}

#[test]
fn typewriter_letters_keep_measurements_where_colors_are_typeset() {
    let mut c = Core::new(
        FakeEngine {
            colors_at_draw: false,
            shapes_across_paint_spans: true,
            ..FakeEngine::default()
        },
        size_pt(320.0, 480.0),
    );
    let letters = ["h", "e", "l", "l", "o"];
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(2, &[("alignItems", StyleValue::Str("flex-start"))]),
        Op::Create {
            id: 10,
            tag: Tag::Text,
        },
    ];
    for (i, ch) in letters.into_iter().enumerate() {
        let (span, raw) = (12 + i as u32 * 2, 13 + i as u32 * 2);
        ops.extend([
            Op::Create {
                id: span,
                tag: Tag::Text,
            },
            style_op(span, &[("visibility", StyleValue::Str("hidden"))]),
            Op::CreateText {
                id: raw,
                text: ch.into(),
            },
            Op::Insert {
                parent: span,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: span,
                before: None,
            },
        ]);
    }
    ops.extend([
        Op::Insert {
            parent: 2,
            child: 10,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let (initial_text, mut prev_layout, content) =
        mounted_words(&c.commit().unwrap()).expect("mounted");
    assert_eq!(initial_text.visible_text(), "");
    assert_eq!(initial_text.spans.len(), 1);
    let initial = engine_counts(&c);

    for i in 0..letters.len() {
        let span = 12 + i as u32 * 2;
        apply(
            &mut c,
            vec![style_op(
                span,
                &[("visibility", StyleValue::Str("visible"))],
            )],
        );
        let batch = c.commit().unwrap();
        assert_eq!(batch.items.len(), 1, "only the text: {:?}", batch.items);
        let (text, layout, moved) = mounted_words(&batch).expect("the new text mounted");
        assert_eq!(text.visible_text(), &"hello"[..=i]);
        assert_eq!(text.spans.len(), if i + 1 < letters.len() { 2 } else { 1 });
        assert!(!Arc::ptr_eq(&layout.0, &prev_layout.0));
        assert_eq!(moved, content);
        let step = i as u32 + 1;
        assert_eq!(
            engine_counts(&c),
            (initial.0 + step, initial.1, initial.2 + step),
            "step {step}: re-typesets without re-measuring"
        );
        prev_layout = layout;
    }

    // Another block with the same characters split across colored/hidden runs
    // hits `MeasureCache` under the same `layout_hash` without measuring.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 30,
                tag: Tag::Text,
            },
            Op::Create {
                id: 32,
                tag: Tag::Text,
            },
            style_op(32, &[("color", StyleValue::Str("#ff0000"))]),
            Op::CreateText {
                id: 33,
                text: "he".into(),
            },
            Op::Create {
                id: 34,
                tag: Tag::Text,
            },
            style_op(34, &[("visibility", StyleValue::Str("hidden"))]),
            Op::CreateText {
                id: 35,
                text: "llo".into(),
            },
            Op::Insert {
                parent: 32,
                child: 33,
                before: None,
            },
            Op::Insert {
                parent: 34,
                child: 35,
                before: None,
            },
            Op::Insert {
                parent: 30,
                child: 32,
                before: None,
            },
            Op::Insert {
                parent: 30,
                child: 34,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 30,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let step = letters.len() as u32 + 1;
    assert_eq!(
        engine_counts(&c),
        (initial.0 + step, initial.1, initial.2 + step),
        "cached measurements shared across span splits"
    );
}

/// Shapes each span independently: each char is 10pt wide, and each adjacent
/// `('A', 'V')` pair inside the same span kerns `-2pt`. Splitting `'A'` and
/// `'V'` across spans loses that kerning, matching the web DOM and per-span
/// metric engines where `shapes_across_paint_spans` must remain `false`.
#[derive(Default)]
struct SplitSensitiveEngine {
    draws_colors_from_text: bool,
    measures: Cell<u32>,
}

impl TextEngine for SplitSensitiveEngine {
    /// Unwrapped span-shaped width.
    type Prepared = f32;

    fn draws_colors_from_text(&self) -> bool {
        self.draws_colors_from_text
    }

    fn prepare(&self, text: &AttributedText) -> f32 {
        let units: Vec<u16> = text.text.encode_utf16().collect();
        let mut width = 0.0f32;
        for span in &text.spans {
            let slice = &units[span.start as usize..span.end as usize];
            width += slice.len() as f32 * 10.0;
            for pair in slice.windows(2) {
                if pair[0] == u16::from(b'A') && pair[1] == u16::from(b'V') {
                    width -= 2.0;
                }
            }
        }
        width
    }

    fn measure(&self, &width: &f32, max_width: Option<Points>) -> Size<Points> {
        self.measures.set(self.measures.get() + 1);
        match max_width.map(|m| m.0) {
            Some(max) if width > max && max > 0.0 => size_pt(max, (width / max).ceil() * 16.0),
            _ => size_pt(width, 16.0),
        }
    }

    fn layout(&self, &width: &f32, box_size: Size<Points>) -> TextLayout {
        TextLayout(Arc::new((width, box_size)))
    }
}

#[test]
fn split_sensitive_typewriter_remeasures_on_span_boundary_changes() {
    let mut c = Core::new(SplitSensitiveEngine::default(), size_pt(320.0, 480.0));
    let word = "AVAVAVAV";
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(2, &[("alignItems", StyleValue::Str("flex-start"))]),
        Op::Create {
            id: 10,
            tag: Tag::Text,
        },
    ];
    for (i, ch) in word.bytes().enumerate() {
        let (span, raw) = (12 + i as u32 * 2, 13 + i as u32 * 2);
        ops.extend([
            Op::Create {
                id: span,
                tag: Tag::Text,
            },
            style_op(span, &[("visibility", StyleValue::Str("hidden"))]),
            Op::CreateText {
                id: raw,
                text: (ch as char).to_string(),
            },
            Op::Insert {
                parent: span,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: span,
                before: None,
            },
        ]);
    }
    ops.extend([
        Op::Insert {
            parent: 2,
            child: 10,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let (_, _, initial_box) = mounted_words(&c.commit().unwrap()).expect("mounted");
    assert_eq!(initial_box.size, size_pt(72.0, 16.0));

    let expected_widths = [74.0, 72.0, 74.0, 72.0, 74.0, 72.0, 74.0, 72.0];
    for (i, want_w) in expected_widths.into_iter().enumerate() {
        let span = 12 + i as u32 * 2;
        apply(
            &mut c,
            vec![style_op(
                span,
                &[("visibility", StyleValue::Str("visible"))],
            )],
        );
        let (_, _, content) = mounted_words(&c.commit().unwrap()).expect("mounted");
        assert_eq!(
            content.size,
            size_pt(want_w, 16.0),
            "step {}: split-sensitive engine must keep exact kerning width",
            i + 1
        );
    }
}

#[test]
fn split_sensitive_static_texts_do_not_share_measure_cache_across_span_cuts() {
    let mut c = Core::new(SplitSensitiveEngine::default(), size_pt(320.0, 480.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("alignItems", StyleValue::Str("flex-start"))]),
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 11,
                text: "AVAVAVAV".into(),
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 10,
                before: None,
            },
            Op::Create {
                id: 20,
                tag: Tag::Text,
            },
            Op::Create {
                id: 22,
                tag: Tag::Text,
            },
            style_op(22, &[("color", StyleValue::Str("#ff0000"))]),
            Op::CreateText {
                id: 23,
                text: "A".into(),
            },
            Op::Insert {
                parent: 22,
                child: 23,
                before: None,
            },
            Op::Create {
                id: 24,
                tag: Tag::Text,
            },
            style_op(24, &[("color", StyleValue::Str("#0000ff"))]),
            Op::CreateText {
                id: 25,
                text: "VAVAVAV".into(),
            },
            Op::Insert {
                parent: 24,
                child: 25,
                before: None,
            },
            Op::Insert {
                parent: 20,
                child: 22,
                before: None,
            },
            Op::Insert {
                parent: 20,
                child: 24,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 20,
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
    let content_of = |target: NodeId| {
        batch.items.iter().find_map(|item| match item {
            MountItem::Text { id, content, .. } if *id == target => Some(*content),
            _ => None,
        })
    };
    assert_eq!(content_of(10).unwrap().size, size_pt(72.0, 16.0));
    assert_eq!(content_of(20).unwrap().size, size_pt(74.0, 16.0));
}

#[test]
fn draws_colors_from_text_without_shapes_across_paint_spans_keeps_separate_cache_keys() {
    let mut c = Core::new(
        SplitSensitiveEngine {
            draws_colors_from_text: true,
            ..Default::default()
        },
        size_pt(320.0, 480.0),
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("alignItems", StyleValue::Str("flex-start"))]),
            Op::Create {
                id: 10,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 11,
                text: "AVAVAVAV".into(),
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 10,
                before: None,
            },
            Op::Create {
                id: 20,
                tag: Tag::Text,
            },
            Op::Create {
                id: 22,
                tag: Tag::Text,
            },
            style_op(22, &[("textDecorationLine", StyleValue::Str("underline"))]),
            Op::CreateText {
                id: 23,
                text: "A".into(),
            },
            Op::Insert {
                parent: 22,
                child: 23,
                before: None,
            },
            Op::Create {
                id: 24,
                tag: Tag::Text,
            },
            style_op(24, &[("color", StyleValue::Str("#0000ff"))]),
            Op::CreateText {
                id: 25,
                text: "VAVAVAV".into(),
            },
            Op::Insert {
                parent: 24,
                child: 25,
                before: None,
            },
            Op::Insert {
                parent: 20,
                child: 22,
                before: None,
            },
            Op::Insert {
                parent: 20,
                child: 24,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 20,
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
    let content_of = |target: NodeId| {
        batch.items.iter().find_map(|item| match item {
            MountItem::Text { id, content, .. } if *id == target => Some(*content),
            _ => None,
        })
    };
    assert_eq!(content_of(10).unwrap().size, size_pt(72.0, 16.0));
    assert_eq!(content_of(20).unwrap().size, size_pt(74.0, 16.0));

    // In-place color changes on one block still take the `same_but_colors` fast path.
    let measures_before = c.text_engine.measures.get();
    apply(
        &mut c,
        vec![style_op(10, &[("color", StyleValue::Str("#00ff00"))])],
    );
    c.commit().unwrap();
    assert_eq!(c.text_engine.measures.get(), measures_before);
}

/// A GPU view named from JS gets its registered renderer's source with its
/// creation, and its props as a native component's.
#[test]
fn a_gpu_view_gets_its_registered_renderer_and_props() {
    let mut c = core();
    let source = crate::gpu::GpuSource::new(1_u8);
    let mut registry = crate::element::Registry::new();
    registry.gpu_renderer_source("test/scene", source.clone());
    c.set_components(registry);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::GpuView,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component("test/scene".into()),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ComponentProp("exposure".into(), Some(serde_json::json!(1.5))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let at = |pred: &dyn Fn(&MountItem) -> bool| batch.items.iter().position(pred);
    let create = at(&|i| {
        matches!(
            i,
            MountItem::Create {
                id: 2,
                kind: ViewKind::View
            }
        )
    })
    .unwrap();
    let gpu = at(&|i| matches!(i, MountItem::GpuView { id: 2, source: Some(s) } if *s == source))
        .expect("the renderer reaches the platform");
    let props = at(&|i| matches!(i, MountItem::ComponentProps { id: 2, .. })).unwrap();
    assert!(create < gpu && gpu < props);
    // Not a native component: no component name is sent.
    assert!(at(&|i| matches!(i, MountItem::Component { .. })).is_none());

    // Another renderer: the view's props are sent again, for it.
    let other = crate::gpu::GpuSource::new(2_u8);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::GpuRenderer(Some(other.clone())),
        }],
    );
    let batch = c.commit().unwrap();
    let gpu = batch
        .items
        .iter()
        .position(|i| matches!(i, MountItem::GpuView { id: 2, source: Some(s) } if *s == other))
        .expect("the new renderer");
    let props = batch
        .items
        .iter()
        .position(|i| {
            matches!(i, MountItem::ComponentProps { id: 2, props }
                if props.iter().any(|(k, _)| &**k == "exposure"))
        })
        .expect("its props again");
    assert!(gpu < props);
}

/// A GPU view naming no registered renderer is a plain view: nothing tells
/// the platform of a renderer.
#[test]
fn a_gpu_view_of_an_unknown_renderer_draws_nothing() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::GpuView,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Component("test/missing".into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::GpuView {
            source: Some(_),
            ..
        }
    )));
}

/// An inline child view inside a wrapping text is mounted as a real subview
/// and keeps its scrollable reach when unclipped, while synthetic span-padding
/// spacers still count as bounded text.
#[test]
fn inline_view_in_wrapped_text_keeps_scrollable_overflow() {
    use StyleValue::Number;
    let mut c = Core::new(crate::ApproxTextEngine, size_pt(160.0, 100.0));
    c.set_tokens(crate::element::tokens::sample());
    add(
        &mut c,
        2,
        Tag::Scroll,
        ROOT_ID,
        &[("width", Number(160.0)), ("height", Number(60.0))],
    );
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Horizontal(true),
    })
    .unwrap();
    add(&mut c, 3, Tag::View, 2, &[("width", Number(160.0))]);
    c.apply(class_op(3, "flex-col")).unwrap();
    add(&mut c, 4, Tag::Text, 3, &[("height", Number(32.0))]);
    add(
        &mut c,
        5,
        Tag::View,
        4,
        &[("width", Number(260.0)), ("height", Number(16.0))],
    );
    let batch = c.commit().unwrap();
    let content = scroll_content_size(&batch, 2).unwrap();
    assert_eq!(content.width, px(260.0));

    // A padded inline text span adds synthetic spacer attachments (not views),
    // so the enclosing wrapping text still stays bounded to its 240pt column.
    let mut padded = Core::new(crate::ApproxTextEngine, size_pt(240.0, 100.0));
    padded.set_tokens(crate::element::tokens::sample());
    add(
        &mut padded,
        2,
        Tag::Scroll,
        ROOT_ID,
        &[("height", Number(80.0))],
    );
    padded
        .apply(Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        })
        .unwrap();
    add(&mut padded, 3, Tag::View, 2, &[("width", Number(240.0))]);
    padded.apply(class_op(3, "flex-col")).unwrap();
    add(
        &mut padded,
        4,
        Tag::Text,
        3,
        &[
            ("fontSize", Number(10.0 / 0.55)),
            ("lineHeight", Number(20.0)),
        ],
    );
    add(
        &mut padded,
        5,
        Tag::Text,
        4,
        &[("paddingLeft", Number(4.0)), ("paddingRight", Number(4.0))],
    );
    padded
        .apply(Op::CreateText {
            id: 6,
            text: "long_identifier_in_a_narrow_column".into(),
        })
        .unwrap();
    padded
        .apply(Op::Insert {
            parent: 5,
            child: 6,
            before: None,
        })
        .unwrap();
    let batch = padded.commit().unwrap();
    let content = scroll_content_size(&batch, 2).unwrap();
    assert_eq!(content.width, px(240.0));
}

/// With tree order tracked (a platform's focus traversal), a list's
/// recycled cells come in the order they are on screen, not in the order
/// they were made, and their moves send the order again.
#[test]
fn tracked_tree_order_puts_a_lists_cells_in_screen_order() {
    let mut c = core();
    c.set_tree_order_tracking(true);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let mut order = Vec::new();
    let mut take = |batch: Option<MountBatch>| {
        for item in batch.into_iter().flat_map(|b| b.items) {
            if let MountItem::TreeOrder(nodes) = item {
                order = nodes;
            }
        }
    };
    take(c.commit());
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    take(c.commit());
    for y in [600.0, 300.0, 1500.0, 900.0, 2400.0, 1700.0] {
        c.set_scroll_offset(2, point(px(0.0), px(y)), u32::MAX);
        take(c.commit());
        render_binds(&mut c, &mut next_id, &mut cells, 50.0);
        take(c.commit());
    }
    let shown: Vec<u32> = order
        .iter()
        .copied()
        .filter(|id| cells.contains(id))
        .collect();
    assert_eq!(shown.len(), cells.len());
    let y = |id: &u32| c.nodes[c.key(*id).unwrap() as usize].frame.origin.y.0;
    assert!(shown.windows(2).all(|w| y(&w[0]) <= y(&w[1])), "{shown:?}");
    // The cells were recycled out of the order they were made in.
    assert_ne!(shown, cells);
}

#[test]
fn display_none_hides_and_restores_view_style() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 10,
                before: None,
            },
            style_op(10, &[("display", StyleValue::Str("none"))]),
            Op::Create {
                id: 11,
                tag: Tag::View,
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
        ],
    );
    let initial = c.commit().unwrap();
    assert_eq!(hidden_in(&initial, 10).0, Some(true));
    assert_eq!(hidden_in(&initial, 11).0, None);

    // Showing the container restores `style.hidden = false`.
    apply(
        &mut c,
        vec![style_op(10, &[("display", StyleValue::Str("flex"))])],
    );
    let shown = c.commit().unwrap();
    assert_eq!(hidden_in(&shown, 10).0, Some(false));

    // Hiding again emits `style.hidden = true` on the container only.
    apply(
        &mut c,
        vec![style_op(10, &[("display", StyleValue::Str("none"))])],
    );
    let hidden = c.commit().unwrap();
    assert_eq!(hidden_in(&hidden, 10).0, Some(true));
    assert_eq!(hidden_in(&hidden, 11).0, None);

    // Explicit `visibility: hidden` keeps the node hidden when `display` returns.
    apply(
        &mut c,
        vec![style_op(
            10,
            &[
                ("display", StyleValue::Str("flex")),
                ("visibility", StyleValue::Str("hidden")),
            ],
        )],
    );
    let still_hidden = c.commit().unwrap();
    assert_eq!(hidden_in(&still_hidden, 10).0, Some(true));
}

#[test]
fn commands_reach_created_views_only() {
    let mut c = input_core();
    c.apply(Op::Command {
        id: 2,
        command: crate::Command::Focus,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(matches!(
        batch.items.last(),
        Some(MountItem::Command {
            id: 2,
            command: crate::Command::Focus
        })
    ));
    c.apply(Op::Create {
        id: 3,
        tag: Tag::Input,
    })
    .unwrap();
    c.apply(Op::Command {
        id: 3,
        command: crate::Command::Focus,
    })
    .unwrap();
    assert!(c.commit().is_none());
}

/// A platform whose native order is the tree's unless a `zIndex` restacks
/// a view gets no tree order until one does, then on every change (#6276).
#[test]
fn tree_order_on_restack_waits_for_a_z_index() {
    let mut c = core();
    c.set_tree_order_on_restack(true);
    let order = |batch: &MountBatch| {
        batch.items.iter().find_map(|item| match item {
            MountItem::TreeOrder(nodes) => Some(nodes.clone()),
            _ => None,
        })
    };
    let create = |id| Op::Create { id, tag: Tag::View };
    let insert = |child| Op::Insert {
        parent: ROOT_ID,
        child,
        before: None,
    };
    apply(&mut c, vec![create(2), create(3), insert(2), insert(3)]);
    assert_eq!(order(&c.commit().unwrap()), None, "no zIndex: no order");
    apply(&mut c, vec![create(4), insert(4)]);
    assert_eq!(order(&c.commit().unwrap()), None);
    c.apply(Op::SetStyle {
        id: 2,
        style: style(&[("zIndex", StyleValue::Number(5.0))]),
        patch: StylePatch::default(),
    })
    .unwrap();
    assert_eq!(order(&c.commit().unwrap()), Some(vec![ROOT_ID, 2, 3, 4]));
    apply(&mut c, vec![create(5), insert(5)]);
    assert_eq!(order(&c.commit().unwrap()), Some(vec![ROOT_ID, 2, 3, 4, 5]));
}

#[test]
fn tracked_tree_order_follows_logical_moves_without_following_stacking() {
    let mut c = core();
    c.set_tree_order_tracking(true);
    let order = |batch: &MountBatch| {
        batch.items.iter().find_map(|item| match item {
            MountItem::TreeOrder(nodes) => Some(nodes.clone()),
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
                tag: Tag::View,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 2,
                style: style(&[("zIndex", StyleValue::Number(5.0))]),
                patch: StylePatch::default(),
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
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(insert_items(&batch).contains(&(ROOT_ID, 3, Some(2))));
    assert_eq!(order(&batch), Some(vec![ROOT_ID, 2, 4, 3]));
    c.apply(Op::SetStyle {
        id: 3,
        style: style(&[("zIndex", StyleValue::Number(9.0))]),
        patch: StylePatch::default(),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(insert_items(&batch), vec![(ROOT_ID, 3, None)]);
    // Restacking keeps the logical order, and sends it again for a backend
    // whose Tab follows its native order to correct that (#6276).
    assert_eq!(order(&batch), Some(vec![ROOT_ID, 2, 4, 3]));
    for (op, expected) in [
        (
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: Some(2),
            },
            vec![ROOT_ID, 3, 2, 4],
        ),
        (
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            vec![ROOT_ID, 3, 4, 2],
        ),
        (
            Op::Remove {
                parent: ROOT_ID,
                child: 3,
            },
            vec![ROOT_ID, 2],
        ),
    ] {
        c.apply(op).unwrap();
        assert_eq!(order(&c.commit().unwrap()), Some(expected));
    }
    assert!(c.commit().is_none());
    c.set_tree_order_tracking(false);
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 3,
        before: None,
    })
    .unwrap();
    assert_eq!(order(&c.commit().unwrap()), None);
}

#[test]
fn view_props_and_gestures_reach_the_platform() {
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
                prop: Prop::HitSlop(crate::EdgeInsets::all(px(10.0))),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::PinchValue(Some(7)),
            },
            Op::Insert {
                parent: 1,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(
        |i| matches!(i, MountItem::ViewProps { id: 2, props } if props.hit_slop.top == px(10.0))
    ));
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Gestures { id: 2, values } if values.pinch == Some(7)))
    );
}

/// `accessibilityActiveDescendant` and `accessibilityControls` name other
/// views: the platform gets their ids, as the views named change, come
/// after the one naming them or go.
#[test]
fn accessibility_relations_name_other_views() {
    use crate::element::ElementTarget;
    let mut c = core();
    let view = |id| Op::Create { id, tag: Tag::View };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let active = |target: Option<NodeId>| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::ActiveDescendant(
            target.map(ElementTarget::of_node),
        )),
    };
    // A field naming its list and the list's first option.
    apply(
        &mut c,
        vec![
            view(2),
            view(4),
            view(6),
            view(8),
            insert(1, 2),
            insert(1, 4),
            insert(4, 6),
            insert(4, 8),
            active(Some(6)),
            Op::SetProp {
                id: 2,
                prop: Prop::Accessibility(AccessibilityProp::Controls(vec![
                    ElementTarget::of_node(4),
                ])),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(relations_in(&batch, 2), Some((Some(6), Some(4))));
    // The highlight moves: only the field's props go again.
    apply(&mut c, vec![active(Some(8))]);
    let batch = c.commit().unwrap();
    assert_eq!(relations_in(&batch, 2), Some((Some(8), Some(4))));
    // Something else changes: the field's props do not go again.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 6,
            prop: Prop::TestId(Some("first".into())),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(relations_in(&batch, 2), None);
    // The option named goes: the field names none.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 4,
                child: 8,
            },
            Op::Release { id: 8 },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(relations_in(&batch, 2), Some((None, Some(4))));
    // A view named before it is made is named once it is.
    apply(&mut c, vec![active(Some(10))]);
    assert_eq!(c.commit().and_then(|b| relations_in(&b, 2)), None);
    apply(&mut c, vec![view(10), insert(4, 10)]);
    let batch = c.commit().unwrap();
    assert_eq!(relations_in(&batch, 2), Some((Some(10), Some(4))));
    // Cleared.
    apply(
        &mut c,
        vec![
            active(None),
            Op::SetProp {
                id: 2,
                prop: Prop::Accessibility(AccessibilityProp::Controls(Vec::new())),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(relations_in(&batch, 2), Some((None, None)));
    assert!(c.relators.is_empty());
}

#[test]
fn controls_clear_when_mounted_target_moves_into_culled_ancestor() {
    let mut c = core();
    let (scroll, spacer, far_box, ctrl, near_row, panel) = (2, 4, 6, 8, 10, 12);
    views(
        &mut c,
        &[
            (ctrl, ROOT_ID, ""),
            (near_row, ROOT_ID, ""),
            (panel, ROOT_ID, ""),
        ],
    );
    let mut ops = add_root_node(scroll, Tag::Scroll);
    ops.push(style_op(scroll, &[("height", StyleValue::Number(100.0))]));
    ops.extend(child_view(spacer, scroll, 2000.0, &[]));
    ops.extend(child_view(far_box, scroll, 50.0, &[]));
    ops.push(controls_op(ctrl, &[panel, near_row]));
    apply(&mut c, ops);

    let first = c.commit().unwrap();
    assert!(created_in(&first).contains(&panel) && !created_in(&first).contains(&far_box));
    assert_eq!(
        a11y_in(&first, ctrl).map(|a| a.controls.as_slice()),
        Some(&[panel, near_row][..])
    );

    // Move already-mounted `panel` into offscreen uncreated `far_box`.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: far_box,
            child: panel,
            before: None,
        }],
    );
    let moved = c.commit().unwrap();
    assert!(
        moved
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id } if *id == panel))
    );
    assert!(
        !moved
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Insert { child, .. } if *child == panel))
    );
    assert_eq!(
        a11y_in(&moved, ctrl).map(|a| a.controls.as_slice()),
        Some(&[near_row][..])
    );

    // Scrolling `far_box` into view creates it, remounts `panel`, and restores controls.
    c.set_scroll_offset(scroll, point(Points::ZERO, Points(2000.0)), 0);
    let shown = c.commit().unwrap();
    assert!(created_in(&shown).contains(&far_box));
    assert!(
        shown
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Insert { parent, child, .. } if *parent == far_box && *child == panel))
    );
    assert_eq!(
        a11y_in(&shown, ctrl).map(|a| a.controls.as_slice()),
        Some(&[panel, near_row][..])
    );
}

/// `accessibilityDescribedBy` names the view that describes this one (a
/// field's error line): the platform gets its id, and the description is
/// that view's text, followed as it changes, over the view's own
/// `accessibilityDescription`, which comes back once it names none.
#[test]
fn accessibility_described_by_describes_a_view_with_another_ones_text() {
    use crate::element::ElementTarget;
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let described_by = |target: Option<NodeId>| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::DescribedBy(
            target.map(ElementTarget::of_node),
        )),
    };
    let description = |text: &str| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::Description(Some(text.into()))),
    };
    let create = |id, tag| Op::Create { id, tag };
    let raw = |id, text: &str| Op::CreateText {
        id,
        text: text.into(),
    };
    // A field and its error line: an icon labelled, two texts, a hidden
    // one.
    apply(
        &mut c,
        vec![
            create(2, Tag::View),
            create(4, Tag::View),
            create(6, Tag::View),
            Op::SetProp {
                id: 6,
                prop: Prop::Accessibility(AccessibilityProp::Label(Some("Error".into()))),
            },
            create(8, Tag::Text),
            raw(10, "Enter a name."),
            create(12, Tag::Text),
            raw(14, "Use letters"),
            create(16, Tag::Text),
            raw(18, "hidden"),
            Op::SetProp {
                id: 16,
                prop: Prop::Accessibility(AccessibilityProp::Hidden(true)),
            },
            insert(8, 10),
            insert(12, 14),
            insert(16, 18),
            insert(4, 6),
            insert(4, 8),
            insert(4, 12),
            insert(4, 16),
            insert(1, 2),
            insert(1, 4),
            description("Required"),
            described_by(Some(4)),
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        described_in(&batch, 2),
        Some((Some("Error Enter a name. Use letters".into()), Some(4)))
    );
    // The error line's text changes: the description follows.
    apply(
        &mut c,
        vec![Op::SetText {
            id: 14,
            text: "Use letters only".into(),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        described_in(&batch, 2),
        Some((Some("Error Enter a name. Use letters only".into()), Some(4)))
    );
    // Something else changes: the field's props do not go again.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 6,
            prop: Prop::TestId(Some("icon".into())),
        }],
    );
    assert_eq!(c.commit().and_then(|b| described_in(&b, 2)), None);
    // Its own description changes while it is described: what the
    // platform reads stays the named view's text.
    apply(&mut c, vec![description("Your name")]);
    assert_eq!(c.commit().and_then(|b| described_in(&b, 2)), None);
    // The error line leaves the tree (not released yet, as a region
    // keeps what it removes until it lets it go): its own description
    // is back.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 1,
            child: 4,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        described_in(&batch, 2),
        Some((Some("Your name".into()), None))
    );
    // Back in the tree: described again.
    apply(&mut c, vec![insert(1, 4)]);
    let batch = c.commit().unwrap();
    assert_eq!(
        described_in(&batch, 2),
        Some((Some("Error Enter a name. Use letters only".into()), Some(4)))
    );
    // Gone for good.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 1,
                child: 4,
            },
            Op::Release { id: 4 },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        described_in(&batch, 2),
        Some((Some("Your name".into()), None))
    );
    // Cleared.
    apply(&mut c, vec![described_by(None)]);
    let _ = c.commit();
    assert!(c.relators.is_empty());
    let a = &c.nodes[c.key(2).unwrap() as usize]
        .props
        .as_ref()
        .unwrap()
        .accessibility;
    assert_eq!(a.description.as_deref(), Some("Your name"));
    assert_eq!(a.described_by, None);
}

/// An error line hidden from assistive technologies (`accessibilityHidden`,
/// so that it is not read twice) and named by `accessibilityDescribedBy`
/// still describes the field, as the web's `aria-describedby` reads a hidden
/// element it names.
#[test]
fn accessibility_described_by_a_hidden_line_still_describes() {
    use crate::element::ElementTarget;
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
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 6,
                text: "Enter a name.".into(),
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Accessibility(AccessibilityProp::Hidden(true)),
            },
            insert(4, 6),
            insert(1, 2),
            insert(1, 4),
            Op::SetProp {
                id: 2,
                prop: Prop::Accessibility(AccessibilityProp::DescribedBy(Some(
                    ElementTarget::of_node(4),
                ))),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        described_in(&batch, 2),
        Some((Some("Enter a name.".into()), Some(4)))
    );
}

#[test]
fn a_child_moved_between_space_parents_takes_the_new_margin() {
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-row space-x-2 w-[300px] h-[20px]");
    view_with_classes(&mut c, 3, "flex-row space-x-8 w-[300px] h-[20px]");
    let mut ops = Vec::new();
    for (id, parent) in [(4, 2), (5, 2), (6, 3), (7, 3)] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(class_op(id, "size-[20px]"));
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    c.commit().unwrap();
    // 4 leaves `space-x-2` for `space-x-8`, before 7: 8 * 4 after it.
    c.apply(Op::Remove {
        parent: 2,
        child: 4,
    })
    .unwrap();
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 3,
            child: 4,
            before: Some(7),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 7).map(|f| f.origin.x.0), Some(104.0));
}

#[test]
fn supported_orientations_decode_per_element() {
    use crate::{
        ModalConfig, ModalProp, ScreenProp,
        js::host::{HostCx, HostProps},
    };
    // Pages and dialogs share the name: each element decodes it as its own
    // prop, never the other's (a dialog's went to the page's before).
    let value = HostTestValue::Array(vec![
        HostTestValue::String("portrait"),
        HostTestValue::String("landscape-left"),
    ]);
    let bits = ModalConfig::PORTRAIT | ModalConfig::LANDSCAPE_LEFT;
    let decode = |tag: Tag| {
        let mut cx = HostCx::for_element(tag);
        <Prop as HostProps>::decode("supportedOrientations", &value, &mut cx)
            .expect("a supportedOrientations prop")
            .expect("a value")
    };
    assert_eq!(
        decode(Tag::Screen),
        Prop::Screen(ScreenProp::Orientations(bits))
    );
    assert_eq!(
        decode(Tag::Modal),
        Prop::Modal(ModalProp::Orientations(bits))
    );
    // Cleared from JS, each resets to its own element's "none".
    assert_eq!(
        Prop::Screen(ScreenProp::Orientations(bits)).reset(),
        Some(Prop::Screen(ScreenProp::Orientations(0)))
    );
    assert_eq!(
        Prop::Modal(ModalProp::Orientations(bits)).reset(),
        Some(Prop::Modal(ModalProp::Orientations(0)))
    );
}

#[test]
fn logical_and_physical_sides_follow_declaration_order_in_ltr_and_rtl() {
    use crate::{element::env::Environment, style::Color};
    let red = Color::parse("red").unwrap();
    let blue = Color::parse("blue").unwrap();
    let green = Color::parse("green").unwrap();

    // 1. Tailwind `ps-4 pl-2`: in LTR the later `pl-2` (8) overrides `ps-4` (16);
    //    in RTL `ps-4` moves to the right side so both `pl-2` (left=8) and
    //    `ps-4` (right=16) apply.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "w-[200px] h-[40px] ps-4 pl-2"),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "w-full h-full"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (8.0, 192.0));

    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (8.0, 176.0));

    // 2. Inline physical properties override logical classes on the colliding
    //    side in LTR, while keeping the logical value on the opposite side in RTL.
    let mut c = core();
    view_with_classes(&mut c, 2, "border-s-4 border-s-[#ff0000] rounded-ss-[12px]");
    c.apply(style_op(
        2,
        &[
            ("borderLeftWidth", StyleValue::Number(2.0)),
            ("borderLeftColor", StyleValue::Str("blue")),
            ("borderTopLeftRadius", StyleValue::Number(3.0)),
        ],
    ))
    .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(
        v.borders.widths.to_array().map(|w| w.0),
        [0.0, 0.0, 0.0, 2.0]
    );
    assert_eq!(v.borders.colors[3], blue);
    assert_eq!(v.radii().top_left, px(3.0));
    assert_eq!(v.radii().top_right, px(0.0));

    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(
        v.borders.widths.to_array().map(|w| w.0),
        [0.0, 4.0, 0.0, 2.0]
    );
    assert_eq!(v.borders.colors[1], red);
    assert_eq!(v.borders.colors[3], blue);
    assert_eq!(v.radii().top_left, px(3.0));
    assert_eq!(v.radii().top_right, px(12.0));

    // 3. `border-s-current border-[#0000ff]` clears BorderStartColor's currentColor bit,
    //    and `border-[#0000ff]` + inline `borderStartWidth: 2` keeps blue instead of black.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "text-[#008000] border-s-2 border-s-current border-[#0000ff]",
    );
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.colors, [blue; 4]);

    let mut c = core();
    view_with_classes(&mut c, 2, "text-[#008000] border-[#0000ff]");
    c.apply(style_op(
        2,
        &[("borderStartWidth", StyleValue::Number(2.0))],
    ))
    .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.widths.left, px(2.0));
    assert_eq!(v.borders.colors[3], blue);

    // 4. `border-l-[#ff0000] border-s-current` lets currentColor win on start side
    //    in LTR and apply to right side in RTL.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "text-[#008000] border-2 border-l-[#ff0000] border-s-current",
    );
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.colors[3], green);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.colors[1], green);
    assert_eq!(v.borders.colors[3], red);

    // 5. In one inline style object, logical longhands win over shorthands regardless of order.
    let mut c = core();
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
                    ("width", StyleValue::Number(200.0)),
                    ("height", StyleValue::Number(40.0)),
                    ("paddingStart", StyleValue::Number(24.0)),
                    ("padding", StyleValue::Number(8.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("width", StyleValue::Str("100%")),
                    ("height", StyleValue::Str("100%")),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (24.0, 168.0));

    // 6. A later logical padding overrides an earlier physical `env()` padding on the
    //    colliding side without dropping `env()` in RTL.
    let mut c = core();
    let mut env = Environment::default();
    env.safe_area.left = px(20.0);
    c.set_environment(env);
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
                    ("width", StyleValue::Number(200.0)),
                    ("height", StyleValue::Number(40.0)),
                    ("paddingLeft", StyleValue::Str("env(safe-area-inset-left)")),
                    ("paddingStart", StyleValue::Number(12.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("width", StyleValue::Str("100%")),
                    ("height", StyleValue::Str("100%")),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (12.0, 188.0));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (20.0, 168.0));

    // 7. Tailwind `ps-4 p-2`, `!important` `pl-2!` over inline `paddingStart`, and
    //    inline `paddingLeft: null` over class `ps-4`.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "w-[200px] h-[40px] ps-4 p-2"),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "w-full h-full"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (8.0, 184.0));

    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "w-[200px] h-[40px] pl-2!"),
            style_op(2, &[("paddingStart", StyleValue::Number(24.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "w-full h-full"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (8.0, 192.0));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (8.0, 168.0));

    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            class_op(2, "w-[200px] h-[40px] ps-4"),
            style_op(2, &[("paddingLeft", StyleValue::Null)]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "w-full h-full"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (0.0, 200.0));
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let batch = c.commit().unwrap();
    let f = frame_of(&batch, 3).unwrap();
    assert_eq!((f.origin.x.0, f.size.width.0), (0.0, 184.0));
}

#[test]
fn group_readers_are_counted_as_the_tree_changes() {
    use crate::tailwind::state::HOVERED;
    let mut c = core();
    view_with_classes(&mut c, 2, "group");
    views_in(
        &mut c,
        &[
            (3, 2, "h-8"),
            (4, 3, "h-4 opacity-100 group-hover:opacity-50"),
            (5, 3, "h-4"),
            (6, ROOT_ID, "h-8"),
        ],
    );
    c.commit().unwrap();
    c.assert_group_readers_counted();
    // Moved out of the group, then back while it is hovered.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 6,
            child: 3,
            before: None,
        }],
    );
    c.commit();
    c.assert_group_readers_counted();
    c.set_states(2, HOVERED);
    c.commit();
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        }],
    );
    let batch = c.commit();
    c.assert_group_readers_counted();
    assert_eq!(opacity_of(&batch, 4), Some(0.5));
    // Its classes stop reading the group, then read it again.
    apply(&mut c, vec![class_op(4, "h-4 opacity-100")]);
    c.commit();
    c.assert_group_readers_counted();
    apply(
        &mut c,
        vec![class_op(4, "h-4 opacity-100 group-hover:opacity-50")],
    );
    let batch = c.commit();
    c.assert_group_readers_counted();
    assert_eq!(opacity_of(&batch, 4), Some(0.5));
    // A part showing the group's press counts too.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 5,
            prop: Prop::ProjectedActive(Some("")),
        }],
    );
    c.commit();
    c.assert_group_readers_counted();
    // The view around it stops being a group (its hover, no longer
    // tracked, is forgotten), then is one again and is hovered.
    apply(&mut c, vec![class_op(2, "h-20")]);
    let batch = c.commit();
    assert_eq!(opacity_of(&batch, 4), Some(1.0));
    apply(&mut c, vec![class_op(2, "group h-20")]);
    c.commit();
    c.set_states(2, HOVERED);
    let batch = c.commit();
    assert_eq!(opacity_of(&batch, 4), Some(0.5));
    // Removed and released.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: 3,
                child: 4,
            },
            Op::Release { id: 4 },
        ],
    );
    c.commit();
    c.assert_group_readers_counted();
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
    c.assert_group_readers_counted();
}

/// A view's own selection color (Rust's `Element::selection_color`)
/// reaches the texts in it as its `selection:bg-*` class does, over that
/// class; a text's own wins, and clearing it clears theirs.
#[test]
fn a_view_selection_color_reaches_the_texts_inside() {
    let mut c = core();
    view_with_classes(&mut c, 2, "selection:bg-red-500");
    let view_color = |color| Op::SetProp {
        id: 2,
        prop: Prop::SelectionColor(color),
    };
    let mut ops = vec![view_color(Some(Color(0x00ff_00ff)))];
    for (id, classes) in [(3, "select-text"), (5, "select-text selection:bg-blue-500")] {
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
    let highlight = |batch: &MountBatch, id| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Text { id: i, text, .. } if *i == id => Some(text.selection_color),
            _ => None,
        })
    };
    assert_eq!(highlight(&batch, 3), Some(Some(Color(0x00ff_00ff))));
    assert_eq!(highlight(&batch, 5), Some(Some(Color(0x2b7f_ffff))));
    // Changing the view's reaches them; without it the class's is left.
    c.apply(view_color(Some(Color(0x0000_ffff)))).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(highlight(&batch, 3), Some(Some(Color(0x0000_ffff))));
    c.apply(view_color(None)).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(highlight(&batch, 3), Some(Some(Color(0xfb2c_36ff))));
}

/// A wrapper that passes its position on (`Prop::PassPosition`, an
/// `each` row's root around a `dynamic`): its child's `first:` and
/// `last:` read the wrapper's place among the rows, not the child's
/// place as its wrapper's only child, and follow the rows as they come
/// and go.
#[test]
fn a_wrapper_passes_its_position_to_its_children() {
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-col");
    // Row `n`: wrapper `n`, its content `n + 1`.
    let add_row = |c: &mut Core<FakeEngine>, row: NodeId, before: Option<NodeId>| {
        apply(
            c,
            vec![
                Op::Create {
                    id: row,
                    tag: Tag::View,
                },
                Op::SetProp {
                    id: row,
                    prop: Prop::PassPosition(true),
                },
                Op::Create {
                    id: row + 1,
                    tag: Tag::View,
                },
                class_op(
                    row + 1,
                    "h-2 bg-red-500 first:bg-green-500 last:bg-blue-500",
                ),
                Op::Insert {
                    parent: row,
                    child: row + 1,
                    before: None,
                },
                Op::Insert {
                    parent: 2,
                    child: row,
                    before,
                },
            ],
        );
    };
    for row in [10, 20, 30] {
        add_row(&mut c, row, None);
    }
    let batch = c.commit().unwrap();
    let green = Color(0x00c9_50ff);
    let red = Color(0xfb2c_36ff);
    let blue = Color(0x2b7f_ffff);
    let bg = |batch: &MountBatch, id| view_style_of(batch, id).unwrap().background_color;
    assert_eq!(bg(&batch, 11), green);
    assert_eq!(bg(&batch, 21), red);
    assert_eq!(bg(&batch, 31), blue);
    // A row added first: the old first row is in the middle now.
    add_row(&mut c, 40, Some(10));
    let batch = c.commit().unwrap();
    assert_eq!(bg(&batch, 41), green);
    assert_eq!(bg(&batch, 11), red);
    // Removing the last row makes the one before it last.
    c.apply(Op::Remove {
        parent: 2,
        child: 30,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(bg(&batch, 21), blue);
    // Without the prop, the middle row's content is its wrapper's only
    // child again: first and last, and `last:` comes after `first:`.
    c.apply(Op::SetProp {
        id: 10,
        prop: Prop::PassPosition(false),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(bg(&batch, 11), blue);
}

/// Content given its positional classes after its rows mounted, when no
/// child read a position yet: it reads its wrapper's place, and follows
/// it when a view joins the rows that reads no position itself.
#[test]
fn content_classed_after_mounting_follows_its_wrapper() {
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-col");
    for row in [10, 20] {
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: row,
                    tag: Tag::View,
                },
                Op::SetProp {
                    id: row,
                    prop: Prop::PassPosition(true),
                },
                Op::Create {
                    id: row + 1,
                    tag: Tag::View,
                },
                class_op(row + 1, "h-2"),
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
    }
    c.commit().unwrap();
    for row in [10, 20] {
        c.apply(class_op(
            row + 1,
            "h-2 bg-red-500 first:bg-green-500 last:bg-blue-500",
        ))
        .unwrap();
    }
    let batch = c.commit().unwrap();
    let bg = |batch: &MountBatch, id| view_style_of(batch, id).unwrap().background_color;
    assert_eq!(bg(&batch, 11), Color(0x00c9_50ff));
    assert_eq!(bg(&batch, 21), Color(0x2b7f_ffff));
    // A plain view first: the first row's content is no longer first.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-2"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: Some(10),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(bg(&batch, 11), Color(0xfb2c_36ff));
}

#[test]
fn disabled_views_take_no_presses() {
    let mut c = core();
    view_with_classes(&mut c, 2, "disabled:opacity-40");
    let press = |enabled| Op::Listen {
        id: 2,
        event: EventKind::Press,
        enabled,
    };
    let disabled = |d| Op::SetProp {
        id: 2,
        prop: Prop::Native(NativeProp::Disabled(d)),
    };
    let events_of = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Events { id: 2, events } => Some(*events),
            _ => None,
        })
    };
    apply(&mut c, vec![press(true), disabled(true)]);
    let batch = c.commit().unwrap();
    assert!(!events_of(&batch).unwrap().contains(EventKind::Press));
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.4);
    apply(&mut c, vec![disabled(false)]);
    let batch = c.commit().unwrap();
    assert!(events_of(&batch).unwrap().contains(EventKind::Press));
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
}

/// A view that takes no presses unmounts its other listeners when it is
/// disabled too: a secondary click goes on to the listener around it.
#[test]
fn disabled_views_hear_no_context_menus_or_file_drops() {
    let mut c = core();
    view_with_classes(&mut c, 2, "disabled:opacity-40");
    let disabled = |d| Op::SetProp {
        id: 2,
        prop: Prop::Native(NativeProp::Disabled(d)),
    };
    let events_of = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Events { id: 2, events } => Some(*events),
            _ => None,
        })
    };
    apply(
        &mut c,
        [EventKind::ContextMenu, EventKind::FileDrop]
            .into_iter()
            .map(|event| Op::Listen {
                id: 2,
                event,
                enabled: true,
            })
            .collect(),
    );
    let batch = c.commit().unwrap();
    let events = events_of(&batch).unwrap();
    assert!(events.contains(EventKind::ContextMenu) && events.contains(EventKind::FileDrop));
    apply(&mut c, vec![disabled(true)]);
    let batch = c.commit().unwrap();
    assert!(events_of(&batch).unwrap().is_empty());
    apply(&mut c, vec![disabled(false)]);
    let batch = c.commit().unwrap();
    let events = events_of(&batch).unwrap();
    assert!(events.contains(EventKind::ContextMenu) && events.contains(EventKind::FileDrop));
}

#[test]
fn disabled_views_are_disabled_for_screen_readers() {
    let mut c = core();
    view_with_classes(&mut c, 2, "");
    let disabled = |d| Op::SetProp {
        id: 2,
        prop: Prop::Native(NativeProp::Disabled(d)),
    };
    let state_of = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id: 2, props } => {
                Some((props.disabled, props.accessibility.state.disabled))
            }
            _ => None,
        })
    };
    apply(&mut c, vec![disabled(true)]);
    assert_eq!(state_of(&c.commit().unwrap()), Some((true, true)));
    apply(&mut c, vec![disabled(false)]);
    assert_eq!(state_of(&c.commit().unwrap()), Some((false, false)));
    // The app's own state stays when `disabled` is off, and disables
    // nothing itself.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
                disabled: true,
                ..Default::default()
            })),
        }],
    );
    assert_eq!(state_of(&c.commit().unwrap()), Some((false, true)));
}

/// The new accessibility props go with the view's props, and nothing is
/// sent for a view that sets none of them.
#[test]
fn level_and_new_states_go_with_the_view_props() {
    use crate::{AccessibilityCurrent, AccessibilityProp, AccessibilityState};
    let mut c = core();
    view_with_classes(&mut c, 2, "aria-pressed:bg-black");
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewProps { id: 2, .. })),
        "{:?}",
        batch.items
    );
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Accessibility(AccessibilityProp::Level(Some(3))),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
                    current: Some(AccessibilityCurrent::Step),
                    ..AccessibilityState::default()
                })),
            },
        ],
    );
    let batch = c.commit().unwrap();
    let props: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::ViewProps { id: 2, props } => Some(props),
            _ => None,
        })
        .collect();
    assert_eq!(props.len(), 1, "{:?}", batch.items);
    assert_eq!(props[0].accessibility.level, Some(3));
    assert_eq!(
        props[0].accessibility.state.current,
        Some(AccessibilityCurrent::Step)
    );
    // A current item changes no style: nothing restyles.
    assert!(view_style_of(&batch, 2).is_none(), "{:?}", batch.items);
}

#[test]
fn a_view_goes_below_its_next_sibling_in_the_parent_not_an_input_accessory() {
    let mut c = core();
    let view = |id| Op::Create { id, tag: Tag::View };
    let insert = |child, before| Op::Insert {
        parent: ROOT_ID,
        child,
        before,
    };
    apply(
        &mut c,
        vec![
            view(2),
            Op::Create {
                id: 3,
                tag: Tag::InputAccessory,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::NativeId(Some("bar".into())),
            },
            view(4),
            insert(2, None),
            insert(3, None),
            insert(4, None),
        ],
    );
    c.commit().unwrap();
    // Between the first view and the accessory: the accessory is over the
    // keyboard, not among the root's subviews, so the view goes below the
    // one after it.
    apply(&mut c, vec![view(5), insert(5, Some(3))]);
    let batch = c.commit().unwrap();
    let inserts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert { child, before, .. } => Some((*child, *before)),
            _ => None,
        })
        .collect();
    assert_eq!(inserts, vec![(5, Some(4))]);
}

#[test]
fn inputs_report_their_content_size() {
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
    let sizes = |c: &mut Core<FakeEngine>| {
        js_events(c)
            .into_iter()
            .filter(|(id, kind, _)| *id == 2 && *kind == EventKind::ContentSizeChange)
            .count()
    };
    c.commit().unwrap();
    assert_eq!(sizes(&mut c), 1);
    // Typing a long text wraps it: taller.
    c.input_changed(2, &"x".repeat(80), 1);
    c.commit();
    assert_eq!(sizes(&mut c), 1);
    // The same text again: no event.
    c.input_changed(2, &"x".repeat(80), 2);
    c.commit();
    assert_eq!(sizes(&mut c), 0);
}

#[test]
fn a_view_made_where_a_released_one_was_passes_on_only_its_own() {
    // A view setting nothing, made with the key of a released view that set
    // a color: the text put under it takes nothing of the released one's.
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
            style_op(2, &[("color", StyleValue::Str("#ff0000"))]),
            insert(ROOT_ID, 2),
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "a".into(),
            },
            insert(3, 4),
            insert(2, 3),
        ],
    );
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            insert(ROOT_ID, 5),
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 7,
                text: "b".into(),
            },
            insert(6, 7),
            insert(5, 6),
        ],
    );
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id: 6, text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("the text mounted");
    assert_eq!(text.spans[0].style.color, Color(0x0000_00ff));
}

#[test]
fn drawings_moved_under_another_view_paint_with_what_it_passes_on() {
    // A canvas filling with its view's `fill` and an svg drawn in
    // `currentColor`, moved from one view to another: drawn again with the
    // fill and the color the new view passes on, and not again under a view
    // that passes on the same ones (a drawing reads no font).
    use crate::{
        SvgPaint,
        canvas::{CanvasOp, Drawing, Paint, ViewPaint},
    };
    let mut c = core();
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let mut ops = Vec::new();
    for (id, color, size) in [
        (2, "#ff0000", 14.0),
        (3, "#0000ff", 14.0),
        (6, "#0000ff", 30.0),
    ] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            style_op(
                id,
                &[
                    ("color", StyleValue::Str(color)),
                    ("fill", StyleValue::Str(color)),
                    ("fontSize", StyleValue::Number(size)),
                ],
            ),
            insert(ROOT_ID, id),
        ]);
    }
    ops.extend([
        Op::Create {
            id: 4,
            tag: Tag::Canvas,
        },
        Op::Draw {
            id: 4,
            drawing: Arc::new(Drawing {
                ops: vec![CanvasOp::FillStyle(Paint::Color(Color::TRANSPARENT))],
                view_paints: vec![(0, ViewPaint::Fill(SvgPaint::None))],
                ..Default::default()
            }),
        },
        insert(2, 4),
        Op::Create {
            id: 5,
            tag: Tag::Image,
        },
        Op::SetProp {
            id: 5,
            prop: Prop::Source(Some(ImageSource {
                uri: "asset:/icon.svg".into(),
                ..Default::default()
            })),
        },
        Op::SetProp {
            id: 5,
            prop: Prop::Image(ImageProp::SvgCurrentColor(true)),
        },
        insert(2, 5),
    ]);
    apply(&mut c, ops);
    let fill = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Canvas { id: 4, drawing } => Some(drawing.ops[0].clone()),
            _ => None,
        })
    };
    let current = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Image { id: 5, options, .. } => options.current_color,
            _ => None,
        })
    };
    let (red, blue) = (Color(0xff00_00ff), Color(0x0000_ffff));
    let batch = c.commit().unwrap();
    assert_eq!(fill(&batch), Some(CanvasOp::FillStyle(Paint::Color(red))));
    assert_eq!(current(&batch), Some(red));
    apply(&mut c, vec![insert(3, 4), insert(3, 5)]);
    let batch = c.commit().unwrap();
    assert_eq!(fill(&batch), Some(CanvasOp::FillStyle(Paint::Color(blue))));
    assert_eq!(current(&batch), Some(blue));
    apply(&mut c, vec![insert(6, 4), insert(6, 5)]);
    let batch = c.commit().unwrap();
    assert_eq!(fill(&batch), None);
    assert_eq!(current(&batch), None);
}

#[test]
fn views_inside_text_are_attachments() {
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
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(10.0)),
                    ("padding", StyleValue::Number(2.0)),
                ],
            ),
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(5, &[("height", StyleValue::Number(3.0))]),
            insert(4, 5),
            // A span holding an image (inside a span still attaches to the
            // block).
            Op::Create {
                id: 6,
                tag: Tag::Text,
            },
            raw(7, "cd"),
            Op::Create {
                id: 8,
                tag: Tag::Image,
            },
            style_op(
                8,
                &[
                    ("width", StyleValue::Number(12.0)),
                    ("height", StyleValue::Number(12.0)),
                ],
            ),
            insert(6, 7),
            insert(6, 8),
            insert(2, 3),
            insert(2, 4),
            insert(2, 6),
            style_op(2, &[("padding", StyleValue::Number(5.0))]),
            insert(ROOT_ID, 2),
        ],
    );
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text.text, "ab\u{FFFC}cd\u{FFFC}");
    assert_eq!(
        text.attachments,
        vec![
            crate::TextAttachment {
                index: 2,
                width: Points(20.0),
                height: Points(10.0),
            },
            crate::TextAttachment {
                index: 5,
                width: Points(12.0),
                height: Points(12.0),
            },
        ]
    );
    // Their views go inside the text view, on their placeholders.
    let inserts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert {
                parent: 2, child, ..
            } => Some(*child),
            _ => None,
        })
        .collect();
    assert_eq!(inserts, vec![4, 8]);
    assert_eq!(
        frame_of(&batch, 4),
        Some(rect(5.0 + 16.0, 5.0 + 2.0, 20.0, 10.0))
    );
    assert_eq!(frame_of(&batch, 8).map(|f| f.origin.x.0), Some(5.0 + 40.0));
    // The attachment's own subtree is laid out inside it.
    assert_eq!(frame_of(&batch, 5), Some(rect(2.0, 2.0, 16.0, 3.0)));

    // Growing an attachment builds the text again.
    apply(
        &mut c,
        vec![style_op(
            4,
            &[
                ("width", StyleValue::Number(30.0)),
                ("height", StyleValue::Number(10.0)),
            ],
        )],
    );
    let batch = c.commit().unwrap();
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text.attachments[0].width, Points(30.0));
    assert_eq!(frame_of(&batch, 4).map(|f| f.size.width.0), Some(30.0));

    // `verticalAlign` builds the text again: the engine places it.
    let align_of = |c: &mut Core<FakeEngine>, align: &str| {
        apply(
            c,
            vec![style_op(4, &[("verticalAlign", StyleValue::Str(align))])],
        );
        let batch = c.commit()?;
        if !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Text { id: 2, .. }))
        {
            return None;
        }
        let layout = c.nodes[c.key(2).unwrap() as usize].layout.unwrap();
        let cx = c.text_cx(layout);
        Some(cx.alignments.get(cx.text.attachments[0].index))
    };
    assert_eq!(
        align_of(&mut c, "text-top"),
        Some(crate::VerticalAlign::TextTop)
    );
    assert_eq!(
        align_of(&mut c, "middle"),
        Some(crate::VerticalAlign::Middle)
    );
    // Unchanged: nothing to build.
    assert_eq!(align_of(&mut c, "middle"), None);
    assert_eq!(
        align_of(&mut c, "baseline"),
        Some(crate::VerticalAlign::Baseline)
    );
    // A baseline shift stands it on the baseline, raised or lowered by
    // what the core resolves from the font around it (14 pt here).
    let shift_of = |c: &mut Core<FakeEngine>, align: &str| {
        let align = align_of(c, align)?;
        let layout = c.nodes[c.key(2).unwrap() as usize].layout.unwrap();
        let cx = c.text_cx(layout);
        Some((align, cx.alignments.shift(cx.text.attachments[0].index)))
    };
    use crate::VerticalAlign::Baseline;
    assert_eq!(shift_of(&mut c, "super"), Some((Baseline, Points(5.0))));
    assert_eq!(shift_of(&mut c, "sub"), Some((Baseline, Points(-3.0))));
    assert_eq!(shift_of(&mut c, "-2px"), Some((Baseline, Points(-2.0))));
    assert_eq!(align_of(&mut c, "baseline"), Some(Baseline));

    // Taken out of the text: its view leaves the text view.
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 4,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { id: 4 }))
    );
    let text = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text.text, "abcd\u{FFFC}");
    assert_eq!(frame_of(&batch, 8).map(|f| f.origin.x.0), Some(5.0 + 32.0));
}

/// A view whose height was counted again (it once held a deep tree that
/// left) and that then grows a deep tree again, below views of it that
/// still reckon with the tree that left, is refused when it goes too deep:
/// what it holds is counted, not what it was told.
#[test]
fn a_view_counted_again_is_refused_once_it_grows_too_deep() {
    let max = MAX_TREE_DEPTH as u32;
    let mut c = core();
    // View 2 holds 3, which holds a chain nearly as deep as the quota.
    for id in [2, 3] {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
    }
    c.apply(Op::Insert {
        parent: 2,
        child: 3,
        before: None,
    })
    .unwrap();
    chain(&mut c, 3, 1_000..1_000 + max - 100);
    // The chain leaves: 2 and 3 still reckon with it.
    c.apply(Op::Remove {
        parent: 3,
        child: 1_000,
    })
    .unwrap();
    // 2 goes under a chain of 100, where what 2 reckons with does not fit:
    // it is counted again, and fits.
    chain(&mut c, ROOT_ID, 10_000..10_100);
    c.apply(Op::Insert {
        parent: 10_099,
        child: 2,
        before: None,
    })
    .unwrap();
    // 3 grows a chain of 900 there, which fits.
    chain(&mut c, 3, 20_000..20_900);
    // 2, holding 901 levels, cannot go under a chain of 300.
    c.apply(Op::Remove {
        parent: 10_099,
        child: 2,
    })
    .unwrap();
    chain(&mut c, ROOT_ID, 30_000..30_300);
    assert_eq!(
        c.apply(Op::Insert {
            parent: 30_299,
            child: 2,
            before: None,
        }),
        Err(ApplyError::TooDeep(MAX_TREE_DEPTH))
    );
}

/// Views inserted before the last of their siblings (rows before what
/// follows a list) or before the first (a chat's older messages) are
/// placed, in the core's children and in the layout's, by looking at the
/// siblings near the anchor, not at all those before it: four times the
/// views, about four times the work.
#[test]
fn views_inserted_near_an_anchor_are_placed_without_counting_siblings() {
    let before = |anchor: fn(u32) -> NodeId| {
        move |c: &mut Core<FakeEngine>, id: NodeId, i: u32| {
            c.apply(Op::Insert {
                parent: 2,
                child: id,
                before: Some(anchor(i)),
            })
            .unwrap();
        }
    };
    let mut grew = Vec::new();
    for (name, anchor) in [
        ("before the last", (|_| 4) as fn(u32) -> NodeId),
        ("before the first", |i| if i == 0 { 3 } else { 10 + i - 1 }),
    ] {
        let (few, many) = (
            placing_work(400, before(anchor)),
            placing_work(1_600, before(anchor)),
        );
        if many > 5 * few.max(1) {
            grew.push(format!("{name}: {few} for 400 views, {many} for 1,600"));
        }
    }
    assert!(grew.is_empty(), "{grew:#?}");
}

/// Views inserted before an anchor end up where they were put, in the
/// core's children, natively and in the layout.
#[test]
fn views_inserted_before_an_anchor_lay_out_in_order() {
    let mut c = core();
    for id in 2..6 {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        c.apply(Op::SetStyle {
            id,
            style: style(&[("height", StyleValue::Number(10.0))]),
            patch: StylePatch::default(),
        })
        .unwrap();
    }
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    })
    .unwrap();
    // A raw text before the anchor takes no place in the layout.
    c.apply(Op::CreateText {
        id: 9,
        text: "ignored".into(),
    })
    .unwrap();
    for (child, before) in [(3, None), (9, None), (4, None), (5, Some(4))] {
        c.apply(Op::Insert {
            parent: 2,
            child,
            before,
        })
        .unwrap();
    }
    c.commit();
    let y = |c: &Core<FakeEngine>, id| c.measure(id).map(|m| m.frame.origin.y.0);
    assert_eq!(
        [y(&c, 3), y(&c, 5), y(&c, 4)],
        [Some(0.0), Some(10.0), Some(20.0)]
    );
}

#[test]
fn views_nest_to_the_depth_quota_and_no_deeper() {
    on_engine_stack(views_nest_to_the_depth_quota);
}

#[test]
fn a_view_that_held_a_deep_tree_goes_deep_once_it_is_gone() {
    on_engine_stack(a_view_that_held_a_deep_tree);
}

#[test]
fn returning_to_a_small_tree_keeps_legitimate_node_ids_in_range() {
    let mut c = core();
    c.set_max_nodes(8);
    let mut id = 2;
    for _ in 0..3 * crate::id_table::PAGE {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        c.alias(id + 1, id).unwrap();
        c.unalias(id + 1);
        c.apply(Op::Release { id }).unwrap();
        id += 2;
    }
    // Aliases also advance when the underlying host stays mounted.
    for alias in id..id + 2 * crate::id_table::PAGE as NodeId {
        c.alias(alias, ROOT_ID).unwrap();
        c.unalias(alias);
    }
    assert_eq!(c.slots.pages(), 1);
    assert_eq!(c.slots.len(), 1);
}

#[test]
fn returning_to_a_small_tree_keeps_folded_text_ids_in_range() {
    let mut c = core();
    c.set_max_nodes(8);
    for id in 2..3 * crate::id_table::PAGE as NodeId {
        c.apply(Op::CreateText {
            id,
            text: "row".into(),
        })
        .unwrap();
        c.apply(Op::Release { id }).unwrap();
    }
    assert!(c.runs.is_empty());
    assert_eq!(c.slots.pages(), 1);
}

/// A row (2) holding a field (3) whose absolutely placed menu (4) hangs
/// below it, inside a card (5): row and card get the menu's area, the
/// field does not reach out of the card, a clipping card stops it.
#[test]
fn overflowing_children_mount_their_area() {
    let mut c = core();
    let create = |id| Op::Create { id, tag: Tag::View };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![
            create(5),
            create(2),
            create(4),
            style_op(5, &[("padding", StyleValue::Number(10.0))]),
            style_op(2, &[("height", StyleValue::Number(40.0))]),
            style_op(
                4,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("top", StyleValue::Number(40.0)),
                    ("left", StyleValue::Number(0.0)),
                    ("width", StyleValue::Number(100.0)),
                    ("height", StyleValue::Number(120.0)),
                ],
            ),
            insert(2, 4),
            insert(5, 2),
            insert(ROOT_ID, 5),
        ],
    );
    let batch = c.commit().unwrap();
    // The row is 300 wide (the card's padding), 40 tall: the menu reaches
    // 120 below it.
    assert_eq!(
        overflow(&batch, 2),
        Some(Some(rect(0.0, 0.0, 300.0, 160.0)))
    );
    // In the card (60 tall: 40 + padding) at (10, 10): down to 170.
    assert_eq!(
        overflow(&batch, 5),
        Some(Some(rect(0.0, 0.0, 320.0, 170.0)))
    );
    // Leaves have nothing to report, and nothing is sent again unchanged.
    assert_eq!(overflow(&batch, 4), None);
    c.apply(style_op(2, &[("height", StyleValue::Number(40.0))]))
        .unwrap();
    if let Some(batch) = c.commit() {
        assert_eq!(overflow(&batch, 2), None);
    }
    // A clipping card has no area (what is outside is not drawn), and the
    // menu inside the row now fits: the row's area goes away.
    c.apply(style_op(
        5,
        &[
            ("padding", StyleValue::Number(10.0)),
            ("overflow", StyleValue::Str("hidden")),
        ],
    ))
    .unwrap();
    c.apply(style_op(2, &[("height", StyleValue::Number(200.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(overflow(&batch, 5), Some(None));
    assert_eq!(overflow(&batch, 2), Some(None));
}

/// A row (2) as tall as its 24pt button (4), whose hit slop of 10 reaches
/// out of the row, in a card (5) with padding 20: the row's area takes in
/// the slop, so a touch above the row, in the slop, reaches the button;
/// the card holds it inside, and a clipping row keeps it.
#[test]
fn hit_slop_outside_the_parent_reaches_the_child() {
    use crate::{geometry::size, input::hit_area};
    let mut c = core();
    let create = |id| Op::Create { id, tag: Tag::View };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let slop = |value: f32| Op::SetProp {
        id: 4,
        prop: Prop::HitSlop(EdgeInsets::all(Points(value))),
    };
    apply(
        &mut c,
        vec![
            create(5),
            create(2),
            create(4),
            style_op(5, &[("padding", StyleValue::Number(20.0))]),
            style_op(
                2,
                &[
                    ("flexDirection", StyleValue::Str("row")),
                    ("height", StyleValue::Number(24.0)),
                ],
            ),
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(24.0)),
                    ("height", StyleValue::Number(24.0)),
                ],
            ),
            slop(10.0),
            insert(2, 4),
            insert(5, 2),
            insert(ROOT_ID, 5),
        ],
    );
    let batch = c.commit().unwrap();
    // The row is 280 wide (the card's padding): the button's slop reaches
    // 10 above, left of and below it.
    let row = rect(-10.0, -10.0, 290.0, 44.0);
    assert_eq!(overflow(&batch, 2), Some(Some(row)));
    // At (20, 20) in the card, the slop stays inside it.
    assert_eq!(overflow(&batch, 5), None);
    let (row_size, button_size) = (
        size(Points(280.0), Points(24.0)),
        size(Points(24.0), Points(24.0)),
    );
    let none = EdgeInsets::default();
    let ten = EdgeInsets::all(Points(10.0));
    // 5pt above the row, over the button: the row looks into its children,
    // and the button is hit in its slop.
    let at = point(Points(12.0), Points(-5.0));
    assert!(hit_area(at, row_size, none, Some(row), false, true).children);
    let button = hit_area(at, button_size, ten, None, false, true);
    assert!(!button.inside && button.in_slop);
    // Past the slop, nothing is looked into.
    let past = point(Points(12.0), Points(-12.0));
    assert!(!hit_area(past, row_size, none, Some(row), false, true).children);

    // The slop going away takes the area with it, without a new layout.
    c.apply(slop(0.0)).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(overflow(&batch, 2), Some(None));
    // Coming back, it reaches through the card too when it is larger
    // than the card's padding.
    c.apply(slop(30.0)).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        overflow(&batch, 2),
        Some(Some(rect(-30.0, -30.0, 310.0, 84.0)))
    );
    assert_eq!(
        overflow(&batch, 5),
        Some(Some(rect(-10.0, -10.0, 330.0, 84.0)))
    );

    // A row that clips its overflow has no area: a touch outside it is
    // not looked into, as what is outside does not show.
    c.apply(style_op(
        2,
        &[
            ("flexDirection", StyleValue::Str("row")),
            ("height", StyleValue::Number(24.0)),
            ("overflow", StyleValue::Str("hidden")),
        ],
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(overflow(&batch, 2), Some(None));
    assert_eq!(overflow(&batch, 5), Some(None));
    assert!(!hit_area(at, row_size, none, None, true, true).children);
}

/// A view that loses its only, absolutely placed child lays out again:
/// taffy keeps the children it hoisted out of flow while the view has no
/// children to lay out, so the freed child must not stay listed there.
#[test]
fn a_view_that_loses_its_absolute_child_lays_out() {
    let mut c = core();
    for (id, absolute) in [(2, false), (4, true), (6, false)] {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        let mut props = vec![("height", StyleValue::Number(20.0))];
        if absolute {
            props.push(("position", StyleValue::Str("absolute")));
        }
        c.apply(style_op(id, &props)).unwrap();
    }
    for (parent, child) in [(2, 4), (ROOT_ID, 2), (ROOT_ID, 6)] {
        c.apply(Op::Insert {
            parent,
            child,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    c.apply(Op::Release { id: 4 }).unwrap();
    // A new node takes the freed one's slot.
    c.apply(Op::Create {
        id: 8,
        tag: Tag::View,
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: 6,
        child: 8,
        before: None,
    })
    .unwrap();
    c.apply(style_op(2, &[("height", StyleValue::Number(30.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Frame { id: 6, frame, .. } if frame.origin.y.0 == 30.0
    )));
}

/// An absolutely placed view leaving a block that is not laid out again (in
/// a `display: none` subtree, which taffy hides without renewing the
/// blocks' lists of the out-of-flow boxes they placed) lays out: the freed
/// view must not stay listed there. Its sibling stays and keeps the block
/// from being childless.
#[test]
fn an_absolute_view_leaving_a_hidden_block_lays_out() {
    let mut c = core();
    // 2 (hidden later) > 4 (relative: the block) > 6 (absolute), 8.
    for (id, absolute) in [(2, false), (4, false), (6, true), (8, false)] {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        let mut props = vec![("height", StyleValue::Number(20.0))];
        if absolute {
            props.push(("position", StyleValue::Str("absolute")));
        }
        if id == 4 {
            props.push(("position", StyleValue::Str("relative")));
        }
        c.apply(style_op(id, &props)).unwrap();
    }
    for (parent, child) in [(4, 6), (4, 8), (2, 4), (ROOT_ID, 2)] {
        c.apply(Op::Insert {
            parent,
            child,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    c.apply(style_op(
        2,
        &[
            ("height", StyleValue::Number(20.0)),
            ("display", StyleValue::Str("none")),
        ],
    ))
    .unwrap();
    c.commit().unwrap();
    // Out while hidden, and a new view takes the freed one's slot.
    c.apply(Op::Release { id: 6 }).unwrap();
    c.apply(Op::Create {
        id: 10,
        tag: Tag::View,
    })
    .unwrap();
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 10,
        before: None,
    })
    .unwrap();
    c.commit().unwrap();
    // Shown again: the block lays its children out.
    c.apply(style_op(2, &[("height", StyleValue::Number(30.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Frame { id: 10, frame, .. } if frame.origin.y.0 == 30.0
    )));
}

/// As above, with the block absolutely placed itself: its fresh layout node
/// must not leave its old one listed by the block that placed it.
#[test]
fn an_absolute_view_leaving_a_hidden_absolute_block_lays_out() {
    let mut c = core();
    // 2 (hidden later) > 4 (absolute: the block) > 6 (absolute), 8.
    for (id, absolute) in [(2, false), (4, true), (6, true), (8, false)] {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        let mut props = vec![("height", StyleValue::Number(20.0))];
        if absolute {
            props.push(("position", StyleValue::Str("absolute")));
        }
        c.apply(style_op(id, &props)).unwrap();
    }
    for (parent, child) in [(4, 6), (4, 8), (2, 4), (ROOT_ID, 2)] {
        c.apply(Op::Insert {
            parent,
            child,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    c.apply(style_op(
        2,
        &[
            ("height", StyleValue::Number(20.0)),
            ("display", StyleValue::Str("none")),
        ],
    ))
    .unwrap();
    c.commit().unwrap();
    // Out while hidden, and new views take the freed ones' slots.
    c.apply(Op::Release { id: 6 }).unwrap();
    for id in [10, 12] {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        c.apply(Op::Insert {
            parent: ROOT_ID,
            child: id,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    // Shown again: the blocks lay their children out.
    c.apply(style_op(2, &[("height", StyleValue::Number(30.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Frame { id: 10, frame, .. } if frame.origin.y.0 == 30.0
    )));
}

/// `measure` gives the frame in the parent and the position in the root
/// view, minus the offsets of the scroll views around.
#[test]
fn measures_in_root_coordinates() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Scroll,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                2,
                &[
                    ("marginTop", StyleValue::Number(50.0)),
                    ("height", StyleValue::Number(300.0)),
                ],
            ),
            style_op(
                4,
                &[
                    ("padding", StyleValue::Number(20.0)),
                    ("height", StyleValue::Number(1000.0)),
                ],
            ),
            style_op(
                6,
                &[
                    ("marginTop", StyleValue::Number(500.0)),
                    ("height", StyleValue::Number(30.0)),
                ],
            ),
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
    c.commit().unwrap();
    let m = c.measure(6).unwrap();
    assert_eq!(m.frame, rect(20.0, 520.0, 280.0, 30.0));
    assert_eq!(m.page, point(px(20.0), px(570.0)));
    c.set_scroll_offset(2, point(px(0.0), px(400.0)), u32::MAX);
    let m = c.measure(6).unwrap();
    assert_eq!(m.page, point(px(20.0), px(170.0)));
    // Detached or unknown: nothing to measure.
    c.apply(Op::Remove {
        parent: 4,
        child: 6,
    })
    .unwrap();
    c.commit();
    assert_eq!(c.measure(6), None);
    assert_eq!(c.measure(1000), None);
}

/// A pointer passed on into an element (`ElementRef::hover_at`) hovers
/// the views under it in a subtree that takes no pointer itself: their
/// `hover:` and `group-hover:` classes apply, the views that listen hear
/// the mouse enter, move and leave, and its leaving undoes it.
#[test]
fn hovers_passed_on_reach_the_views_under_the_pointer() {
    use crate::props::PointerEvents;
    let mut c = core();
    let listen = |id, event| Op::Listen {
        id,
        event,
        enabled: true,
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let create = |id| Op::Create { id, tag: Tag::View };
    let size = |id, w: f32, h: f32, more: &[(&'static str, StyleValue)]| {
        let mut style = vec![
            ("width", StyleValue::Number(w)),
            ("height", StyleValue::Number(h)),
        ];
        style.extend_from_slice(more);
        style_op(id, &style)
    };
    apply(
        &mut c,
        vec![
            create(2),
            create(4),
            create(6),
            create(8),
            style_op(
                2,
                &[
                    ("marginTop", StyleValue::Number(40.0)),
                    ("height", StyleValue::Number(100.0)),
                ],
            ),
            Op::SetProp {
                id: 2,
                prop: Prop::PointerEvents(PointerEvents::None),
            },
            size(4, 200.0, 50.0, &[("flexDirection", StyleValue::Str("row"))]),
            class_op(4, "group"),
            size(6, 20.0, 20.0, &[("marginLeft", StyleValue::Number(50.0))]),
            class_op(6, "hover:opacity-50 cursor-pointer"),
            listen(6, EventKind::MouseEnter),
            listen(6, EventKind::MouseLeave),
            listen(6, EventKind::MouseMove),
            size(8, 20.0, 20.0, &[]),
            class_op(8, "group-hover:opacity-25"),
            insert(4, 6),
            insert(4, 8),
            insert(2, 4),
            insert(ROOT_ID, 2),
        ],
    );
    c.commit().unwrap();
    js_events(&mut c);
    let mouse = |x: f32, y: f32| crate::MouseEvent {
        page_position: point(px(x), px(y)),
        ..Default::default()
    };
    let mouse_events = |c: &mut Core<FakeEngine>| -> Vec<(NodeId, EventKind, Point<Points>)> {
        js_events(c)
            .into_iter()
            .filter_map(|(id, kind, payload)| match payload {
                EventPayload::Mouse(m) => Some((id, kind, m.position)),
                _ => None,
            })
            .collect()
    };
    let opacity = |batch: &MountBatch, id| view_style_of(batch, id).map(|s| s.opacity);

    // Passes a pointer on and answers the cursor under it (#4971).
    let hover = |c: &mut Core<FakeEngine>, m: Option<crate::MouseEvent>| {
        let (answer, slot) = crate::element::Answer::<crate::Cursor>::new();
        c.components.hovers.push((2, m, slot.clone()));
        (answer, slot)
    };
    let cursor = |slot: &std::rc::Rc<
        std::cell::RefCell<crate::element::task::Output<crate::Cursor>>,
    >| { slot.borrow_mut().value.take() };

    // Over 6 (at 50..70 in 4, which is at 40 in the root).
    let (_a, over) = hover(&mut c, Some(mouse(55.0, 45.0)));
    let batch = c.commit().unwrap();
    assert_eq!(
        cursor(&over),
        Some(crate::Cursor::Pointer),
        "6's own cursor"
    );
    assert_eq!(opacity(&batch, 6), Some(0.5), "hover:");
    assert_eq!(opacity(&batch, 8), Some(0.25), "group-hover:");
    assert_eq!(
        mouse_events(&mut c),
        vec![
            (6, EventKind::MouseEnter, point(px(5.0), px(5.0))),
            (6, EventKind::MouseMove, point(px(5.0), px(5.0))),
        ]
    );

    // A move inside 6 only moves.
    let (_a, _s) = hover(&mut c, Some(mouse(56.0, 46.0)));
    c.commit();
    assert_eq!(
        mouse_events(&mut c),
        vec![(6, EventKind::MouseMove, point(px(6.0), px(6.0)))]
    );

    // Off 6, still in the group: 6 is left, the group stays hovered.
    let (_a, off) = hover(&mut c, Some(mouse(150.0, 45.0)));
    let batch = c.commit().unwrap();
    assert_eq!(cursor(&off), Some(crate::Cursor::Auto), "none set there");
    assert_eq!(opacity(&batch, 6), Some(1.0));
    assert_eq!(opacity(&batch, 8), None, "unchanged");
    assert_eq!(
        mouse_events(&mut c),
        vec![(6, EventKind::MouseLeave, point(px(100.0), px(5.0)))]
    );

    // The pointer leaves.
    let (_a, gone) = hover(&mut c, None);
    let batch = c.commit().unwrap();
    assert_eq!(cursor(&gone), Some(crate::Cursor::Auto));
    assert_eq!(opacity(&batch, 8), Some(1.0));
    assert!(mouse_events(&mut c).is_empty());
    assert!(c.passed_hovers.is_empty());
}

/// `reveal` becomes a `ScrollTo` of the scroll view around, placed
/// as its alignment says, and nothing when the view is where it would go.
#[test]
fn reveals_a_view() {
    let mut c = scroll_around_view(500.0, 30.0);
    let scroll = |c: &mut Core<FakeEngine>, vertical| {
        c.apply(Op::Command {
            id: 6,
            command: Command::Reveal(crate::RevealOptions {
                vertical,
                animated: false,
                ..Default::default()
            }),
        })
        .unwrap();
        c.commit().and_then(|batch| {
            batch.items.iter().find_map(|item| match item {
                MountItem::Command {
                    id: 2,
                    command: Command::ScrollTo { y, animated, .. },
                } => {
                    assert!(!animated);
                    Some(y.0)
                }
                MountItem::Command { command, .. } => {
                    panic!("only the scroll view scrolls: {command:?}")
                }
                _ => None,
            })
        })
    };
    use crate::ScrollAlignment::*;
    assert_eq!(scroll(&mut c, Start), Some(520.0));
    c.set_scroll_offset(2, point(px(0.0), px(520.0)), u32::MAX);
    assert_eq!(scroll(&mut c, Nearest), None);
    assert_eq!(scroll(&mut c, Center), Some(385.0));
    assert_eq!(scroll(&mut c, End), Some(250.0));
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    assert_eq!(scroll(&mut c, Nearest), Some(250.0));
}

/// With content insets, a view already in view stays put, at the offsets
/// the insets add past either end.
#[test]
fn reveal_keeps_still_within_content_insets() {
    let inset = |c: &mut Core<FakeEngine>, insets: EdgeInsets| {
        c.apply(Op::SetProp {
            id: 2,
            prop: Prop::Scroll(crate::ops::ScrollProp::ContentInset(insets)),
        })
        .unwrap();
        c.commit().unwrap();
    };
    let mut c = scroll_around_view(0.0, 30.0);
    inset(
        &mut c,
        EdgeInsets {
            top: px(50.0),
            ..EdgeInsets::default()
        },
    );
    c.set_scroll_offset(2, point(px(0.0), px(-50.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), Vec::<f32>::new());

    let mut c = scroll_around_view(900.0, 60.0);
    inset(
        &mut c,
        EdgeInsets {
            bottom: px(100.0),
            ..EdgeInsets::default()
        },
    );
    c.set_scroll_offset(2, point(px(0.0), px(800.0)), u32::MAX);
    c.apply(nearest_into_view()).unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), Vec::<f32>::new());
    // As far as the bottom inset lets the platform scroll.
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    c.apply(Op::Command {
        id: 6,
        command: Command::Reveal(crate::RevealOptions {
            vertical: crate::ScrollAlignment::Start,
            animated: false,
            ..Default::default()
        }),
    })
    .unwrap();
    assert_eq!(scrolls_of_scroll_view(&mut c), vec![800.0]);
}

/// `focusable={false}` reaches the platform in the view's props.
#[test]
fn focusable_is_a_view_prop() {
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
                prop: Prop::Focusable(Some(false)),
            },
            Op::Insert {
                parent: crate::ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(
        |i| matches!(i, MountItem::ViewProps { id: 2, props } if props.focusable == Some(false))
    ));
    // Cleared (JS's `undefined`): the default, sent again.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Focusable(None),
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch.items.iter().any(
            |i| matches!(i, MountItem::ViewProps { id: 2, props } if props.focusable.is_none())
        )
    );
}

/// The keyboard focus's stops, decided from what is mounted: views that
/// take presses, unless `focusable={false}`, and any view that is
/// `focusable={true}`, without taking presses (a chart in a pressable
/// card); never a disabled one. Tab goes through them in tree order.
#[test]
fn focusable_views_are_stops_without_taking_presses() {
    let mut c = core();
    let view = |id: NodeId, parent: NodeId| {
        [
            Op::Create { id, tag: Tag::View },
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ]
    };
    let listen = |id: NodeId, event: EventKind| Op::Listen {
        id,
        event,
        enabled: true,
    };
    let focusable = |id: NodeId, on: bool| Op::SetProp {
        id,
        prop: Prop::Focusable(Some(on)),
    };
    let (card, chart, plain, backdrop, button, off) = (2, 4, 6, 8, 10, 12);
    let mut ops = Vec::new();
    ops.extend(view(card, crate::ROOT_ID));
    ops.push(listen(card, EventKind::Press));
    ops.extend(view(chart, card));
    ops.push(focusable(chart, true));
    ops.push(listen(chart, EventKind::Focus));
    ops.push(listen(chart, EventKind::Blur));
    ops.extend(view(plain, crate::ROOT_ID));
    ops.extend(view(backdrop, crate::ROOT_ID));
    ops.push(listen(backdrop, EventKind::Press));
    ops.push(focusable(backdrop, false));
    ops.extend(view(button, crate::ROOT_ID));
    ops.push(listen(button, EventKind::Press));
    ops.extend(view(off, crate::ROOT_ID));
    ops.push(focusable(off, true));
    ops.push(Op::SetProp {
        id: off,
        prop: Prop::Native(NativeProp::Disabled(true)),
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let props = |id: NodeId| {
        batch
            .items
            .iter()
            .rev()
            .find_map(|i| match i {
                MountItem::ViewProps { id: i, props } if *i == id => Some(props.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let events = |id: NodeId| {
        batch
            .items
            .iter()
            .rev()
            .find_map(|i| match i {
                MountItem::Events { id: i, events } if *i == id => Some(*events),
                _ => None,
            })
            .unwrap_or_default()
    };
    // Focusable takes no presses: the card around it keeps them.
    assert!(!events(chart).contains(EventKind::Press));
    assert!(events(chart).contains(EventKind::Focus));
    let order = [card, chart, plain, backdrop, button, off];
    let stops: Vec<NodeId> = order
        .into_iter()
        .filter(|&id| props(id).focus_stop(events(id).contains(EventKind::Press)))
        .collect();
    assert_eq!(stops, [card, chart, button]);
    // Tab from nowhere, then on and around.
    let mut at = None;
    let mut visited = Vec::new();
    for _ in 0..4 {
        at = crate::input::tab_stop(at, stops.len(), false, true);
        visited.push(stops[at.unwrap()]);
    }
    assert_eq!(visited, [card, chart, button, card]);
    // Unset again: the chart takes no presses, so it is no stop.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: chart,
            prop: Prop::Focusable(None),
        }],
    );
    let batch = c.commit().unwrap();
    let props = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } if *id == chart => Some(props.clone()),
            _ => None,
        })
        .expect("the chart's props, sent again");
    assert!(!props.focus_stop(false));
    assert!(props.focus_stop(true));
}

#[test]
fn mouse_moves_reach_rust_listeners_with_their_positions_modifiers_and_buttons() {
    use crate::prelude::*;
    #[component]
    fn Crosshair() -> impl IntoElement {
        let at = signal(String::new());
        view()
            .on_mouse_move(move |e: &MouseEvent| {
                at.set(format!(
                    "{} {} {} {} {} {:?}",
                    e.position.x.0,
                    e.position.y.0,
                    e.page_position.x.0,
                    e.page_position.y.0,
                    e.modifiers.shift,
                    e.pressed_button
                ))
            })
            .child(text(move || at.get()))
    }
    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Crosshair>());
    let batch = c.commit().unwrap();
    let host = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::MouseMove) => Some(*id),
            _ => None,
        })
        .expect("the listening view mounts MouseMove in its event mask");
    let event = crate::MouseEvent::new(
        point(px(4.0), px(5.0)),
        point(px(14.0), px(25.0)),
        crate::keymap::Modifiers {
            shift: true,
            ..Default::default()
        },
        Some(crate::MouseButton::Left),
    );
    assert!(c.component_event(host, EventKind::MouseMove, &EventPayload::Mouse(event)));
    let delivered = c.commit().unwrap();
    assert!(delivered.items.iter().any(|item| matches!(item,
        MountItem::Text { text, .. } if text.text == "4 5 14 25 true Some(Left)")));
    // One sent without a payload (an embedder's, a script's) still reaches
    // the listener, at no known position.
    assert!(c.component_event(host, EventKind::MouseMove, &EventPayload::None));
    let delivered = c.commit().unwrap();
    assert!(delivered.items.iter().any(|item| matches!(item,
        MountItem::Text { text, .. } if text.text == "0 0 0 0 false None")));
}

#[test]
fn retained_views_clear_omitted_capture_rules() {
    use crate::prelude::*;

    #[component]
    fn Configured() -> impl IntoElement {
        let configured = signal(true);
        view()
            .on_press(move || configured.set(false))
            .child(dynamic(move || {
                view()
                    .key("pad")
                    .when(configured.get(), |view| view.capture_keys(KeyCapture::All))
            }))
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Configured>());
    let initial = c.commit().unwrap();
    let trigger = initial
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    let pad = initial
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props } if props.key_capture == KeyCapture::All => Some(*id),
            _ => None,
        })
        .unwrap();
    c.component_event(trigger, EventKind::Press, &EventPayload::None);
    let changed = c.commit().unwrap();
    assert!(!changed.items.iter().any(|item| matches!(item,
        MountItem::Delete { id } if *id == pad
    )));
    let cleared = changed
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props } if *id == pad => Some(props),
            _ => None,
        })
        .expect("omitted props must clear the retained native view");
    assert_eq!(cleared.key_capture, KeyCapture::None);
}

#[test]
fn an_off_tree_hint_sharing_an_anchor_takes_no_hover() {
    let clock = crate::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let mut c = toolbar_core(&[10]);
    for id in [20, 30] {
        apply(
            &mut c,
            vec![
                Op::Create {
                    id,
                    tag: Tag::Overlay,
                },
                overlay_prop(
                    id,
                    crate::OverlayProp::Hint(Some(std::time::Duration::from_millis(500))),
                ),
                overlay_prop(
                    id,
                    crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(10)),
                ),
                Op::Listen {
                    id,
                    event: EventKind::Show,
                    enabled: true,
                },
                Op::Listen {
                    id,
                    event: EventKind::Dismiss,
                    enabled: true,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    c.commit();
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 30,
        }],
    );
    c.commit();
    assert!(c.overlay(c.key(20).unwrap()).is_some_and(|s| s.in_view));
    assert!(c.overlay(c.key(30).unwrap()).is_some_and(|s| !s.in_view));
    js_events(&mut c);

    let mouse = EventPayload::Mouse(crate::MouseEvent::default());
    c.component_event(10, EventKind::MouseEnter, &mouse);
    clock.advance_to(crate::time::now() + std::time::Duration::from_millis(500));
    c.run_component_tasks();
    c.commit();
    let events = js_events(&mut c);
    assert!(
        events
            .iter()
            .any(|(id, kind, _)| *id == 20 && *kind == EventKind::Show),
        "the hint in the view shows: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(id, kind, _)| *id == 30 && matches!(kind, EventKind::Show | EventKind::Dismiss)),
        "the off-tree hint takes no hover: {events:?}"
    );

    c.component_event(10, EventKind::MouseLeave, &mouse);
    c.commit();
    let events = js_events(&mut c);
    assert!(
        events
            .iter()
            .any(|(id, kind, _)| *id == 20 && *kind == EventKind::Dismiss),
        "the hint in the view hides: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(id, kind, _)| *id == 30 && matches!(kind, EventKind::Show | EventKind::Dismiss)),
        "the off-tree hint reports nothing: {events:?}"
    );
}

#[test]
fn an_off_tree_hint_sharing_an_anchor_takes_no_keyboard_focus() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    for os in [crate::platform::Os::Windows, crate::platform::Os::Linux] {
        let mut c = core_on(os);
        add(&mut c, 8, Tag::View, ROOT_ID, &[]);
        add(&mut c, 10, Tag::View, ROOT_ID, &[]);
        for id in [20, 30] {
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id,
                        tag: Tag::Overlay,
                    },
                    overlay_prop(
                        id,
                        crate::OverlayProp::Hint(Some(std::time::Duration::from_millis(500))),
                    ),
                    overlay_prop(
                        id,
                        crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(10)),
                    ),
                    Op::Listen {
                        id,
                        event: EventKind::Show,
                        enabled: true,
                    },
                    Op::Listen {
                        id,
                        event: EventKind::Dismiss,
                        enabled: true,
                    },
                    Op::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                ],
            );
        }
        c.commit();
        apply(
            &mut c,
            vec![Op::Remove {
                parent: ROOT_ID,
                child: 30,
            }],
        );
        c.commit();
        js_events(&mut c);

        c.set_input_modality(InputModality::Keyboard);
        c.set_states(10, FOCUSED);
        c.commit();
        let events = js_events(&mut c);
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 20 && *kind == EventKind::Show),
            "{os:?}: the hint in the view shows: {events:?}"
        );
        assert!(
            !events.iter().any(|(id, ..)| *id == 30),
            "{os:?}: the off-tree hint takes no focus: {events:?}"
        );

        c.set_states(8, FOCUSED);
        c.set_states(10, 0);
        c.commit();
        let events = js_events(&mut c);
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 20 && *kind == EventKind::Dismiss),
            "{os:?}: the hint in the view hides: {events:?}"
        );
        assert!(
            !events.iter().any(|(id, ..)| *id == 30),
            "{os:?}: the off-tree hint reports nothing: {events:?}"
        );
    }
}

#[test]
fn fixed_views_are_laid_out_in_their_root_view() {
    let mut c = core();
    // A padded box below another; a `fixed` bar inside it.
    view_with_classes(&mut c, 2, "h-[100px]");
    view_with_classes(&mut c, 3, "p-[20px] h-[200px]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "fixed inset-x-0 bottom-0 h-[40px]"),
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            class_op(5, "h-[10px]"),
            Op::Insert {
                parent: 3,
                child: 5,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // Against the surface (320 x 480), in the root view's native view,
    // out of its parent's layout (5 is the first in flow).
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 440.0, 320.0, 40.0)));
    let ins = inserts(&batch);
    assert!(ins.contains(&(ROOT_ID, 4, None)), "{ins:?}");
    assert!(!ins.iter().any(|&(p, c, _)| p == 3 && c == 4), "{ins:?}");
    assert_eq!(frame_of(&batch, 5), Some(rect(20.0, 20.0, 280.0, 10.0)));
    // No longer fixed: back in its parent, laid out there.
    c.apply(class_op(4, "absolute inset-x-0 bottom-0 h-[40px]"))
        .unwrap();
    let batch = c.commit().unwrap();
    let ins = inserts(&batch);
    assert!(ins.contains(&(3, 4, Some(5))), "{ins:?}");
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 160.0, 320.0, 40.0)));
    // And fixed again.
    c.apply(class_op(4, "fixed inset-x-0 bottom-0 h-[40px]"))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(inserts(&batch).contains(&(ROOT_ID, 4, None)));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 440.0, 320.0, 40.0)));
}

#[test]
fn fixing_a_view_in_a_scroll_view_unculls_its_subtree() {
    let mut c = core();
    // Scroll view (2) -> wrapper (3) -> toolbar (4) with an existing item (5),
    // plus a tall spacer (6) and an off-screen descendant (7) that starts culled.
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
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-[1200px]"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "flex-row h-[40px]"),
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            class_op(5, "w-[40px] h-[40px]"),
            Op::Insert {
                parent: 4,
                child: 5,
                before: None,
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            class_op(6, "h-[1000px]"),
            Op::Insert {
                parent: 3,
                child: 6,
                before: None,
            },
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            class_op(7, "h-[40px]"),
            Op::Insert {
                parent: 3,
                child: 7,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&3));
    assert!(created_in(&batch).contains(&4));
    assert!(created_in(&batch).contains(&5));
    assert!(!created_in(&batch).contains(&7));

    // In the same commit: promote wrapper (3) to `position: fixed` and insert a
    // new child (8) into toolbar (4). Before `sync_fixed()` runs, `insert` sees
    // the outer scroll view as the culling scope and holds back (8); once (3)
    // becomes fixed (`is_layout_root()`), the outer scroll view skips it.
    apply(
        &mut c,
        vec![
            class_op(3, "fixed inset-0"),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            class_op(8, "w-[60px] h-[40px]"),
            Op::Insert {
                parent: 4,
                child: 8,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let created = created_in(&batch);
    assert!(
        created.contains(&8),
        "newly inserted child must be created: {created:?}"
    );
    assert!(
        created.contains(&7),
        "previously culled descendant must be created: {created:?}"
    );
    let ins = inserts(&batch);
    assert!(ins.contains(&(ROOT_ID, 3, None)), "{ins:?}");
    assert!(ins.contains(&(4, 8, None)), "{ins:?}");
    assert!(ins.contains(&(3, 7, None)), "{ins:?}");
    assert_eq!(frame_of(&batch, 8), Some(rect(40.0, 0.0, 60.0, 40.0)));
}

#[test]
fn perspective_gives_children_depth_from_the_center() {
    use crate::transform::TransformKind as T;
    let mut c = core();
    view_with_classes(&mut c, 2, "perspective-[400px] w-[200px] h-[200px]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "size-[100px] rotate-y-45"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "size-[100px] rotate-12"),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let steps = |batch: &MountBatch, id| {
        view_style_of(batch, id).map(|v| {
            v.transform
                .ops()
                .iter()
                .map(|op| (op.kind, op.value))
                .collect::<Vec<_>>()
        })
    };
    // 3's center is 50 left of and 50 above the parent's: the perspective
    // is seen from the parent's center, before 3's own rotation.
    assert_eq!(
        steps(&batch, 3).unwrap(),
        [
            (T::TranslateX, 50.0),
            (T::TranslateY, 50.0),
            (T::Perspective, 400.0),
            (T::TranslateX, -50.0),
            (T::TranslateY, -50.0),
            (T::RotateY, 45.0),
        ]
    );
    // A view that stays in its plane is as it was.
    assert_eq!(steps(&batch, 4).unwrap(), [(T::Rotate, 12.0)]);
    // The parent's own transform does not get it.
    assert_eq!(
        view_style_of(&batch, 2).map(|v| v.transform.ops().len()),
        None
    );
    // Without it, the children's own transforms.
    c.apply(class_op(2, "w-[200px] h-[200px]")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(steps(&batch, 3).unwrap(), [(T::RotateY, 45.0)]);
}

#[test]
fn static_views_ignore_their_insets() {
    let mut c = core();
    view_with_classes(&mut c, 2, "relative top-4 left-2 size-[10px] static");
    view_with_classes(&mut c, 3, "static top-4 size-[10px]");
    view_with_classes(&mut c, 4, "static md:relative top-4 size-[10px]");
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 10.0, 10.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(0.0, 10.0, 10.0, 10.0)));
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 20.0, 10.0, 10.0)));
    c.set_viewport(size_pt(800.0, 480.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4), Some(rect(0.0, 36.0, 10.0, 10.0)));
}

#[test]
fn content_height_uses_committed_in_flow_geometry_when_overlays_open_and_close() {
    use StyleValue::{Number, Str};

    let mut c = core();
    assert_eq!(c.content_height(), None);
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(100.0))]);
    add(&mut c, 4, Tag::View, 2, &[("padding", Number(5.0))]);
    c.commit().unwrap();
    assert_eq!(c.content_height(), Some(Points(100.0)));

    // The overlay is mounted under the surface root, not its logical parent.
    add(
        &mut c,
        6,
        Tag::Overlay,
        4,
        &[("left", Number(10.0)), ("top", Number(300.0))],
    );
    add(
        &mut c,
        8,
        Tag::View,
        6,
        &[("width", Number(50.0)), ("height", Number(20.0))],
    );
    // Out-of-flow views directly in the logical root do not size it either.
    for (id, position) in [(10, "absolute"), (12, "fixed")] {
        add(
            &mut c,
            id,
            Tag::View,
            ROOT_ID,
            &[
                ("position", Str(position)),
                ("top", Number(400.0)),
                ("height", Number(20.0)),
            ],
        );
    }
    // A top-level modal is a separate layout root even without out-of-flow styling.
    add(&mut c, 14, Tag::Modal, ROOT_ID, &[]);
    c.set_root_size(14, size_pt(200.0, 300.0), EdgeInsets::default());
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6), Some(rect(10.0, 300.0, 50.0, 20.0)));
    assert_eq!(frame_of(&batch, 14), Some(rect(0.0, 0.0, 200.0, 300.0)));
    assert_eq!(c.content_height(), Some(Points(100.0)));
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 4,
            child: 6,
        }],
    );
    c.commit().unwrap();
    assert_eq!(c.content_height(), Some(Points(100.0)));

    apply(&mut c, vec![style_op(2, &[("height", Number(160.0))])]);
    c.commit().unwrap();
    assert_eq!(c.content_height(), Some(Points(160.0)));
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 2,
        }],
    );
    c.commit().unwrap();
    assert_eq!(c.content_height(), None);
}

#[test]
fn the_root_view_of_an_overlay_watching_presses_tells_its_platform_view() {
    use StyleValue::Number;
    let root_events = |batch: &crate::mount::MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::Events {
                id: ROOT_ID,
                events,
            } => Some(*events),
            _ => None,
        })
    };
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    add(&mut c, 4, Tag::Overlay, 2, &[]);
    apply(
        &mut c,
        vec![
            overlay_prop(
                4,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(2)),
            ),
            Op::Listen {
                id: 4,
                event: EventKind::PressOutside,
                enabled: true,
            },
        ],
    );
    let batch = c.commit().unwrap();
    // A secondary click outside the overlay only closes it
    // (`ContextMenuTarget::Dismiss`): the platform knows from the root.
    assert!(root_events(&batch).is_some_and(|e| e.contains(EventKind::PressOutside)));
    // Its anchor is not the root: a click on it is the platform's as before.
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::Events { id: 2, events } if events.contains(EventKind::PressOutside)
    )));

    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 4,
        }],
    );
    let batch = c.commit().unwrap();
    assert!(root_events(&batch).is_some_and(|e| !e.contains(EventKind::PressOutside)));
}
