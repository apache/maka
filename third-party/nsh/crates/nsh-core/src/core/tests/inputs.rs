use super::*;

#[test]
fn placeholder_text_outside_text_is_ignored() {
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
            Op::CreateText {
                id: 3,
                text: String::new(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: Some(2),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let inserts: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Insert { child, before, .. } => Some((*child, *before)),
            _ => None,
        })
        .collect();
    assert_eq!(inserts, vec![(2, None), (4, None)]);
}

#[test]
fn an_input_takes_its_caret_and_selection_colors_apart() {
    // `caretColor` (or `caret-*`) is the caret's, `selectionColor` the
    // selection highlight's: neither stands in for the other.
    let colors = |classes: &str, style: &[(&str, StyleValue<'_>)]| {
        let mut c = input_core();
        c.apply(class_op(2, classes)).unwrap();
        c.apply(style_op(2, style)).unwrap();
        let batch = c.commit().unwrap();
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Input { id: 2, config } => {
                Some((config.caret_color, config.selection_color))
            }
            _ => None,
        })
    };
    let (red, blue) = (Color(0xff00_00ff), Color(0x0000_ffff));
    assert_eq!(
        colors(
            "",
            &[
                ("caretColor", StyleValue::Str("red")),
                ("selectionColor", StyleValue::Str("blue"))
            ]
        ),
        Some((Some(red), Some(blue)))
    );
    assert_eq!(colors("caret-[#ff0000]", &[]), Some((Some(red), None)));
    // The style wins over the class.
    assert_eq!(
        colors(
            "caret-[#ff0000]",
            &[("caretColor", StyleValue::Str("blue"))]
        ),
        Some((Some(blue), None))
    );
}

#[test]
fn input_measures_its_placeholder_and_reports_its_content_box() {
    let mut c = input_core();
    let batch = c.commit().unwrap();
    // One line of text (16pt) plus padding, stretched across the root.
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(28.0));
    assert!(batch.items.iter().any(|i| matches!(i,
        MountItem::Input { id: 2, config } if config.placeholder == "Name" && !config.multiline)));
    assert!(batch.items.iter().any(|i| matches!(i,
        MountItem::InputContent { id: 2, content } if *content == rect(6.0, 6.0, 308.0, 16.0))));
    // No text yet: nothing to send.
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::InputValue { .. }))
    );
}

#[test]
fn input_font_features_follow_the_native_editor_capability() {
    let features = crate::FontFeatureSettings::parse("'pnum' 1").unwrap();
    let axes = crate::FontVariationSettings::parse("'wdth' 75").unwrap();
    for native in [false, true] {
        let mut c = input_core();
        c.text_engine.native_input.set(native);
        c.apply(style_op(
            2,
            &[
                ("fontVariationSettings", StyleValue::Str("'wdth' 75")),
                ("fontFeatureSettings", StyleValue::Str("'pnum' 1")),
                ("fontVariant", StyleValue::Str("tabular-nums")),
            ],
        ))
        .unwrap();
        let batch = c.commit().unwrap();
        assert!(batch.items.iter().any(|i| matches!(i,
            MountItem::Input { id: 2, config } if config.style.font_feature_settings == features
                && config.style.font_variation_settings == axes)));
        let key = c.key(2).unwrap();
        let layout = c.nodes[key as usize].layout.unwrap();
        let body_features = if native { Default::default() } else { features };
        let cx = c.text_cx(layout);
        assert_eq!(cx.text.spans[0].style.font_feature_settings, features);
        assert_eq!(cx.text.spans[0].style.font_variation_settings, axes);
        assert_eq!(
            cx.field.as_ref().unwrap().text.spans[0]
                .style
                .font_feature_settings,
            body_features
        );
        // The same characters as the placeholder, now entered or composed.
        c.input_changed(2, "Name", 1);
        c.commit();
        let cx = c.text_cx(layout);
        assert_eq!(cx.text.spans[0].style.font_feature_settings, body_features);
        assert_eq!(
            cx.text.spans[0].style.font_variation_settings,
            if native { Default::default() } else { axes }
        );
        assert!(
            cx.text.spans[0]
                .style
                .font_variant
                .has(crate::FontVariant::TABULAR_NUMS)
        );
        c.input_composing(2, Some("Composing"));
        c.commit();
        assert_eq!(
            c.text_cx(layout).text.spans[0].style.font_feature_settings,
            body_features
        );
        // Clearing the value restores the authored features on the placeholder.
        c.input_composing(2, None);
        c.input_changed(2, "", 2);
        c.commit();
        assert_eq!(
            c.text_cx(layout).text.spans[0].style.font_feature_settings,
            features
        );
        c.apply(Op::SetProp {
            id: 2,
            prop: Prop::Placeholder("".into()),
        })
        .unwrap();
        c.commit();
        assert_eq!(
            c.text_cx(layout).text.spans[0].style.font_feature_settings,
            body_features
        );
    }
}

#[test]
fn input_out_of_the_layout_has_no_content_box() {
    // `display: none` around an input leaves it no box, and a platform that
    // does not clip a view's children to it (a browser) would draw its
    // field, placeholder and all, at the content box it had before.
    let mut c = input_core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Insert {
                parent: 3,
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
    let content_of = |batch: &MountBatch| {
        batch.items.iter().find_map(|i| match i {
            MountItem::InputContent { id: 2, content } => Some(*content),
            _ => None,
        })
    };
    let shown = Some(rect(6.0, 6.0, 308.0, 16.0));
    assert_eq!(content_of(&c.commit().unwrap()), shown);
    let mut toggle = |id, classes, expected: Option<Bounds<Points>>| {
        c.apply(class_op(id, classes)).unwrap();
        assert_eq!(
            content_of(&c.commit().unwrap()),
            expected,
            "{id}: {classes}"
        );
    };
    // Hidden by its parent's class, then by its own.
    toggle(3, "hidden", Some(Bounds::default()));
    toggle(3, "flex flex-col", shown);
    toggle(2, "hidden", Some(Bounds::default()));
    toggle(2, "flex", shown);
}

#[test]
fn input_values_from_js_and_native_edits() {
    let mut c = input_core();
    c.commit();
    // The user types; JS echoes the same text: nothing goes back.
    c.input_changed(2, "ab", 2);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Value("ab".into()),
    })
    .unwrap();
    assert!(c.commit().is_none());
    // JS transforms the text: it is sent with the edit count it is based on.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Value("AB".into()),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(i,
        MountItem::InputValue { id: 2, text, count: 2 } if text == "AB")));
    // `defaultValue` no longer applies once a value was set.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::DefaultValue("x".into()),
    })
    .unwrap();
    assert!(c.commit().is_none());
}

#[test]
fn multiline_inputs_grow_with_what_an_input_method_composes() {
    let mut c = input_core();
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(true),
    })
    .unwrap();
    c.commit();
    // 30 characters at 8pt in 308pt: one line, as the placeholder.
    c.input_changed(2, &"x".repeat(30), 1);
    assert_eq!(c.commit().and_then(|b| frame_of(&b, 2)), None);
    // Composing 20 more wraps the line: the input grows before it commits.
    c.input_composing(2, Some(&"x".repeat(50)));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(44.0));
    // Its value is still what was committed.
    let node = &c.nodes[c.key(2).unwrap() as usize];
    assert_eq!(node.input.as_ref().unwrap().value, "x".repeat(30));
    // Cancelled, it goes back to its value's height.
    c.input_composing(2, None);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(28.0));
    // Committed, it keeps the height the composition gave it.
    c.input_composing(2, Some(&"x".repeat(50)));
    c.commit();
    c.input_changed(2, &"x".repeat(50), 2);
    c.input_composing(2, None);
    let batch = c.commit();
    assert_eq!(batch.and_then(|b| frame_of(&b, 2)), None);
}

/// The space around an input can be narrower than its own padding (a
/// column squeezed while it resizes): the input then has no room for its
/// text, not a negative one.
/// A negative content width made the overflow Taffy computes from it
/// negative, which its debug assertions reject.
#[test]
fn an_input_narrower_than_its_padding_measures_no_room_for_its_text() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[
                    ("alignItems", StyleValue::Str("flex-start")),
                    ("width", StyleValue::Number(10.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            style_op(2, &[("paddingHorizontal", StyleValue::Number(15.0))]),
            Op::Insert {
                parent: 3,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().expect("the first layout");
    let width = batch.items.iter().rev().find_map(|i| match i {
        MountItem::Frame { id: 2, frame } => Some(frame.size.width.0),
        _ => None,
    });
    // Its padding and no text: the column's 10 points cannot make it
    // narrower than its padding.
    assert_eq!(width, Some(30.0));
}

#[test]
fn selection_classes_reach_the_texts_inside() {
    let mut c = core();
    view_with_classes(&mut c, 2, "selection:bg-red-500");
    let mut ops = Vec::new();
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
    // Tailwind's `& *::selection`: the view's reaches the texts in it; a
    // text's own wins.
    assert_eq!(highlight(&batch, 3), Some(Some(Color(0xfb2c_36ff))));
    assert_eq!(highlight(&batch, 5), Some(Some(Color(0x2b7f_ffff))));
    c.apply(class_op(2, "")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(highlight(&batch, 3), Some(None));
}

#[test]
fn selected_style_follows_the_accessibility_state() {
    use crate::{AccessibilityProp, AccessibilityState, StyleValue as V};
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white selected:bg-black");
    let selected = |on| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
            selected: on,
            ..AccessibilityState::default()
        })),
    };
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::SelectedStyle(patch(&[("opacity", V::Number(0.7))])),
            },
            selected(true),
        ],
    );
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, 2).unwrap();
    assert_eq!(style.background_color, Color(0x0000_00ff));
    assert_eq!(style.opacity, 0.7);
    // The platform never tracks it.
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::TrackStates { .. }))
    );
    apply(&mut c, vec![selected(false)]);
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, 2).unwrap();
    assert_eq!(style.background_color, Color(0xffff_ffff));
    assert_eq!(style.opacity, 1.0);
}

#[test]
fn an_input_that_edits_shows_its_focus_whatever_gave_it() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 4,
                prop: Prop::Readonly(true),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit();
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    c.commit();
    assert!(focus_visible(&c, 2), "a tap into a field shows its focus");
    // A read-only one takes no typing: a tap gives it the focus unseen.
    c.set_states(4, FOCUSED);
    c.set_states(2, 0);
    c.commit();
    assert!(!focus_visible(&c, 4) && !focus_visible(&c, 2));
}

#[test]
fn the_input_modality_alone_sends_nothing() {
    use crate::platform::InputModality;
    // No focus: a key or a press changes no view.
    let mut c = core();
    views(&mut c, &[(2, ROOT_ID, "focus-visible:opacity-50")]);
    c.commit();
    c.set_input_modality(InputModality::Keyboard);
    assert!(c.commit().is_none_or(|b| b.items.is_empty()));
    c.set_input_modality(InputModality::Pointer);
    assert!(c.commit().is_none_or(|b| b.items.is_empty()));
}

#[test]
fn components_read_the_input_modality_the_shown_focus_follows() {
    use crate::{element::input_modality, platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    views(&mut c, &[(2, ROOT_ID, "focus-visible:opacity-50")]);
    c.commit();
    let read = |c: &Core<FakeEngine>| {
        let _entered = c.components.runtime.enter();
        input_modality()
    };
    // Before any input there is none.
    assert_eq!(read(&c), None);
    // A press that focuses the view: the pointer's, its focus not shown.
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    c.commit();
    assert_eq!(read(&c), Some(InputModality::Pointer));
    assert!(!focus_visible(&c, 2));
    // A key: the keyboard's, and the focus shows.
    c.set_input_modality(InputModality::Keyboard);
    c.commit();
    assert_eq!(read(&c), Some(InputModality::Keyboard));
    assert!(focus_visible(&c, 2));
    // A pointer again: read at once, the shown focus kept until it moves.
    c.set_input_modality(InputModality::Pointer);
    c.commit();
    assert_eq!(read(&c), Some(InputModality::Pointer));
    assert!(focus_visible(&c, 2));
}

#[test]
fn input_accessories_are_found_by_native_id() {
    let mut c = core();
    let accessory = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Input { id: 2, config } => Some(config.accessory),
            _ => None,
        })
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::InputAccessoryViewId(Some("bar".into())),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(accessory(&batch), Some(None));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::InputAccessory,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::NativeId(Some("bar".into())),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetStyle {
                id: 4,
                style: style(&[("height", StyleValue::Number(44.0))]),
                patch: Default::default(),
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
    assert_eq!(accessory(&batch), Some(Some(3)));
    // As wide as the window, as tall as its content.
    let frame = frame_of(&batch, 3).unwrap();
    assert_eq!((frame.size.width.0, frame.size.height.0), (320.0, 44.0));
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 3,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(accessory(&batch), Some(None));
}

#[test]
fn a_caret_is_located_in_the_root_view() {
    use StyleValue::Number;
    let mut c = core();
    add(
        &mut c,
        2,
        Tag::View,
        ROOT_ID,
        &[("paddingTop", Number(30.0)), ("paddingLeft", Number(12.0))],
    );
    add(
        &mut c,
        4,
        Tag::Input,
        2,
        &[("width", Number(200.0)), ("height", Number(40.0))],
    );
    c.commit().unwrap();
    let mut payload = EventPayload::caret(rect(25.0, 10.0, 1.0, 18.0));
    c.locate_caret(4, &mut payload);
    let EventPayload::Map(fields) = &payload else {
        panic!("a map");
    };
    assert!(fields.contains(&("bounds", PayloadValue::Bounds(rect(25.0, 10.0, 1.0, 18.0)))));
    assert!(fields.contains(&(
        "pageBounds",
        PayloadValue::Bounds(rect(37.0, 40.0, 1.0, 18.0))
    )));

    // A caret the platform could not place: empty, where the input is.
    let mut payload = EventPayload::None;
    c.locate_caret(4, &mut payload);
    let EventPayload::Map(fields) = &payload else {
        panic!("a map");
    };
    assert!(fields.contains(&("bounds", PayloadValue::Bounds(Bounds::default()))));
    assert!(fields.contains(&(
        "pageBounds",
        PayloadValue::Bounds(rect(12.0, 30.0, 0.0, 0.0))
    )));

    // A selection's box gets its place in the root view the same way; a
    // payload with none (nothing selected) stays as it is.
    let mut payload = EventPayload::Map(vec![
        ("text", PayloadValue::Str("ab".into())),
        ("bounds", PayloadValue::Bounds(rect(5.0, 2.0, 30.0, 18.0))),
    ]);
    c.locate_selection(4, &mut payload);
    let EventPayload::Map(fields) = &payload else {
        panic!("a map");
    };
    assert!(fields.contains(&(
        "pageBounds",
        PayloadValue::Bounds(rect(17.0, 32.0, 30.0, 18.0))
    )));
    let mut payload = EventPayload::Map(vec![("text", PayloadValue::Str(String::new()))]);
    c.locate_selection(4, &mut payload);
    assert_eq!(
        payload,
        EventPayload::Map(vec![("text", PayloadValue::Str(String::new()))])
    );
}

#[test]
fn a_culled_input_gets_its_content_box_when_it_is_made() {
    // A scroll view's content waits until the scroll view is placed, and is
    // made then with the frames it was laid out at: an input among it still
    // needs its content box, or its field covers its padding.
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
    ops.extend(child_view(4, 2, 50.0, &[]));
    ops.extend([
        Op::Create {
            id: 6,
            tag: Tag::Input,
        },
        style_op(6, &[("padding", StyleValue::Number(6.0))]),
        Op::Insert {
            parent: 2,
            child: 6,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&6));
    assert_eq!(frame_of(&batch, 6), Some(rect(0.0, 50.0, 320.0, 28.0)));
    assert_eq!(
        input_content_of(&batch, 6),
        Some(rect(6.0, 6.0, 308.0, 16.0))
    );
    // One added to the placed scroll view later is made the same way.
    let mut ops = child_view(8, 2, 50.0, &[]);
    ops.extend([
        Op::Create {
            id: 10,
            tag: Tag::Input,
        },
        style_op(10, &[("padding", StyleValue::Number(6.0))]),
        Op::Insert {
            parent: 8,
            child: 10,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&10));
    assert_eq!(
        input_content_of(&batch, 10),
        Some(rect(6.0, 6.0, 308.0, 16.0))
    );
}

#[test]
fn a_placeholder_nothing_culls_asks_for_its_row_at_once() {
    // In a plain view.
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
                id: 4,
                tag: Tag::View,
            },
            Op::Placeholder { id: 4 },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(!created_in(&batch).contains(&4));
    assert_eq!(asked_rows(&mut c), [4]);
    // In a scroll view, with culling off (a test driver's): all of them.
    let mut c = core();
    c.set_content_culling(false);
    apply(&mut c, rows_and_placeholders(40));
    c.commit();
    assert_eq!(
        asked_rows(&mut c),
        (0..40).map(|i| 100 + 2 * i).collect::<Vec<_>>()
    );
    // Culling turned off later: the ones it held back.
    let mut c = core();
    apply(&mut c, rows_and_placeholders(40));
    c.commit();
    assert_eq!(asked_rows(&mut c), Vec::<NodeId>::new());
    c.set_content_culling(false);
    c.commit();
    assert_eq!(asked_rows(&mut c).len(), 40);
}

/// An input shares the text measurement with text blocks, so one far from
/// the screen through a resize waits like they do. Catching up re-measures
/// it but never mounts it as a text block: the platform view draws its own
/// value, and a text layer on top of it would paint it twice (#5971).
#[test]
fn an_input_far_off_screen_through_a_resize_is_not_mounted_as_text() {
    let mut c = Core::new(
        WordsEngine {
            greedy: true,
            ..WordsEngine::default()
        },
        size_pt(200.0, 100.0),
    );
    c.set_content_culling(false);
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
            style_op(3, &[("height", StyleValue::Number(3000.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::Input,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    c.input_changed(4, "aaaaaaaaaa bbbbbbbbbb", 1);
    c.commit();
    let texts = |batch: &MountBatch| {
        batch
            .items
            .iter()
            .filter(|item| matches!(item, MountItem::Text { id: 4, .. }))
            .count()
    };
    c.set_resizing(true);
    for width in [180.0, 150.0, 120.0, 90.0] {
        c.set_viewport(size_pt(width, 100.0));
        if let Some(batch) = c.commit() {
            assert_eq!(texts(&batch), 0, "while it waits");
        }
    }
    c.set_resizing(false);
    if let Some(batch) = c.commit() {
        assert_eq!(texts(&batch), 0, "when it catches up");
    }
    // Scrolled near, it is not mounted as text either.
    c.set_scroll_offset(2, point(Points::ZERO, Points(2950.0)), 0);
    c.set_resizing(true);
    c.set_viewport(size_pt(200.0, 100.0));
    if let Some(batch) = c.commit() {
        assert_eq!(texts(&batch), 0, "near the screen");
    }
    c.set_resizing(false);
    if let Some(batch) = c.commit() {
        assert_eq!(texts(&batch), 0, "after the burst");
    }
}

/// Configurable engine for testing input relayout-skipping invariants:
/// tracks live `Prepared` handles, supports non-uniform line height and
/// per-character baseline shifts (simulating CJK / emoji font fallback).
struct InputMetricsEngine {
    uniform: bool,
    tall_char: Option<(char, f32)>,
    baseline_shift_char: Option<(char, f32)>,
    measures: Cell<u32>,
    prepares: Cell<u32>,
    live: std::rc::Rc<Cell<usize>>,
}

struct TrackedInputPrepared {
    text: String,
    font_size: f32,
    max_lines: u32,
    live: std::rc::Rc<Cell<usize>>,
}

impl Drop for TrackedInputPrepared {
    fn drop(&mut self) {
        self.live.set(self.live.get() - 1);
    }
}

impl InputMetricsEngine {
    fn new(uniform: bool) -> Self {
        Self {
            uniform,
            tall_char: None,
            baseline_shift_char: None,
            measures: Cell::new(0),
            prepares: Cell::new(0),
            live: std::rc::Rc::new(Cell::new(0)),
        }
    }

    fn line_height_of(&self, prepared: &TrackedInputPrepared) -> f32 {
        let base = if prepared.font_size > 0.0 {
            (prepared.font_size * 1.25).round()
        } else {
            16.0
        };
        if let Some((ch, extra)) = self.tall_char
            && prepared.text.contains(ch)
        {
            base + extra
        } else {
            base
        }
    }
}

impl TextEngine for InputMetricsEngine {
    type Prepared = TrackedInputPrepared;

    fn uniform_input_line_height(&self) -> bool {
        self.uniform
    }

    fn prepare(&self, text: &AttributedText) -> TrackedInputPrepared {
        self.prepares.set(self.prepares.get() + 1);
        self.live.set(self.live.get() + 1);
        let font_size = text
            .paragraph_strut
            .map(|s| s.font_size.0)
            .or_else(|| text.spans.first().map(|s| s.style.font_size.0))
            .unwrap_or(14.0);
        TrackedInputPrepared {
            text: text.text.clone(),
            font_size,
            max_lines: text.max_lines,
            live: self.live.clone(),
        }
    }

    fn measure(&self, prepared: &TrackedInputPrepared, max_width: Option<Points>) -> Size<Points> {
        self.measures.set(self.measures.get() + 1);
        const CHAR_W: f32 = 8.0;
        let line_h = self.line_height_of(prepared);
        let mut max_w = 0.0f32;
        let mut lines = 0u32;
        for para in prepared.text.split('\n') {
            let chars = para.chars().count().max(1) as f32;
            let w = chars * CHAR_W;
            match max_width.map(|m| m.0) {
                Some(max) if max > 0.0 && w > max && prepared.max_lines != 1 => {
                    let per_line = (max / CHAR_W).floor().max(1.0);
                    lines += (chars / per_line).ceil().max(1.0) as u32;
                    max_w = max_w.max(max);
                }
                _ => {
                    lines += 1;
                    max_w = max_w.max(w);
                }
            }
        }
        if prepared.max_lines > 0 {
            lines = lines.min(prepared.max_lines);
        }
        size_pt(max_w, lines as f32 * line_h)
    }

    fn first_baseline(&self, prepared: &TrackedInputPrepared, _width: Points) -> Option<Points> {
        let base = self.line_height_of(prepared) * 0.75;
        let shift = self
            .baseline_shift_char
            .filter(|(ch, _)| prepared.text.contains(*ch))
            .map_or(0.0, |(_, s)| s);
        Some(Points(base + shift))
    }

    fn layout(&self, _: &TrackedInputPrepared, _: Size<Points>) -> TextLayout {
        TextLayout(Arc::new(()))
    }
}

fn assert_no_prepared_handles(c: &Core<InputMetricsEngine>) {
    assert_eq!(
        c.text_engine.live.get(),
        0,
        "all TextContext::prepared handles must be released after commit"
    );
    for (_, node) in c.nodes.iter() {
        if let Some(layout) = node.layout
            && let Some(LeafContext::Text(cx)) = c.layout.get_node_context(layout)
        {
            assert!(
                cx.prepared.is_none(),
                "cx.prepared leaked on node {}",
                node.id
            );
            assert!(
                cx.field.as_ref().is_none_or(|f| f.prepared.is_none()),
                "cx.field.prepared leaked on node {}",
                node.id
            );
        }
    }
}

#[test]
fn single_line_input_typing_skips_relayout_across_sizing_modes() {
    use StyleValue::Number;
    struct Case<'a> {
        label: &'a str,
        uniform: bool,
        style: &'a [(&'a str, StyleValue<'a>)],
        zero_measure: bool,
    }
    let cases = [
        Case {
            label: "fixed_height_non_uniform",
            uniform: false,
            style: &[("width", Number(200.0)), ("height", Number(36.0))],
            zero_measure: true,
        },
        Case {
            label: "min_height_non_uniform",
            uniform: false,
            style: &[("width", Number(200.0)), ("minHeight", Number(36.0))],
            zero_measure: false,
        },
        Case {
            label: "auto_height_non_uniform",
            uniform: false,
            style: &[("width", Number(200.0)), ("padding", Number(6.0))],
            zero_measure: false,
        },
        Case {
            label: "auto_height_uniform",
            uniform: true,
            style: &[("width", Number(200.0)), ("padding", Number(6.0))],
            zero_measure: true,
        },
    ];

    for Case {
        label,
        uniform,
        style: style_pairs,
        zero_measure,
    } in cases
    {
        let mut c = Core::new(InputMetricsEngine::new(uniform), size_pt(320.0, 200.0));
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Input,
                },
                style_op(2, style_pairs),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        c.commit().unwrap();
        assert_no_prepared_handles(&c);

        let root_layout = c.nodes[c.root as usize].layout.unwrap();
        for (i, text) in ["a", "ab", "abc", "abcd"].into_iter().enumerate() {
            let layouts_before = c.work_counts().layouts;
            let measures_before = c.text_engine.measures.get();
            let cull_epoch_before = c.cull_epoch;

            c.input_changed(2, text, i as u32 + 1);
            assert!(
                !c.needs_layout && !c.layout.dirty(root_layout),
                "{label}: typing {text:?} should not dirty layout"
            );
            assert!(
                c.commit().is_none(),
                "{label}: typing {text:?} should emit no mount batch"
            );
            assert_eq!(
                c.work_counts().layouts,
                layouts_before,
                "{label}: typing {text:?} should run 0 layouts"
            );
            assert_eq!(
                c.cull_epoch, cull_epoch_before,
                "{label}: typing {text:?} should not bump cull_epoch"
            );
            if zero_measure {
                assert_eq!(
                    c.text_engine.measures.get(),
                    measures_before,
                    "{label}: typing {text:?} should avoid measuring value text"
                );
            }
            assert_no_prepared_handles(&c);
        }
    }
}

#[test]
fn single_line_input_relayouts_when_non_uniform_line_height_grows() {
    use StyleValue::Number;
    let mut engine = InputMetricsEngine::new(false);
    // Simulate a fallback CJK / emoji glyph making the line 8pt taller.
    engine.tall_char = Some(('漢', 8.0));
    let mut c = Core::new(engine, size_pt(320.0, 200.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            style_op(2, &[("padding", Number(6.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::Input,
            },
            style_op(3, &[("padding", Number(6.0)), ("minHeight", Number(40.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::Input,
            },
            style_op(4, &[("padding", Number(6.0)), ("height", Number(40.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
        ],
    );
    let first = c.commit().unwrap();
    // Base line height at 14pt is 18pt + 12pt padding = 30pt; node 3 clamped to minHeight 40pt.
    assert_eq!(frame_of(&first, 2).map(|f| f.size.height.0), Some(30.0));
    assert_eq!(frame_of(&first, 3).map(|f| f.size.height.0), Some(40.0));
    assert_eq!(frame_of(&first, 4).map(|f| f.size.height.0), Some(40.0));

    // ASCII keeps height 30pt: skips relayout.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(2, "hello", 1);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);

    // Fallback glyph grows auto-height input from 30pt to 38pt: must relayout.
    c.input_changed(2, "hello漢", 2);
    assert!(c.needs_layout);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(38.0));
    assert_no_prepared_handles(&c);

    // On minHeight 40pt input, ASCII skips relayout; fallback glyph stays clamped
    // at 40pt (no frame change) even if Taffy's ContentSize basis changed.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(3, "hello", 1);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    c.input_changed(3, "hello漢", 2);
    assert!(c.commit().is_none_or(|b| frame_of(&b, 3).is_none()));
    assert_no_prepared_handles(&c);

    // On fixed height 40pt input (default minHeight: 0), even a taller fallback
    // glyph skips both measurement and relayout.
    let layouts_before = c.work_counts().layouts;
    let measures_before = c.text_engine.measures.get();
    c.input_changed(4, "hello漢", 1);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_eq!(c.text_engine.measures.get(), measures_before);
    assert_no_prepared_handles(&c);

    // Deleting the fallback glyph shrinks node 2 back to 30pt: must relayout.
    c.input_changed(2, "hello", 3);
    assert!(c.needs_layout);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(30.0));
    assert_no_prepared_handles(&c);
}

#[test]
fn multiline_input_skips_unchanged_and_max_height_relayouts_and_grows_or_shrinks_on_wrap() {
    use StyleValue::Number;
    let mut c = Core::new(InputMetricsEngine::new(false), size_pt(200.0, 400.0));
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
            style_op(
                2,
                &[
                    ("width", Number(172.0)),
                    ("padding", Number(6.0)),
                    ("maxHeight", Number(66.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    // Content width = 160pt (20 chars/line), line height = 18pt, padding = 12pt.
    // 1 line = 30pt, 2 lines = 48pt, 3 lines = 66pt (maxHeight), 4+ lines = 66pt.
    let first = c.commit().unwrap();
    assert_eq!(frame_of(&first, 2).map(|f| f.size.height.0), Some(30.0));

    // Typing on the same line: skips relayout.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(2, "hello world", 1);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_no_prepared_handles(&c);

    // Wrapping to line 2: must relayout and grow to 48pt.
    c.input_changed(2, &"x".repeat(25), 2);
    assert!(c.needs_layout);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(48.0));

    // Continuing on line 2: skips relayout.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(2, &"x".repeat(30), 3);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);

    // Growing to 3 lines (hits maxHeight = 66pt): must relayout.
    c.input_changed(2, &"x".repeat(50), 4);
    assert!(c.needs_layout);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(66.0));

    // Continuing past maxHeight (4 lines, 8 lines): clamped at 66pt, skips relayout.
    for (count, len) in [(5, 70), (6, 150), (7, 90)] {
        let layouts_before = c.work_counts().layouts;
        c.input_changed(2, &"x".repeat(len), count);
        assert!(
            !c.needs_layout,
            "len={len} should stay clamped at maxHeight"
        );
        assert!(c.commit().is_none());
        assert_eq!(c.work_counts().layouts, layouts_before);
        assert_no_prepared_handles(&c);
    }

    // Deleting back below maxHeight (2 lines = 48pt): must relayout and shrink.
    c.input_changed(2, &"x".repeat(25), 8);
    assert!(c.needs_layout);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(48.0));
    assert_no_prepared_handles(&c);
}

#[test]
fn skipped_relayout_still_reports_content_size_change_and_ime_settle() {
    use StyleValue::Number;
    let mut c = Core::new(InputMetricsEngine::new(false), size_pt(320.0, 200.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Placeholder("Placeholder".into()),
            },
            style_op(2, &[("width", Number(200.0)), ("height", Number(40.0))]),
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
            Op::Create {
                id: 3,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 3,
                prop: Prop::Multiline(true),
            },
            style_op(3, &[("width", Number(100.0)), ("height", Number(80.0))]),
            Op::Listen {
                id: 3,
                event: EventKind::ContentSizeChange,
                enabled: true,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let content_sizes = |c: &mut Core<InputMetricsEngine>, target: NodeId| {
        js_events(c)
            .into_iter()
            .filter(|(id, kind, _)| *id == target && *kind == EventKind::ContentSizeChange)
            .map(|(_, _, p)| match p {
                EventPayload::Map(fields) => {
                    let mut w = 0.0;
                    let mut h = 0.0;
                    for (k, v) in fields {
                        if let ("width", PayloadValue::Number(n)) = (k, &v) {
                            w = *n;
                        } else if let ("height", PayloadValue::Number(n)) = (k, &v) {
                            h = *n;
                        }
                    }
                    (w, h)
                }
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };

    c.commit().unwrap();
    let _ = js_events(&mut c);

    // Single-line fixed-height input: typing skips relayout & emits no Frame,
    // yet accurately reports width changes via ContentSizeChange.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(2, "abc", 1);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_eq!(content_sizes(&mut c, 2), vec![(24.0, 18.0)]);
    assert_no_prepared_handles(&c);

    // Typing text equal to the placeholder flips `placeholder_measured` without
    // relayout and still reports the value's content size; clearing reports empty line.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(2, "Placeholder", 2);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_eq!(content_sizes(&mut c, 2), vec![(88.0, 18.0)]);
    c.input_changed(2, "", 3);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_eq!(content_sizes(&mut c, 2), vec![(8.0, 18.0)]);

    // Multiline fixed-height input: IME composition wrapping across lines skips
    // relayout (height fixed at 80pt) while reporting composition size and
    // re-reporting the settled size on commit without relayout.
    let layouts_before = c.work_counts().layouts;
    let two_lines = "x".repeat(20);
    c.input_composing(3, Some(&two_lines));
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_eq!(content_sizes(&mut c, 3), vec![(100.0, 36.0)]);

    c.input_changed(3, &two_lines, 1);
    c.input_composing(3, None);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);
    assert_eq!(content_sizes(&mut c, 3), vec![(100.0, 36.0)]);
    assert_no_prepared_handles(&c);
}

#[test]
fn baseline_aligned_input_relayouts_when_baseline_changes_and_skips_when_unchanged() {
    use StyleValue::{Number, Str};
    for uniform in [false, true] {
        let mut engine = InputMetricsEngine::new(uniform);
        engine.baseline_shift_char = Some(('g', 4.0));
        let mut c = Core::new(engine, size_pt(320.0, 200.0));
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
                        ("flexDirection", Str("row")),
                        ("alignItems", Str("baseline")),
                    ],
                ),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Input,
                },
                style_op(3, &[("width", Number(120.0)), ("height", Number(36.0))]),
                Op::Insert {
                    parent: 2,
                    child: 3,
                    before: None,
                },
                Op::Create {
                    id: 4,
                    tag: Tag::Text,
                },
                Op::CreateText {
                    id: 5,
                    text: "Label".into(),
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
            ],
        );
        let first = c.commit().unwrap();
        let label_y0 = frame_of(&first, 4).unwrap().origin.y.0;

        // Typing without baseline change skips relayout.
        let layouts_before = c.work_counts().layouts;
        c.input_changed(3, "aaa", 1);
        assert!(
            !c.needs_layout,
            "uniform={uniform}: unchanged baseline should skip relayout"
        );
        assert!(c.commit().is_none());
        assert_eq!(c.work_counts().layouts, layouts_before);

        // Typing a character that shifts first_baseline must trigger relayout and shift sibling.
        c.input_changed(3, "aaag", 2);
        assert!(
            c.needs_layout,
            "uniform={uniform}: shifted baseline must trigger relayout"
        );
        let batch = c.commit().unwrap();
        let label_y1 = frame_of(&batch, 4).unwrap().origin.y.0;
        assert!(
            (label_y1 - label_y0 - 4.0).abs() < 0.01,
            "uniform={uniform}: sibling should shift by +4pt ({label_y0} -> {label_y1})"
        );
        assert_no_prepared_handles(&c);
    }
}

#[test]
fn input_font_placeholder_and_multiline_prop_changes_still_relayout() {
    use StyleValue::Number;
    let mut c = Core::new(InputMetricsEngine::new(false), size_pt(200.0, 400.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Input,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Placeholder("short".into()),
            },
            style_op(2, &[("width", Number(100.0)), ("fontSize", Number(14.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let first = c.commit().unwrap();
    assert_eq!(frame_of(&first, 2).map(|f| f.size.height.0), Some(18.0));

    // Font size change alters `field` and must relayout to the new line height.
    c.apply(style_op(
        2,
        &[("width", Number(100.0)), ("fontSize", Number(24.0))],
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(30.0));

    // Enabling multiline with a long value must relayout and wrap.
    c.input_changed(2, &"x".repeat(30), 1);
    c.commit();
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Multiline(true),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(
        frame_of(&batch, 2).unwrap().size.height.0 > 30.0,
        "switching to multiline must grow wrapped input"
    );

    // Clearing value and changing placeholder to a multi-line string must relayout.
    c.input_changed(2, "", 2);
    c.commit();
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Placeholder("line1\nline2\nline3".into()),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(90.0));
    assert_no_prepared_handles(&c);
}

#[test]
fn shrinking_fixed_height_input_relayouts_when_auto_min_size_grows() {
    use StyleValue::{Number, Str};
    // A 60pt-tall multiline input with `flexShrink: 1` and explicit
    // `minHeight: auto` inside a 30pt column shrinks down to its content's
    // automatic min-size (18pt -> clamped to container 30pt) on 1 line, then
    // must grow to 54pt when 3 lines push its CSS Flexbox §4.5 automatic
    // min-size above 30pt.
    let mut c = Core::new(InputMetricsEngine::new(false), size_pt(200.0, 200.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("width", Number(100.0)), ("height", Number(30.0))]),
            Op::Insert {
                parent: ROOT_ID,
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
                    ("width", Number(100.0)),
                    ("height", Number(60.0)),
                    ("minHeight", Str("auto")),
                    ("flexShrink", Number(1.0)),
                ],
            ),
            Op::Insert {
                parent: 3,
                child: 2,
                before: None,
            },
        ],
    );
    let first = c.commit().unwrap();
    assert_eq!(frame_of(&first, 2).map(|f| f.size.height.0), Some(30.0));

    // Staying on 1 line keeps automatic min-size at 18pt: skips relayout.
    let layouts_before = c.work_counts().layouts;
    c.input_changed(2, "abc", 1);
    assert!(!c.needs_layout);
    assert!(c.commit().is_none());
    assert_eq!(c.work_counts().layouts, layouts_before);

    // Typing 3 lines raises automatic min-size to 54pt: must relayout and grow.
    c.input_changed(2, "a\nb\nc", 2);
    assert!(c.needs_layout);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).map(|f| f.size.height.0), Some(54.0));
    assert_no_prepared_handles(&c);
}
