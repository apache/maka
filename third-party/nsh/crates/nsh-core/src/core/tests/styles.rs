use super::*;

#[test]
fn color_change_skips_layout_and_identical_texts_share_measurements() {
    let mut c = core();
    let mut ops = Vec::new();
    for i in 0..3u32 {
        let (block, raw) = (10 + i * 2, 11 + i * 2);
        ops.extend([
            Op::Create {
                id: block,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: raw,
                text: "same".into(),
            },
            Op::Insert {
                parent: block,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: block,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    // Three identical texts: measured once per distinct constraint.
    let first_measures = c.text_engine.measures.get();
    assert!(first_measures <= 2, "measured {first_measures} times");
    assert_eq!(c.text_engine.layouts.get(), 3);
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::Text {
            id: 10, content, ..
        } => Some(*content),
        _ => None,
    });
    assert_eq!(content, Some(rect(0.0, 0.0, 320.0, 16.0)));

    c.apply(style_op(10, &[("color", StyleValue::Str("red"))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        batch.items.len(),
        1,
        "only the new text layout: {:?}",
        batch.items
    );
    assert!(matches!(&batch.items[0], MountItem::Text { id: 10, .. }));
    assert_eq!(
        c.text_engine.measures.get(),
        first_measures,
        "no re-measure"
    );
    assert_eq!(c.text_engine.layouts.get(), 4);
}

#[test]
fn colors_drawn_from_the_text_keep_its_typesetting() {
    let mut c = three_words(true, Vec::new());
    let mounted = mounted_words;
    let counts = engine_counts;
    let (_, first, content) = mounted(&c.commit().unwrap()).expect("mounted");
    let before = counts(&c);
    let color = |c: &mut Core<FakeEngine>, id, color| {
        c.apply(style_op(id, &[("color", StyleValue::Str(color))]))
            .unwrap();
        c.commit().unwrap()
    };
    // A word fading in: a new color, the same span boundaries.
    let batch = color(&mut c, 14, "rgba(255, 0, 0, 0.5)");
    assert_eq!(batch.items.len(), 1, "only the text: {:?}", batch.items);
    let (text, layout, moved) = mounted(&batch).expect("the new text mounted");
    assert_eq!(text.spans[1].style.color, Color(0xff00_0080));
    assert!(Arc::ptr_eq(&layout.0, &first.0), "the layout drawn before");
    assert_eq!(moved, content);
    assert_eq!(counts(&c), before, "no typesetting, measuring or layout");
    // Its neighbors take its color: the three spans merge into one.
    color(&mut c, 12, "rgba(255, 0, 0, 0.5)");
    let batch = color(&mut c, 16, "rgba(255, 0, 0, 0.5)");
    let (text, layout, _) = mounted(&batch).expect("the new text mounted");
    assert_eq!(text.spans.len(), 1);
    assert!(Arc::ptr_eq(&layout.0, &first.0));
    assert_eq!(counts(&c), before);
    // A change of size is typeset again.
    c.apply(style_op(14, &[("fontSize", StyleValue::Number(20.0))]))
        .unwrap();
    let (_, layout, _) = mounted(&c.commit().unwrap()).expect("the new text mounted");
    assert!(!Arc::ptr_eq(&layout.0, &first.0));
    assert!(c.text_engine.prepares.get() > before.0);
}

#[test]
fn object_fit_is_a_style_classes_and_styles_share() {
    let mut c = core();
    let mut ops = image_ops(2, asset("asset:/a.png", &[]), None);
    ops.push(class_op(2, "object-contain"));
    apply(&mut c, ops);
    let fit = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Image {
                id: 2, resize_mode, ..
            } => Some(*resize_mode),
            _ => None,
        })
    };
    assert_eq!(fit(&c.commit().unwrap()), Some(ResizeMode::Contain));
    // The style wins over the class, as in CSS; CSS's `fill` stretches.
    apply(
        &mut c,
        vec![style_op(2, &[("objectFit", StyleValue::Str("fill"))])],
    );
    assert_eq!(fit(&c.commit().unwrap()), Some(ResizeMode::Stretch));
    // Unset, the class's again; without it the image's default.
    apply(&mut c, vec![style_op(2, &[])]);
    assert_eq!(fit(&c.commit().unwrap()), Some(ResizeMode::Contain));
    apply(&mut c, vec![class_op(2, "")]);
    assert_eq!(fit(&c.commit().unwrap()), Some(ResizeMode::Cover));
    let mut style = crate::Style::default();
    assert!(style.set("objectFit", StyleValue::Str("stretch")).is_err());
}

#[test]
fn leaf_styles_are_resolved() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            // Text with padding: the frame wraps the measured text.
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            style_op(2, &[("padding", StyleValue::Number(10.0))]),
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
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            // Empty leaf view: min size and aspect ratio still apply.
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(
                4,
                &[
                    ("width", StyleValue::Number(100.0)),
                    ("aspectRatio", StyleValue::Number(2.0)),
                    ("alignSelf", StyleValue::Str("flex-start")),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 4,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(5, &[("minHeight", StyleValue::Number(80.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 5,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 2).map(|f| f.size.height.0),
        Some(16.0 + 20.0)
    );
    let content = batch.items.iter().find_map(|i| match i {
        MountItem::Text { id: 2, content, .. } => Some(*content),
        _ => None,
    });
    assert_eq!(content, Some(rect(10.0, 10.0, 300.0, 16.0)));
    assert_eq!(
        frame_of(&batch, 4).map(|f| (f.size.width.0, f.size.height.0)),
        Some((100.0, 50.0))
    );
    assert_eq!(frame_of(&batch, 5).map(|f| f.size.height.0), Some(80.0));
}

#[test]
fn right_to_left_classes_stay_physical() {
    let mut c = core();
    // The surface is right to left before anything is made.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    view_with_classes(&mut c, 2, "flex-row w-[300px] h-[50px]");
    let n = |v: f32| StyleValue::Number(v);
    let mut ops = Vec::new();
    // `ml-*` is the left margin right to left too (CSS), and so is an inline
    // `marginLeft`; `ms-*` is the start.
    for (id, classes) in [
        (3, "w-[50px] h-[50px] ml-[10px]"),
        (4, "w-[50px] h-[50px] ms-[10px]"),
        (5, "w-[50px] h-[50px]"),
        (
            6,
            "absolute left-[5px] w-[20px] h-[20px] border-l-4 border-l-red-500 rounded-tl-lg",
        ),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(class_op(id, classes));
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    ops.push(style_op(5, &[("marginLeft", n(10.0))]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let x = |batch: &MountBatch, id| frame_of(batch, id).map(|f| f.origin.x.0);
    // The row runs from the right: 3 is the first, at the right edge, with
    // its margin on its left; 4 has its start margin on its right.
    assert_eq!(x(&batch, 3), Some(300.0 - 50.0));
    assert_eq!(x(&batch, 4), Some(300.0 - 60.0 - 10.0 - 50.0));
    assert_eq!(x(&batch, 5), Some(300.0 - 60.0 - 60.0 - 50.0));
    assert_eq!(x(&batch, 6), Some(5.0));
    let v = view_style_of(&batch, 6).unwrap();
    assert_eq!(v.borders.widths.left, px(4.0));
    assert_eq!(v.borders.widths.right, px(0.0));
    assert_eq!(v.borders.colors[3], Color(0xfb2c_36ff));
    // `rounded-tl-lg`: the tokens' `radius-lg`.
    assert_eq!(v.corner_radius.top_left, Some(px(16.0)));
    assert_eq!(v.corner_radius.top_right, None);
    // Back to left to right, the same.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(false),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(x(&batch, 3), Some(10.0));
    assert_eq!(x(&batch, 4), Some(60.0 + 10.0));
    // Where it was: no new frame.
    assert_eq!(x(&batch, 6), None);
    let v = view_style_of(&batch, 6).unwrap();
    assert_eq!(v.borders.widths.left, px(4.0));
    assert_eq!(v.corner_radius.top_left, Some(px(16.0)));
}

#[test]
fn space_classes_give_children_but_the_last_margins() {
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-row space-x-4 w-[300px] h-[20px]");
    let mut ops = Vec::new();
    for (id, classes) in [
        (3, "size-[20px]"),
        (4, "size-[20px] mr-1"),
        (5, "size-[20px]"),
    ] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(class_op(id, classes));
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    // A child with no classes gets it too.
    ops.push(Op::Create {
        id: 6,
        tag: Tag::View,
    });
    ops.push(style_op(
        6,
        &[
            ("width", StyleValue::Number(20.0)),
            ("height", StyleValue::Number(20.0)),
        ],
    ));
    ops.push(Op::Insert {
        parent: 2,
        child: 6,
        before: Some(5),
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let x = |batch: &MountBatch, id| frame_of(batch, id).map(|f| f.origin.x.0);
    // 3: 16 after it; 4: its own `mr-1` wins (4); 6: 16; 5 is last.
    assert_eq!(x(&batch, 3), Some(0.0));
    assert_eq!(x(&batch, 4), Some(36.0));
    assert_eq!(x(&batch, 6), Some(60.0));
    assert_eq!(x(&batch, 5), Some(96.0));
    // Appended: the last before gets its margin, the new one has none.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 7,
                tag: Tag::View,
            },
            class_op(7, "size-[20px]"),
            Op::Insert {
                parent: 2,
                child: 7,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(x(&batch, 7), Some(132.0));
    // The last one gone, the one before it is last again.
    c.apply(Op::Remove {
        parent: 2,
        child: 7,
    })
    .unwrap();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            class_op(8, "size-[20px]"),
        ],
    );
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 8,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(x(&batch, 8), Some(132.0));
    // Reversed, the margin is on the start side; without the class, none.
    c.apply(class_op(
        2,
        "flex-row space-x-4 space-x-reverse w-[300px] h-[20px]",
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(x(&batch, 3), Some(16.0));
    c.apply(class_op(2, "flex-row w-[300px] h-[20px]")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(x(&batch, 3), Some(0.0));
    assert_eq!(x(&batch, 6), Some(44.0));
}

#[test]
fn borders_and_rings_without_a_color_are_the_inherited_text_color() {
    let mut c = core();
    view_with_classes(&mut c, 2, "text-white");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            class_op(4, "border-2 ring"),
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            // Built apart, then inserted: the color reaches it through 3.
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(5, &[("borderWidth", StyleValue::Number(1.0))]),
            Op::Insert {
                parent: 2,
                child: 5,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let v = view_style_of(&batch, 4).unwrap();
    assert_eq!(v.borders.colors, [Color(0xffff_ffff); 4]);
    assert_eq!(
        v.effects.as_ref().unwrap().box_shadows[0].color,
        Color(0xffff_ffff)
    );
    // An inline style's border is too, as in CSS; a side whose color it sets
    // keeps that.
    assert_eq!(
        view_style_of(&batch, 5).unwrap().borders.colors,
        [Color(0xffff_ffff); 4]
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("borderWidth", StyleValue::Number(1.0)),
                    ("borderTopColor", StyleValue::Str("#0000ff")),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 6,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 6).unwrap().borders.colors,
        [
            Color(0x0000_ffff),
            Color(0xffff_ffff),
            Color(0xffff_ffff),
            Color(0xffff_ffff)
        ]
    );
    // The ancestor's color changes: so do the borders'.
    c.apply(class_op(2, "text-red-500")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 4).unwrap().borders.colors[0],
        Color(0xfb2c_36ff)
    );
    assert_eq!(
        view_style_of(&batch, 5).unwrap().borders.colors[0],
        Color(0xfb2c_36ff)
    );
    // Moved under a view of no color: black.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 4,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 4).unwrap().borders.colors[0],
        Color::BLACK
    );
}

#[test]
fn shadow_layers_without_a_color_are_the_text_color() {
    // CSS's `currentColor`: a layer that names no color takes the node's
    // text color, and follows it; one that names its color keeps it.
    let mut c = core();
    view_with_classes(&mut c, 2, "text-[#ff0000]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(
                3,
                &[("boxShadow", StyleValue::Str("0 2px 4px, 0 1px 1px #0000ff"))],
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let colors = |batch: &MountBatch| {
        view_style_of(batch, 3)
            .unwrap()
            .effects
            .unwrap()
            .box_shadows
            .iter()
            .map(|l| l.color)
            .collect::<Vec<_>>()
    };
    let batch = c.commit().unwrap();
    assert_eq!(colors(&batch), [Color(0xff00_00ff), Color(0x0000_ffff)]);
    c.apply(class_op(2, "text-[#00ff00]")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(colors(&batch), [Color(0x00ff_00ff), Color(0x0000_ffff)]);
}

#[test]
fn current_color_written_out_follows_the_text_color() {
    // `backgroundColor: "currentColor"` over a class's background, and a
    // gradient from it: the inherited text color, again when it changes.
    let mut c = core();
    view_with_classes(&mut c, 2, "text-[#ff0000]");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "bg-[#0000ff]"),
            style_op(
                3,
                &[
                    ("backgroundColor", StyleValue::Str("currentColor")),
                    (
                        "backgroundImage",
                        StyleValue::Str("linear-gradient(currentColor, #ffffff)"),
                    ),
                ],
            ),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let background = |batch: &MountBatch| {
        let style = view_style_of(batch, 3).unwrap();
        let stop = style.effects.unwrap().background_images[0].stops[0].color;
        (style.background_color, stop)
    };
    let batch = c.commit().unwrap();
    let red = Color(0xff00_00ff);
    assert_eq!(background(&batch), (red, red));
    c.apply(class_op(2, "text-[#00ff00]")).unwrap();
    let batch = c.commit().unwrap();
    let green = Color(0x00ff_00ff);
    assert_eq!(background(&batch), (green, green));
}

#[test]
fn state_styles_take_the_text_color_and_a_flex_row() {
    // `activeStyle={{ borderWidth: 2, display: "flex" }}` as `style` would.
    let mut c = core();
    view_with_classes(&mut c, 2, "text-[#ff0000]");
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::ActiveStyle(patch(&[
                ("borderWidth", StyleValue::Number(2.0)),
                ("display", StyleValue::Str("flex")),
            ])),
        }],
    );
    c.commit();
    c.set_states(2, crate::tailwind::state::PRESSED);
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.colors, [Color(0xff00_00ff); 4]);
}

#[test]
fn classes_style_views_and_inline_styles_win() {
    let mut c = core();
    view_with_classes(&mut c, 2, "w-20 h-10 p-2 bg-blue-500 rounded-lg");
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).unwrap().size.width.0, 80.0);
    let v = view_style_of(&batch, 2).unwrap();
    assert_eq!(v.background_color, Color(0x2b7f_ffff));
    // The tokens' `radius-lg`.
    assert_eq!(v.border_radius, px(16.0));
    // The inline style applies over the classes, and survives a class change.
    c.apply(style_op(
        2,
        &[("backgroundColor", StyleValue::Str("#ff0000"))],
    ))
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0xff00_00ff)
    );
    c.apply(class_op(2, "w-24 h-10 bg-green-500")).unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 2).unwrap().size.width.0, 96.0);
    let v = view_style_of(&batch, 2).unwrap();
    assert_eq!(v.background_color, Color(0xff00_00ff));
    assert_eq!(v.border_radius, px(0.0));
    // Same classes again: nothing to do.
    c.apply(class_op(2, "w-24 h-10 bg-green-500")).unwrap();
    assert!(c.commit().is_none());
}

#[test]
fn important_classes_win_over_inline_styles() {
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "!bg-blue-500 translate-x-2 !scale-150 opacity-50",
    );
    c.apply(style_op(
        2,
        &[
            ("backgroundColor", StyleValue::Str("#ff0000")),
            ("opacity", StyleValue::Number(0.8)),
        ],
    ))
    .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.background_color, Color(0x2b7f_ffff));
    // Not important: the inline style wins.
    assert_eq!(v.opacity, 0.8);
    // The important scale still composes with the plain translation.
    let mut expected = crate::Transform::default();
    let _ = expected.push(crate::TransformKind::TranslateX, 8.0);
    let _ = expected.push(crate::TransformKind::Scale, 1.5);
    assert_eq!(v.transform, expected);
}

#[test]
fn inline_styles_resolve_longhands_whatever_their_order() {
    use crate::effects::Keyframes;
    let mut c = core();
    view_with_classes(&mut c, 2, "border-t-4 outline-2 animate-spin");
    // The inline style applies over the classes: its shorthand wins over a
    // class's longhand, its `none` over a class's width, its duration
    // changes the class's animation.
    c.apply(style_op(
        2,
        &[
            ("borderWidth", StyleValue::Number(1.0)),
            ("outlineStyle", StyleValue::Str("none")),
            ("animationDuration", StyleValue::Number(500.0)),
        ],
    ))
    .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.widths.to_array().map(|w| w.0), [1.0; 4]);
    assert!(!v.outline.is_visible());
    let a = v.animation.unwrap();
    assert_eq!((a.keyframes, a.duration), (Keyframes::Spin, 500.0));
    // In one object the longhand wins, also when the classes change.
    c.apply(style_op(
        2,
        &[
            ("borderTopWidth", StyleValue::Number(5.0)),
            ("borderWidth", StyleValue::Number(2.0)),
            ("animationIterationCount", StyleValue::Number(2.0)),
            ("animationName", StyleValue::Str("pulse")),
        ],
    ))
    .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(
        v.borders.widths.to_array().map(|w| w.0),
        [5.0, 2.0, 2.0, 2.0]
    );
    assert_eq!(v.outline.width, px(2.0));
    c.apply(class_op(2, "border-t-8")).unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(
        v.borders.widths.to_array().map(|w| w.0),
        [5.0, 2.0, 2.0, 2.0]
    );
    assert!(!v.outline.is_visible());
    let a = v.animation.unwrap();
    assert_eq!((a.keyframes, a.iterations), (Keyframes::Pulse, Some(2)));
    // A longhand left out: the shorthand shows again.
    c.apply(style_op(2, &[("borderWidth", StyleValue::Number(2.0))]))
        .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(v.borders.widths.to_array().map(|w| w.0), [2.0; 4]);
    assert_eq!(v.animation, None);
}

#[test]
fn replacing_and_releasing_breakpoint_classes_keeps_other_views_responsive() {
    let mut c = core();
    c.set_viewport(size_pt(520.0, 600.0));
    view_with_classes(&mut c, 2, "md:bg-black");
    view_with_classes(&mut c, 3, "bg-white");
    c.commit();
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
            class_op(3, "bg-white md:bg-black"),
        ],
    );
    c.commit();
    c.set_viewport(size_pt(1024.0, 600.0));
    let wide = c.commit().unwrap();
    assert_eq!(
        view_style_of(&wide, 3).unwrap().background_color,
        Color(0x0000_00ff)
    );
    c.apply(class_op(3, "bg-white")).unwrap();
    let plain = c.commit().unwrap();
    assert_eq!(
        view_style_of(&plain, 3).unwrap().background_color,
        Color(0xffff_ffff)
    );
    c.set_viewport(size_pt(520.0, 600.0));
    assert!(
        c.commit()
            .as_ref()
            .and_then(|b| view_style_of(b, 3))
            .is_none()
    );
}

#[test]
fn dark_mode_and_breakpoints_restyle_natively() {
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white dark:bg-black p-2 md:p-8");
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0xffff_ffff)
    );
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0x0000_00ff)
    );
    // A wide window crosses `md`: the padding changes, the child moves.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).unwrap().origin.x.0, 8.0);
    c.set_viewport(size_pt(1024.0, 768.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).unwrap().origin.x.0, 32.0);
}

#[test]
fn active_style_applies_while_pressed_and_not_disabled() {
    use crate::{StyleValue as V, tailwind::state};
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white");
    apply(
        &mut c,
        vec![
            // The inline style is under it.
            Op::SetStyle {
                id: 2,
                style: Box::default(),
                patch: {
                    let mut s = crate::Style::default();
                    let mut p = crate::StylePatch::default();
                    p.set(&mut s, "opacity", V::Number(0.9)).unwrap();
                    p
                },
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ActiveStyle(patch(&[
                    ("backgroundColor", V::Str("#dddddd")),
                    ("opacity", V::Number(0.5)),
                ])),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::DisabledStyle(patch(&[("opacity", V::Number(0.3))])),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states } if *states == state::PRESSED
    )));
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.9);
    c.set_states(2, state::PRESSED);
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, 2).unwrap();
    assert_eq!(style.background_color, Color(0xdddd_ddff));
    assert_eq!(style.opacity, 0.5);
    c.set_states(2, 0);
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, 2).unwrap();
    assert_eq!(style.background_color, Color(0xffff_ffff));
    assert_eq!(style.opacity, 0.9);
    // Disabled: no active style, the disabled one.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::Disabled(true)),
        }],
    );
    c.set_states(2, state::PRESSED);
    let batch = c.commit().unwrap();
    let style = view_style_of(&batch, 2).unwrap();
    assert_eq!(style.background_color, Color(0xffff_ffff));
    assert_eq!(style.opacity, 0.3);
    // Removed: the classes alone.
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Native(NativeProp::Disabled(false)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ActiveStyle(None),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0xffff_ffff)
    );
}

#[test]
fn expanded_style_follows_the_accessibility_state() {
    use crate::{AccessibilityProp, AccessibilityState, StyleValue as V};
    // A popover's trigger: styled while its popup is open, its chevron by
    // its group's state.
    let mut c = core();
    view_with_classes(&mut c, 2, "group bg-zinc-200 aria-expanded:bg-emerald-500");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-4 w-4 group-aria-expanded:translate-x-4"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let state = |expanded| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
            expanded,
            ..AccessibilityState::default()
        })),
    };
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::ExpandedStyle(patch(&[("opacity", V::Number(0.7))])),
            },
            state(Some(true)),
        ],
    );
    let batch = c.commit().unwrap();
    let trigger = view_style_of(&batch, 2).unwrap();
    assert_eq!(trigger.background_color, Color(0x00bc_7dff));
    assert_eq!(trigger.opacity, 0.7);
    assert_eq!(
        view_style_of(&batch, 3).unwrap().transform.ops()[0].value,
        16.0
    );
    // The platform never tracks it.
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states } if states & crate::tailwind::state::EXPANDED != 0
    )));
    // Collapsed (`Some(false)`) is not expanded.
    apply(&mut c, vec![state(Some(false))]);
    let batch = c.commit().unwrap();
    let trigger = view_style_of(&batch, 2).unwrap();
    assert_eq!(trigger.background_color, Color(0xe4e4_e7ff));
    assert_eq!(trigger.opacity, 1.0);
    assert!(view_style_of(&batch, 3).unwrap().transform.ops().is_empty());
}

#[test]
fn pressed_style_and_aria_variants_follow_the_accessibility_state() {
    use crate::{AccessibilityProp, AccessibilityState, Checked, StyleValue as V};
    // A toggle button: styled while on, its icon by its group's state;
    // `aria-busy:`, `aria-checked:` and `aria-selected:` as Tailwind has
    // them.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "group bg-zinc-200 aria-pressed:bg-emerald-500 aria-busy:rounded-[1px] \
         aria-checked:rounded-[2px] aria-selected:rounded-[3px]",
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-4 w-4 group-aria-pressed:translate-x-4"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::PressedStyle(patch(&[("opacity", V::Number(0.7))])),
            },
        ],
    );
    let state = |s: AccessibilityState| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::State(s)),
    };
    let pressed = |pressed| AccessibilityState {
        pressed,
        ..AccessibilityState::default()
    };
    apply(&mut c, vec![state(pressed(Some(Checked::True)))]);
    let batch = c.commit().unwrap();
    let toggle = view_style_of(&batch, 2).unwrap();
    assert_eq!(toggle.background_color, Color(0x00bc_7dff));
    assert_eq!(toggle.opacity, 0.7);
    assert_eq!(
        view_style_of(&batch, 3).unwrap().transform.ops()[0].value,
        16.0
    );
    // The platform never tracks it.
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states }
            if states & crate::tailwind::state::ACCESSIBILITY != 0
    )));
    // Mixed is not pressed, nor is off.
    for off in [Some(Checked::Mixed), Some(Checked::False), None] {
        apply(&mut c, vec![state(pressed(off))]);
        let batch = c.commit().unwrap();
        let toggle = view_style_of(&batch, 2).unwrap();
        assert_eq!(toggle.background_color, Color(0xe4e4_e7ff), "{off:?}");
        assert_eq!(toggle.opacity, 1.0, "{off:?}");
        apply(&mut c, vec![state(pressed(Some(Checked::True)))]);
        c.commit().unwrap();
    }
    // The `aria-*` variants of the other states, later ones winning.
    for (s, radius) in [
        (
            AccessibilityState {
                busy: true,
                ..AccessibilityState::default()
            },
            1.0,
        ),
        (
            AccessibilityState {
                busy: true,
                checked: Some(Checked::True),
                ..AccessibilityState::default()
            },
            2.0,
        ),
        (
            AccessibilityState {
                busy: true,
                checked: Some(Checked::True),
                selected: true,
                ..AccessibilityState::default()
            },
            3.0,
        ),
        // `aria-checked:` is `checked` true, never mixed.
        (
            AccessibilityState {
                checked: Some(Checked::Mixed),
                ..AccessibilityState::default()
            },
            0.0,
        ),
    ] {
        apply(&mut c, vec![state(s)]);
        let batch = c.commit().unwrap();
        let style = view_style_of(&batch, 2).expect("restyled");
        assert_eq!(style.border_radius, px(radius), "{s:?}");
    }
}

/// An invalid field takes its `aria-invalid:` classes, as Tailwind's
/// `&[aria-invalid="true"]`, while its accessibility state says so; the
/// core sets the state, the platform never reports it.
#[test]
fn aria_invalid_classes_follow_the_accessibility_state() {
    use crate::{AccessibilityProp, AccessibilityState};
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white aria-invalid:bg-black");
    let state = |invalid| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::State(AccessibilityState {
            invalid,
            ..AccessibilityState::default()
        })),
    };
    apply(&mut c, vec![state(true)]);
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0x0000_00ff)
    );
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states }
            if states & crate::tailwind::state::INVALID != 0
    )));
    apply(&mut c, vec![state(false)]);
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0xffff_ffff)
    );
}

#[test]
fn checked_style_follows_the_accessibility_state() {
    use crate::{AccessibilityProp, AccessibilityState, Checked, StyleValue as V};
    // A switch: the track by its checked state, the thumb by its group's.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "group bg-zinc-200 checked:bg-emerald-500 selected:opacity-50",
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-4 w-4 group-checked:translate-x-4"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let state = |checked, selected| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
            checked,
            selected,
            ..AccessibilityState::default()
        })),
    };
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::CheckedStyle(patch(&[("opacity", V::Number(0.7))])),
            },
            state(Some(Checked::True), false),
        ],
    );
    let batch = c.commit().unwrap();
    let track = view_style_of(&batch, 2).unwrap();
    assert_eq!(track.background_color, Color(0x00bc_7dff));
    assert_eq!(track.opacity, 0.7);
    assert_eq!(
        view_style_of(&batch, 3).unwrap().transform.ops()[0].value,
        16.0
    );
    // The platform never tracks it.
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states } if states & crate::tailwind::state::CHECKED != 0
    )));
    // Mixed is not checked; selected changing with it is applied too.
    apply(&mut c, vec![state(Some(Checked::Mixed), true)]);
    let batch = c.commit().unwrap();
    let track = view_style_of(&batch, 2).unwrap();
    assert_eq!(track.background_color, Color(0xe4e4_e7ff));
    assert_eq!(track.opacity, 0.5);
    assert!(view_style_of(&batch, 3).unwrap().transform.ops().is_empty());
}

#[test]
fn indeterminate_style_follows_the_accessibility_state() {
    use crate::{AccessibilityProp, AccessibilityState, Checked, StyleValue as V};
    // A checkbox: the box by its mixed state, the mark by its group's.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "group bg-zinc-200 checked:bg-emerald-500 indeterminate:bg-black",
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-4 w-4 group-indeterminate:opacity-50"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let state = |checked| Op::SetProp {
        id: 2,
        prop: Prop::Accessibility(AccessibilityProp::State(crate::AccessibilityState {
            checked,
            ..AccessibilityState::default()
        })),
    };
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::IndeterminateStyle(patch(&[("opacity", V::Number(0.7))])),
            },
            state(Some(Checked::Mixed)),
        ],
    );
    let batch = c.commit().unwrap();
    let mixed = view_style_of(&batch, 2).unwrap();
    assert_eq!(mixed.background_color, Color(0x0000_00ff));
    assert_eq!(mixed.opacity, 0.7);
    assert_eq!(view_style_of(&batch, 3).unwrap().opacity, 0.5);
    // The platform never tracks it.
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates { id: 2, states }
            if states & crate::tailwind::state::INDETERMINATE != 0
    )));
    // Checked is not indeterminate.
    apply(&mut c, vec![state(Some(Checked::True))]);
    let batch = c.commit().unwrap();
    let checked = view_style_of(&batch, 2).unwrap();
    assert_eq!(checked.background_color, Color(0x00bc_7dff));
    assert_eq!(checked.opacity, 1.0);
    assert_eq!(view_style_of(&batch, 3).unwrap().opacity, 1.0);
}

#[test]
fn projected_states_style_a_part_without_its_accessibility() {
    use crate::tailwind::state;
    // A switch's thumb: styled by the switch's value and disabled state,
    // with no accessibility state or listeners of its own.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "h-4 w-4 checked:translate-x-4 disabled:opacity-50",
    );
    let projected = |states| Op::SetProp {
        id: 2,
        prop: Prop::ProjectedStates(states),
    };
    apply(&mut c, vec![projected(state::CHECKED | state::DISABLED)]);
    let batch = c.commit().unwrap();
    let thumb = view_style_of(&batch, 2).unwrap();
    assert_eq!(thumb.transform.ops()[0].value, 16.0);
    assert_eq!(thumb.opacity, 0.5);
    assert!(
        !batch.items.iter().any(|i| matches!(
            i,
            MountItem::ViewProps { id: 2, .. } | MountItem::Events { id: 2, .. }
        )),
        "{:?}",
        batch.items
    );
    apply(&mut c, vec![projected(0)]);
    let batch = c.commit().unwrap();
    let thumb = view_style_of(&batch, 2).unwrap();
    assert!(thumb.transform.ops().is_empty());
    assert_eq!(thumb.opacity, 1.0);
}

#[test]
fn projected_data_attributes_style_a_part_and_the_group_inside_it() {
    // A calendar's day at the start of a range: its own `data-*:` classes,
    // and its content's `group-data-*:` ones.
    let mut c = core();
    view_with_classes(
        &mut c,
        2,
        "group bg-white data-range-start:bg-black data-range-start:data-range-end:opacity-50",
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-4 w-4 group-data-range-start:translate-x-4"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    c.commit();
    let data = |names: &[&'static str]| Op::SetProp {
        id: 2,
        prop: Prop::ProjectedData(names.into()),
    };
    apply(&mut c, vec![data(&["range-start"])]);
    let batch = c.commit().unwrap();
    let day = view_style_of(&batch, 2).unwrap();
    assert_eq!(day.background_color, Color(0x0000_00ff));
    assert_eq!(day.opacity, 1.0);
    assert_eq!(
        view_style_of(&batch, 3).unwrap().transform.ops()[0].value,
        16.0
    );
    // Nothing for screen readers or listeners.
    assert!(
        !batch.items.iter().any(|i| matches!(
            i,
            MountItem::ViewProps { .. } | MountItem::Events { .. } | MountItem::TrackStates { .. }
        )),
        "{:?}",
        batch.items
    );
    // Both: the rule needing both applies.
    apply(&mut c, vec![data(&["range-end", "range-start"])]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    // None: back to its own, and the content's.
    apply(&mut c, vec![data(&[])]);
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0xffff_ffff)
    );
    assert!(view_style_of(&batch, 3).unwrap().transform.ops().is_empty());
}

#[test]
fn projected_data_attributes_no_class_reads_send_nothing() {
    // A view whose classes read no attribute (and that is no group), and
    // one without classes: their attributes change nothing on screen.
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white hover:bg-black");
    apply(
        &mut c,
        vec![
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
    c.commit();
    for names in [&["range-start"][..], &["range-start", "today"], &[]] {
        apply(
            &mut c,
            [2, 4]
                .map(|id| Op::SetProp {
                    id,
                    prop: Prop::ProjectedData(names.into()),
                })
                .into(),
        );
        let items = c.commit().map(|b| b.items).unwrap_or_default();
        assert!(items.is_empty(), "{names:?}: {items:?}");
    }
}

#[test]
fn styles_clamp_cut_and_select_texts_and_say_which_views_take_touches() {
    let mut c = Core::new(crate::text::ApproxTextEngine, size_pt(320.0, 480.0));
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
        Op::SetStyle {
            id: 2,
            style: style(&[
                ("numberOfLines", StyleValue::Number(2.0)),
                ("textOverflow", StyleValue::Str("ellipsis-middle")),
                ("userSelect", StyleValue::Str("text")),
            ]),
            patch: Default::default(),
        },
        Op::CreateText {
            id: 3,
            text: "Hello world".into(),
        },
        insert(2, 3),
        insert(ROOT_ID, 2),
        // React Native's `box-none`: the view takes no touches, the ones in
        // it do (it is not inherited).
        Op::Create {
            id: 4,
            tag: Tag::View,
        },
        Op::SetStyle {
            id: 4,
            style: style(&[("pointerEvents", StyleValue::Str("box-none"))]),
            patch: Default::default(),
        },
        Op::Create {
            id: 6,
            tag: Tag::View,
        },
        insert(4, 6),
        insert(ROOT_ID, 4),
    ];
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
    assert_eq!(text.max_lines, 2);
    assert_eq!(text.ellipsize, crate::EllipsizeMode::Middle);
    assert_eq!(text.selectable, Some(true));
    let pointer = |id| {
        batch.items.iter().find_map(|i| match i {
            MountItem::ViewProps { id: i, props } if *i == id => Some(props.pointer_events),
            _ => None,
        })
    };
    assert_eq!(pointer(4), Some(crate::PointerEvents::BoxNone));
    assert_eq!(pointer(6), None);
}

/// The alignment classes lay out as their Tailwind CSS declarations do in
/// a browser.
#[test]
fn alignment_classes_lay_out_as_in_a_browser() {
    let yh = |r: Bounds<Points>| (r.origin.y.0, r.size.height.0);
    let grid = "grid grid-cols-2 w-[300px] h-[200px]";
    // Unset (`normal`) and `content-normal`: the auto rows stretch.
    let f = class_frames(grid, &["", "", ""]);
    assert_eq!((yh(f[0]), yh(f[2])), ((0.0, 100.0), (100.0, 100.0)));
    let f = class_frames(&format!("{grid} content-normal"), &["", "", ""]);
    assert_eq!(yh(f[2]), (100.0, 100.0));
    // `content-start` (`align-content: flex-start`) packs them at the start.
    let f = class_frames(&format!("{grid} content-start"), &["h-5", "", "h-8"]);
    assert_eq!((yh(f[0]), yh(f[2])), ((0.0, 20.0), (20.0, 32.0)));
    // `justify-normal` stretches auto columns; `place-content-start`
    // packs both axes.
    let free = "grid w-[300px] h-[200px]";
    let f = class_frames(&format!("{free} justify-normal"), &[""]);
    assert_eq!((f[0].size.width.0, f[0].size.height.0), (300.0, 200.0));
    let f = class_frames(&format!("{free} place-content-start"), &[""]);
    assert_eq!((f[0].size.width.0, f[0].size.height.0), (0.0, 0.0));
    let f = class_frames(&format!("{free} place-content-end"), &["w-10 h-5"]);
    assert_eq!((f[0].origin.x.0, f[0].origin.y.0), (260.0, 180.0));
    // Items: `place-items-end`, `justify-items-start`.
    let cells = "grid grid-cols-[100px] grid-rows-[40px] w-[300px]";
    let f = class_frames(&format!("{cells} place-items-end"), &["w-10 h-5"]);
    assert_eq!((f[0].origin.x.0, f[0].origin.y.0), (60.0, 20.0));
    let f = class_frames(&format!("{cells} justify-items-start"), &["w-10"]);
    assert_eq!((f[0].origin.x.0, f[0].size.height.0), (0.0, 40.0));

    // Flex containers: unset keeps React Native's `flex-start` for wrapped
    // lines, as before; `content-start` is the same, and `content-normal`
    // stretches the lines, as CSS's `normal` does there.
    let flex = "flex flex-wrap w-[300px] h-[200px]";
    let lines = ["w-[200px]", "w-[200px]"];
    let f = class_frames(flex, &lines);
    assert_eq!((yh(f[0]), yh(f[1])), ((0.0, 0.0), (0.0, 0.0)));
    let f = class_frames(&format!("{flex} content-start"), &lines);
    assert_eq!((yh(f[0]), yh(f[1])), ((0.0, 0.0), (0.0, 0.0)));
    let f = class_frames(&format!("{flex} content-normal"), &lines);
    assert_eq!((yh(f[0]), yh(f[1])), ((0.0, 100.0), (100.0, 100.0)));
    // `justify-normal` is `flex-start` in a flex container.
    let f = class_frames("flex w-[300px] justify-normal", &["w-10"]);
    assert_eq!(f[0].origin.x.0, 0.0);
}

#[test]
fn styles_that_read_the_keyboard_height_move_with_the_keyboard() {
    // An app that reads `keyboardFrame()` (not `env()`) restyles in the
    // commit the keyboard's change starts.
    let keyboard_curve = |batch: &MountBatch| {
        matches!(
            &batch.items[0],
            MountItem::LayoutAnimation(crate::LayoutAnimation {
                update: Some(t), .. }) if t.curve == crate::LayoutCurve::Keyboard && t.duration_ms == 250.0
        )
    };
    let mut c = core();
    c.set_environment(env_with_keyboard(0.0, 250.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(2, &[("height", StyleValue::Number(100.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(!keyboard_curve(&batch));

    // The keyboard shows; the app shrinks its view by its height.
    c.set_environment(env_with_keyboard(40.0, 250.0));
    apply(
        &mut c,
        vec![style_op(2, &[("height", StyleValue::Number(60.0))])],
    );
    let batch = c.commit().unwrap();
    assert!(keyboard_curve(&batch), "{:?}", batch.items);

    // A later change of the app's own does not.
    apply(
        &mut c,
        vec![style_op(2, &[("height", StyleValue::Number(50.0))])],
    );
    let batch = c.commit().unwrap();
    assert!(!keyboard_curve(&batch), "{:?}", batch.items);

    // An animation the app configured for the commit wins.
    c.set_environment(env_with_keyboard(0.0, 250.0));
    let spring = crate::LayoutAnimation {
        create: None,
        update: Some(crate::LayoutTransition {
            curve: crate::LayoutCurve::EaseIn,
            property: crate::LayoutProperty::Opacity,
            duration_ms: 100.0,
            delay_ms: 0.0,
        }),
        delete: None,
    };
    apply(
        &mut c,
        vec![
            Op::Command {
                id: ROOT_ID,
                command: Command::LayoutAnimation(spring),
            },
            style_op(2, &[("height", StyleValue::Number(100.0))]),
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        matches!(&batch.items[0], MountItem::LayoutAnimation(a) if *a == spring),
        "{:?}",
        batch.items
    );
}

#[test]
fn style_constants_match_default() {
    assert_eq!(
        crate::style::ViewStyle::DEFAULT,
        crate::style::ViewStyle::default()
    );
    assert_eq!(
        crate::style::TextStyle::DEFAULT,
        crate::style::TextStyle::default()
    );
}
