use super::*;

#[test]
fn recolored_ranges_are_the_characters_drawn_otherwise() {
    let style = ResolvedTextStyle::default();
    let red = ResolvedTextStyle {
        color: Color(0xff00_00ff),
        ..style
    };
    let bold = ResolvedTextStyle {
        font_weight: 700,
        ..style
    };
    let text = |words: &[(&str, ResolvedTextStyle)]| {
        let mut t = AttributedText::default();
        for &(w, s) in words {
            t.push(w, s);
        }
        t
    };
    let words = |styles: [ResolvedTextStyle; 5]| {
        text(&[
            ("one ", styles[0]),
            ("two ", styles[1]),
            ("three ", styles[2]),
            ("four ", styles[3]),
            ("five", styles[4]),
        ])
    };
    // The ranges, written as pairs.
    let ranges = |pairs: &[(u32, u32)]| Some(pairs.iter().map(|&(a, b)| a..b).collect::<Vec<_>>());
    let plain = words([style; 5]);
    // Nothing drawn otherwise, however the spans split.
    assert_eq!(plain.recolored_ranges(&plain), ranges(&[]));
    let same = text(&[("one two ", style), ("three four five", style)]);
    assert_eq!(plain.recolored_ranges(&same), ranges(&[]));
    // A word shown: its characters; neighbors join into one range.
    let fading = words([style, style, style, red.hide(), red.hide()]);
    assert_eq!(fading.recolored_ranges(&plain), ranges(&[(14, 23)]));
    let started = words([style, style, style, red, red.hide()]);
    assert_eq!(fading.recolored_ranges(&started), ranges(&[(14, 19)]));
    // Apart: two ranges, either way round.
    let apart = words([red, style, style, red, style]);
    assert_eq!(plain.recolored_ranges(&apart), ranges(&[(0, 4), (14, 19)]));
    assert_eq!(apart.recolored_ranges(&plain), ranges(&[(0, 4), (14, 19)]));
    // Spans that start and end elsewhere in the two texts.
    let halves = text(&[("one two th", red), ("ree four five", style)]);
    assert_eq!(plain.recolored_ranges(&halves), ranges(&[(0, 10)]));
    // Anything else changed: not a recoloring.
    assert_eq!(
        plain.recolored_ranges(&words([style, bold, style, style, style])),
        None
    );
    assert_eq!(plain.recolored_ranges(&text(&[("one", style)])), None);
}

#[test]
fn image_uses_natural_size_and_aspect_ratio() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Image,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Source(Some(ImageSource {
                    uri: "asset:/logo.png".into(),
                    size: Some(size_pt(200.0, 100.0)),
                    scales: ImageScales::NONE,
                    data: None,
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 3,
                tag: Tag::Image,
            },
            style_op(
                3,
                &[
                    ("width", StyleValue::Number(50.0)),
                    ("alignSelf", StyleValue::Str("flex-start")),
                ],
            ),
            Op::SetProp {
                id: 3,
                prop: Prop::Source(Some(ImageSource {
                    uri: "asset:/logo.png".into(),
                    size: Some(size_pt(200.0, 100.0)),
                    scales: ImageScales::NONE,
                    data: None,
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Create {
            id: 2,
            kind: ViewKind::Image
        }
    )));
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Image {
            id: 2,
            source: Some(_),
            ..
        }
    )));
    // Stretched to the column width, height from the aspect ratio.
    assert_eq!(
        frame_of(&batch, 2).map(|f| (f.size.width.0, f.size.height.0)),
        Some((320.0, 160.0))
    );
    assert_eq!(
        frame_of(&batch, 3).map(|f| (f.size.width.0, f.size.height.0)),
        Some((50.0, 25.0))
    );
}

/// A declared image size that is no size has no intrinsic aspect ratio:
/// the image measures as empty where its style sets no size rather than
/// feeding NaN or infinite dimensions into layout.
#[test]
fn invalid_declared_image_sizes_have_no_intrinsic_size() {
    for (width, height) in [
        (0.0, 10.0),
        (10.0, 0.0),
        (-1.0, 10.0),
        (10.0, -1.0),
        (f32::NAN, 10.0),
        (10.0, f32::NAN),
        (f32::INFINITY, 10.0),
        (10.0, f32::NEG_INFINITY),
        (1e38, 1e-38),
        (1e-38, 1e38),
    ] {
        let mut c = core();
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Image,
                },
                style_op(2, &[("alignSelf", StyleValue::Str("flex-start"))]),
                Op::SetProp {
                    id: 2,
                    prop: Prop::Source(Some(ImageSource {
                        uri: "asset:/logo.png".into(),
                        size: Some(size_pt(width, height)),
                        scales: ImageScales::NONE,
                        data: None,
                    })),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
            ],
        );
        let batch = c.commit().unwrap();
        assert_eq!(
            frame_of(&batch, 2).map(|f| (f.size.width.0, f.size.height.0)),
            Some((0.0, 0.0)),
            "{width}x{height}"
        );
    }
}

#[test]
fn object_position_reaches_the_image_item_only() {
    let mut c = core();
    let mut ops = image_ops(2, asset("asset:/a.png", &[]), None);
    ops.push(style_op(2, &[("objectPosition", StyleValue::Str("top"))]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let position = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Image { id: 2, options, .. } => Some(options.position),
            _ => None,
        })
    };
    let top = crate::style::ObjectPosition::parse("top").unwrap();
    assert_eq!(position(&batch), Some(top));
    // A change sends the image again, and no view style.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[("objectPosition", StyleValue::Str("right 10px bottom 0"))],
        )],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        position(&batch),
        crate::style::ObjectPosition::parse("right 10px bottom 0")
    );
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "{:?}",
        batch.items
    );
    // An invalid value is rejected, not misread.
    let mut style = crate::Style::default();
    assert!(
        style
            .set("objectPosition", StyleValue::Str("left 10px top"))
            .is_err()
    );
}

#[test]
fn image_rendering_reaches_the_image_item_only() {
    let mut c = core();
    let mut ops = image_ops(2, asset("asset:/a.png", &[]), None);
    ops.push(style_op(
        2,
        &[("imageRendering", StyleValue::Str("pixelated"))],
    ));
    apply(&mut c, ops);
    let options = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Image { id: 2, options, .. } => Some(options.clone()),
            _ => None,
        })
    };
    let first = options(&c.commit().unwrap()).expect("an image item");
    assert!(first.rendering.is_pixelated());
    // A change of rendering sends the image again, and no view style.
    apply(
        &mut c,
        vec![style_op(2, &[("imageRendering", StyleValue::Str("auto"))])],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        options(&batch).map(|o| o.rendering),
        Some(crate::ImageRendering::Auto)
    );
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewStyle { .. })),
        "{:?}",
        batch.items
    );
}

/// An image smaller than its natural size is drawn inside its box, so it
/// adds nothing to the scrollable extent of a scroll view around it: a
/// 24 point icon in a 14 point box at the end of a fitting menu left the
/// menu 3 points to scroll.
#[test]
fn a_sized_image_does_not_overflow_its_scroll_view() {
    let extent = |natural: Size<Points>, boxed: (f32, f32), fit: Option<&'static str>| {
        let mut c = core();
        let mut image = vec![
            ("width", StyleValue::Number(boxed.0)),
            ("height", StyleValue::Number(boxed.1)),
            ("alignSelf", StyleValue::Str("flex-start")),
        ];
        if let Some(fit) = fit {
            image.push(("objectFit", StyleValue::Str(fit)));
        }
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 2,
                    tag: Tag::Scroll,
                },
                style_op(
                    2,
                    &[
                        ("width", StyleValue::Number(boxed.0)),
                        ("height", StyleValue::Number(boxed.1)),
                        ("alignSelf", StyleValue::Str("flex-start")),
                    ],
                ),
                Op::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                Op::Create {
                    id: 3,
                    tag: Tag::Image,
                },
                style_op(3, &image),
                Op::SetProp {
                    id: 3,
                    prop: Prop::Source(Some(ImageSource {
                        uri: "asset:/icon.svg".into(),
                        size: Some(natural),
                        scales: ImageScales::NONE,
                        data: None,
                    })),
                },
                Op::Insert {
                    parent: 2,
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
                MountItem::ScrollContent { id: 2, size } => Some((size.width.0, size.height.0)),
                _ => None,
            })
            .expect("the scroll view's content size")
    };
    assert_eq!(
        extent(size_pt(24.0, 24.0), (14.0, 14.0), None),
        (14.0, 14.0)
    );
    assert_eq!(
        extent(size_pt(48.0, 24.0), (20.0, 10.0), None),
        (20.0, 10.0)
    );
    // Cropped fits draw inside the box too.
    for fit in ["cover", "none"] {
        assert_eq!(
            extent(size_pt(200.0, 100.0), (30.0, 40.0), Some(fit)),
            (30.0, 40.0),
            "{fit}"
        );
    }
    // A box larger than the image is the extent itself.
    assert_eq!(
        extent(size_pt(24.0, 24.0), (60.0, 50.0), None),
        (60.0, 50.0)
    );
}

/// Without a native header, a screen's `header` slot is as wide as the
/// screen whatever it holds: a long one-line title shrinks instead of
/// pushing the header, and the button after it, past the window's edge.
#[test]
fn a_drawn_header_is_as_wide_as_the_screen() {
    let mut c = core();
    c.set_header_heights(crate::NO_NATIVE_HEADER.0, crate::NO_NATIVE_HEADER.1);
    let square = |id| {
        style_op(
            id,
            &[
                ("width", StyleValue::Number(44.0)),
                ("height", StyleValue::Number(44.0)),
                ("flexShrink", StyleValue::Number(0.0)),
            ],
        )
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let mut ops = vec![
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
        style_op(6, &[("flexDirection", StyleValue::Str("row"))]),
        Op::Create {
            id: 8,
            tag: Tag::View,
        },
        square(8),
        Op::Create {
            id: 10,
            tag: Tag::View,
        },
        style_op(
            10,
            &[
                ("flex", StyleValue::Number(1.0)),
                ("minWidth", StyleValue::Number(0.0)),
            ],
        ),
        Op::Create {
            id: 12,
            tag: Tag::Text,
        },
        style_op(12, &[("numberOfLines", StyleValue::Number(1.0))]),
        Op::CreateText {
            id: 13,
            text: "a title far too long to fit on one line of the header".repeat(2),
        },
        Op::Create {
            id: 14,
            tag: Tag::View,
        },
        square(14),
        Op::Create {
            id: 16,
            tag: Tag::View,
        },
        style_op(16, &[("flex", StyleValue::Number(1.0))]),
    ];
    ops.extend([
        insert(12, 13),
        insert(10, 12),
        insert(6, 8),
        insert(6, 10),
        insert(6, 14),
        insert(4, 6),
        insert(3, 4),
        insert(3, 16),
        insert(2, 3),
        insert(ROOT_ID, 2),
    ]);
    apply(&mut c, ops);
    let mut frames = std::collections::HashMap::new();
    for width in [320.0, 360.0, 600.0] {
        c.set_viewport(size_pt(width, 480.0));
        let batch = c.commit().unwrap();
        for item in &batch.items {
            if let MountItem::Frame { id, frame } = item {
                frames.insert(*id, *frame);
            }
        }
        let header = frames[&4];
        assert_eq!(header.size.width, px(width), "the header at {width}");
        let right = frames[&14];
        assert_eq!(
            right.origin.x + right.size.width,
            px(width),
            "the button after the title at {width}"
        );
        assert_eq!(frames[&10].size.width, px(width - 88.0));
    }
}

/// Without a native header, a screen's `header` slot is laid out apart
/// from the screen (its own layout root), so `display: none` around the
/// screen's stack has to reach it too: top-level tabs that keep each
/// stack mounted hide the inactive ones, and their headers drew over (and
/// took presses meant for) the visible tab's header (#4348).
#[test]
fn a_drawn_header_hides_with_its_stack() {
    let mut c = core();
    c.set_header_heights(crate::NO_NATIVE_HEADER.0, crate::NO_NATIVE_HEADER.1);
    c.set_viewport(size_pt(600.0, 400.0));
    let size = |id, side: f32| {
        style_op(
            id,
            &[
                ("width", StyleValue::Number(side)),
                ("height", StyleValue::Number(side)),
            ],
        )
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let display = |id, shown: bool| {
        style_op(
            id,
            &[(
                "display",
                StyleValue::Str(if shown { "flex" } else { "none" }),
            )],
        )
    };
    // A tab (`base`) around a stack with one screen, its header holding a
    // 44 pt button with a dot in it.
    let tab = |base: NodeId, shown: bool, parent: NodeId| {
        let (wrap, stack, screen, header, button) = (base, base + 1, base + 2, base + 3, base + 4);
        vec![
            Op::Create {
                id: wrap,
                tag: Tag::View,
            },
            style_op(wrap, &[("flex", StyleValue::Number(1.0))]),
            display(wrap, shown),
            Op::Create {
                id: stack,
                tag: Tag::Stack,
            },
            style_op(stack, &[("flex", StyleValue::Number(1.0))]),
            Op::Create {
                id: screen,
                tag: Tag::Screen,
            },
            Op::Create {
                id: header,
                tag: Tag::HeaderItem,
            },
            Op::SetProp {
                id: header,
                prop: Prop::HeaderSlot(crate::HeaderSlot::Header),
            },
            Op::Create {
                id: button,
                tag: Tag::View,
            },
            style_op(
                button,
                &[
                    ("width", StyleValue::Number(44.0)),
                    ("height", StyleValue::Number(44.0)),
                ],
            ),
            Op::Create {
                id: base + 5,
                tag: Tag::View,
            },
            size(base + 5, 10.0),
            insert(button, base + 5),
            insert(header, button),
            insert(screen, header),
            insert(stack, screen),
            insert(wrap, stack),
            insert(parent, wrap),
        ]
    };
    let mut ops = tab(10, true, ROOT_ID);
    ops.extend(tab(20, false, ROOT_ID));
    apply(&mut c, ops);
    let mut frames = std::collections::HashMap::new();
    // The frames last emitted (a commit with nothing to mount has none).
    let mut commit = |c: &mut Core<FakeEngine>| {
        for item in c.commit().iter().flat_map(|b| &b.items) {
            if let MountItem::Frame { id, frame } = item {
                frames.insert(*id, *frame);
            }
        }
        frames.clone()
    };
    let hidden = Bounds::default();
    let frames_now = commit(&mut c);
    assert_eq!(
        frames_now[&13],
        rect(0.0, 0.0, 600.0, 44.0),
        "the shown header"
    );
    assert_eq!(frames_now[&23], hidden, "the hidden tab's header");
    assert_eq!(frames_now[&24], hidden, "the button in the hidden header");
    // Switching tabs swaps them, both ways.
    for (first, second) in [(false, true), (true, false), (false, true)] {
        apply(&mut c, vec![display(10, first), display(20, second)]);
        let frames_now = commit(&mut c);
        let (shown, gone) = if first { (13, 23) } else { (23, 13) };
        assert_eq!(
            frames_now[&shown],
            rect(0.0, 0.0, 600.0, 44.0),
            "{shown} shown"
        );
        assert_eq!(frames_now[&(shown + 1)], rect(0.0, 0.0, 44.0, 44.0));
        assert_eq!(frames_now[&gone], hidden, "{gone} hidden");
        assert_eq!(frames_now[&(gone + 1)], hidden);
    }
    // A view in the hidden header that changes size stays hidden.
    apply(&mut c, vec![size(15, 20.0)]);
    assert_eq!(commit(&mut c)[&15], hidden, "a view in the hidden header");
    // A stack in a page of the hidden tab: its header hides with the tab,
    // and shows with it.
    apply(&mut c, tab(30, true, 12));
    let frames_now = commit(&mut c);
    assert_eq!(frames_now[&33], hidden, "the nested header");
    assert_eq!(frames_now[&34], hidden);
    apply(&mut c, vec![display(10, true), display(20, false)]);
    let frames_now = commit(&mut c);
    assert_eq!(frames_now[&33].size.width, px(600.0), "the nested header");
    assert_eq!(frames_now[&34], rect(0.0, 0.0, 44.0, 44.0));
    assert_eq!(frames_now[&15], rect(0.0, 0.0, 20.0, 20.0));
    assert_eq!(frames_now[&23], hidden);
}

/// A platform that measures its header bar slowly is asked for the heights
/// only once a screen shows the bar, then no more.
#[test]
fn native_header_heights_are_measured_when_a_screen_first_needs_them() {
    let mut c = core();
    c.set_viewport(size_pt(400.0, 800.0));
    let measured = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = measured.clone();
    c.__set_header_heights_source(Box::new(move || {
        count.set(count.get() + 1);
        (Points(54.0), Points(106.0))
    }));
    let header = |shown| Op::SetProp {
        id: 3,
        prop: Prop::Screen(crate::ScreenProp::HeaderVisible(shown)),
    };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    for op in [
        Op::Create {
            id: 2,
            tag: Tag::Stack,
        },
        style_op(2, &[("flex", StyleValue::Number(1.0))]),
        Op::Create {
            id: 3,
            tag: Tag::Screen,
        },
        header(false),
        insert(2, 3),
        insert(ROOT_ID, 2),
    ] {
        c.apply(op).unwrap();
    }
    let _ = c.commit();
    assert_eq!(measured.get(), 0, "no native header is shown");

    c.apply(header(true)).unwrap();
    let batch = c.commit().unwrap();
    // The option's change goes out first, then the laid out height.
    let heights: Vec<_> = batch
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::ScreenConfig { id: 3, config } => Some(config.header_height),
            _ => None,
        })
        .collect();
    assert_eq!(heights, [Points::ZERO, Points(54.0)]);
    c.set_viewport(size_pt(500.0, 800.0));
    let _ = c.commit();
    assert_eq!(measured.get(), 1, "measured once");
}

/// A native header item (`HeaderSlot::Left` / `Right`) is laid out on its own
/// at `MaxContent`, independent of its screen's size. When its stack starts
/// hidden with `display: none` (an inactive top-level tab), `emit_frames`
/// zeroes its frames; showing or hiding the tab must re-emit its frames even
/// though its own Taffy layout stayed clean (#5206).
#[test]
fn a_native_header_item_hides_and_shows_with_its_stack() {
    let mut c = core();
    c.set_viewport(size_pt(400.0, 800.0));
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let display = |id, shown: bool| {
        style_op(
            id,
            &[(
                "display",
                StyleValue::Str(if shown { "flex" } else { "none" }),
            )],
        )
    };
    let tab = |base: NodeId, slot: crate::HeaderSlot, shown: bool| {
        let (wrap, stack, screen, item, button) = (base, base + 1, base + 2, base + 3, base + 4);
        vec![
            Op::Create {
                id: wrap,
                tag: Tag::View,
            },
            style_op(wrap, &[("flex", StyleValue::Number(1.0))]),
            display(wrap, shown),
            Op::Create {
                id: stack,
                tag: Tag::Stack,
            },
            style_op(stack, &[("flex", StyleValue::Number(1.0))]),
            Op::Create {
                id: screen,
                tag: Tag::Screen,
            },
            Op::Create {
                id: item,
                tag: Tag::HeaderItem,
            },
            Op::SetProp {
                id: item,
                prop: Prop::HeaderSlot(slot),
            },
            Op::Create {
                id: button,
                tag: Tag::View,
            },
            style_op(
                button,
                &[
                    ("width", StyleValue::Number(44.0)),
                    ("height", StyleValue::Number(44.0)),
                ],
            ),
            insert(item, button),
            insert(screen, item),
            insert(stack, screen),
            insert(wrap, stack),
            insert(ROOT_ID, wrap),
        ]
    };
    let mut ops = tab(10, crate::HeaderSlot::Right, true);
    ops.extend(tab(20, crate::HeaderSlot::Right, false));
    ops.extend(tab(30, crate::HeaderSlot::Left, false));
    apply(&mut c, ops);
    let mut frames = std::collections::HashMap::new();
    let mut commit = |c: &mut Core<FakeEngine>| {
        for item in c.commit().iter().flat_map(|b| &b.items) {
            if let MountItem::Frame { id, frame } = item {
                frames.insert(*id, *frame);
            }
        }
        frames.clone()
    };
    let hidden = Bounds::default();
    let button = rect(0.0, 0.0, 44.0, 44.0);
    let frames_now = commit(&mut c);
    assert_eq!(frames_now[&13], button, "the shown tab's right header item");
    assert_eq!(
        frames_now[&14], button,
        "the button in the shown header item"
    );
    assert_eq!(
        frames_now[&23], hidden,
        "the hidden tab's right header item"
    );
    assert_eq!(
        frames_now[&24], hidden,
        "the button in the hidden right item"
    );
    assert_eq!(frames_now[&33], hidden, "the hidden tab's left header item");
    assert_eq!(
        frames_now[&34], hidden,
        "the button in the hidden left item"
    );
    // Switching tabs shows the newly visible header items and hides the old one.
    for (first, second, third) in [
        (false, true, false),
        (false, false, true),
        (true, false, false),
        (false, true, false),
    ] {
        apply(
            &mut c,
            vec![display(10, first), display(20, second), display(30, third)],
        );
        let frames_now = commit(&mut c);
        for (base, shown) in [(10, first), (20, second), (30, third)] {
            let expected = if shown { button } else { hidden };
            assert_eq!(frames_now[&(base + 3)], expected, "item {}", base + 3);
            assert_eq!(frames_now[&(base + 4)], expected, "button {}", base + 4);
        }
    }
}

/// A canvas checks its images on every draw. What it remembers of a
/// network image's check goes with the grant: once the grant changes, the
/// next draw is checked against the new one.
#[test]
fn canvas_images_follow_a_changed_grant() {
    let grant = |hosts: &[&str]| {
        Arc::new(crate::access::Access {
            declared: crate::access::Capabilities::from_json(
                &serde_json::json!({ "network": { "hosts": hosts } }),
            )
            .unwrap(),
            granted: None,
        })
    };
    let mut c = core();
    c.set_access(grant(&["docs.example.com"]));
    let image = "https://docs.example.com/a/../x.png";
    assert_eq!(
        drawn_on_canvas(&mut c, &[image], 1.0),
        ["https://docs.example.com/x.png"]
    );
    assert_eq!(
        drawn_on_canvas(&mut c, &[image], 2.0),
        ["https://docs.example.com/x.png"]
    );
    c.set_access(grant(&["cdn.example.com"]));
    assert_eq!(drawn_on_canvas(&mut c, &[image], 3.0), Vec::<String>::new());
}

/// A canvas's local image is resolved on every draw, never remembered: a
/// file granted on one draw and replaced by a link out of the root is
/// refused on the next.
#[cfg(unix)]
#[test]
fn canvas_local_images_are_resolved_on_every_draw() {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let root = base.join(format!("canvas-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("allowed")).unwrap();
    let root = crate::access::canonicalize(&root).unwrap();
    std::fs::write(root.join("allowed/a.png"), b"public").unwrap();
    std::fs::write(root.join("secret.png"), b"secret").unwrap();
    let allowed = root.join("allowed").to_str().unwrap().to_owned();
    let access = Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "fs": { "read": [allowed.clone()] } }),
        )
        .unwrap(),
        granted: None,
    });
    let mut c = core();
    c.set_access(access.clone());
    c.set_media_files(Arc::new(crate::access::MediaFiles::new(
        &access,
        None,
        &crate::access::TrustedPaths::default(),
        true,
    )));
    let image = format!("{allowed}/a.png");
    assert_eq!(
        drawn_on_canvas(&mut c, &[&image], 1.0),
        std::slice::from_ref(&image)
    );
    std::fs::remove_file(root.join("allowed/a.png")).unwrap();
    std::os::unix::fs::symlink(root.join("secret.png"), root.join("allowed/a.png")).unwrap();
    assert_eq!(
        drawn_on_canvas(&mut c, &[&image], 2.0),
        Vec::<String>::new()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A drawing that names a local image many times (a map's tiles from one
/// sheet) resolves it on the disk once, not once per draw: still on every
/// drawing, each draw keeps it.
#[test]
fn a_canvas_local_image_is_resolved_once_per_drawing() {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let root = base.join(format!("canvas-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = crate::access::canonicalize(&root).unwrap();
    std::fs::write(root.join("sheet.png"), b"tiles").unwrap();
    let allowed = root.to_str().unwrap().to_owned();
    let access = Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "fs": { "read": [allowed.clone()] } }),
        )
        .unwrap(),
        granted: None,
    });
    let mut c = core();
    c.set_access(access.clone());
    c.set_media_files(Arc::new(crate::access::MediaFiles::new(
        &access,
        None,
        &crate::access::TrustedPaths::default(),
        true,
    )));
    let image = format!("{allowed}/sheet.png");
    let tiles = vec![image.as_str(); 500];
    for frame in 1..=2 {
        let before = crate::access::resolves();
        assert_eq!(drawn_on_canvas(&mut c, &tiles, frame as f32).len(), 500);
        assert_eq!(crate::access::resolves() - before, 1, "frame {frame}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A local image loads its canonical path when `capabilities.fs.read` holds
/// it, in the form it was written, and nothing when it leaves the root.
#[cfg(unix)]
#[test]
fn local_images_load_the_path_the_fs_grant_holds() {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let root = base.join(format!("core-media-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("allowed")).unwrap();
    std::fs::create_dir_all(root.join("outside")).unwrap();
    let root = crate::access::canonicalize(&root).unwrap();
    let allowed = root.join("allowed").to_str().unwrap().to_owned();
    let access = Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "fs": { "read": [allowed.clone()] } }),
        )
        .unwrap(),
        granted: None,
    });
    let mut c = core();
    c.set_access(access.clone());
    c.set_media_files(Arc::new(crate::access::MediaFiles::new(
        &access,
        None,
        &crate::access::TrustedPaths::default(),
        true,
    )));
    let image = |id, uri: String| {
        vec![
            Op::Create {
                id,
                tag: Tag::Image,
            },
            Op::SetProp {
                id,
                prop: Prop::Source(Some(ImageSource {
                    uri: uri.into(),
                    size: None,
                    scales: ImageScales::NONE,
                    data: None,
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = image(2, format!("{allowed}/./a.png"));
    ops.extend(image(4, format!("file://{allowed}/sub/../a.png")));
    ops.extend(image(6, format!("{allowed}/../outside/b.png")));
    ops.extend(image(8, format!("file://{allowed}/%2e%2e/outside/b.png")));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let images: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Image { id, source, .. } => {
                Some((*id, source.as_ref().map(|s| s.uri.to_string())))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        images,
        [
            (2, Some(format!("{allowed}/a.png"))),
            (4, Some(format!("file://{allowed}/a.png"))),
            (6, None),
            (8, None),
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// A canvas image draws, and `Image.getSize` / `prefetch` loads, the URL the
/// check granted; one naming a host the app is not granted is dropped.
#[test]
fn canvas_images_and_image_info_load_the_url_the_check_granted() {
    let mut c = core();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "network": { "hosts": ["docs.example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    c.set_base_url(Some("https://app.example/index.html".into()));
    let draw = |uri: &str| crate::canvas::CanvasOp::DrawImage {
        image: crate::canvas::CanvasImage { uri: uri.into() },
        source: None,
        dest: [crate::canvas::Num::Const(0.0); 4],
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Canvas,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Draw {
                id: 2,
                drawing: Arc::new(crate::canvas::Drawing {
                    ops: vec![
                        draw("//docs.example.com/a/../x.png"),
                        draw("//bank.example/x.png"),
                    ],
                    ..Default::default()
                }),
            },
            Op::Command {
                id: ROOT_ID,
                command: Command::ImageInfo {
                    id: 1,
                    uri: "//docs.example.com/b/../y.png".into(),
                },
            },
            Op::Command {
                id: ROOT_ID,
                command: Command::ImageInfo {
                    id: 2,
                    uri: "//bank.example/y.png".into(),
                },
            },
        ],
    );
    let batch = c.commit().unwrap();
    let drawn: Vec<String> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Canvas { drawing, .. } => Some(drawing),
            _ => None,
        })
        .flat_map(|d| d.ops.iter())
        .filter_map(|op| match op {
            crate::canvas::CanvasOp::DrawImage { image, .. } => Some(image.uri.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(drawn, ["https://docs.example.com/x.png"]);
    let asked: Vec<String> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command {
                command: Command::ImageInfo { uri, .. },
                ..
            } => Some(uri.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["https://docs.example.com/y.png"]);
}

#[test]
fn image_scales_pick_the_smallest_at_least_the_ratio_else_the_largest() {
    let set: ImageScales = [1.0, 2.0, 3.0].into_iter().collect();
    let picks: Vec<_> = [1.0, 1.5, 2.0, 2.625, 3.0, 3.5]
        .into_iter()
        .map(|r| set.pick(r))
        .collect();
    assert_eq!(
        picks,
        [
            Some(1.0),
            Some(2.0),
            Some(2.0),
            Some(3.0),
            Some(3.0),
            Some(3.0)
        ]
    );
    let set = |values: [f32; 2]| values.into_iter().collect::<ImageScales>();
    assert_eq!(set([1.0, 1.5]).pick(1.2), Some(1.5));
    assert_eq!(set([2.0, 4.0]).pick(1.0), Some(2.0));
    assert_eq!(ImageScales::NONE.pick(2.0), None);
    assert_eq!(
        IMAGE_SCALES
            .into_iter()
            .collect::<ImageScales>()
            .iter()
            .collect::<Vec<_>>(),
        IMAGE_SCALES
    );
}

#[test]
fn image_scales_name_the_variants_and_keep_the_1x_file() {
    let a = asset("asset:/img/a.png", &[1.0, 1.5, 2.0, 3.0, 4.0]);
    let uris: Vec<_> = [1.0, 1.5, 2.0, 3.0, 4.0]
        .into_iter()
        .map(|r| a.uri_for(r).to_string())
        .collect();
    assert_eq!(
        uris,
        [
            "asset:/img/a.png",
            "asset:/img/a@1.5x.png",
            "asset:/img/a@2x.png",
            "asset:/img/a@3x.png",
            "asset:/img/a@4x.png"
        ]
    );
    // The 1x file is the URI itself, not a copy.
    assert!(std::sync::Arc::ptr_eq(&a.uri_for(1.0), &a.uri));
    assert_eq!(
        &*asset("asset:/x.y/b", &[1.0, 2.0]).uri_for(2.0),
        "asset:/x.y/b@2x"
    );
    assert_eq!(
        &*asset("asset:/.hidden", &[1.0, 2.0]).uri_for(2.0),
        "asset:/.hidden@2x"
    );
    assert_eq!(
        &*asset("asset:/c.d.webp", &[3.0]).uri_for(1.0),
        "asset:/c.d@3x.webp"
    );
}

#[test]
fn image_scales_leave_remote_and_file_uris_alone() {
    for uri in [
        "https://x.org/a.png",
        "http://x.org/a.png",
        "/tmp/a.png",
        "file:///a.png",
    ] {
        let source = asset(uri, &[1.0, 2.0, 3.0]);
        assert!(
            std::sync::Arc::ptr_eq(&source.uri_for(3.0), &source.uri),
            "{uri}"
        );
    }
}

/// A query or a fragment is no part of a bundled file's name: such an
/// asset URI loads as it is, at every ratio.
#[test]
fn image_scales_leave_uris_with_a_query_or_a_fragment_alone() {
    for uri in [
        "asset:/a.png?v=2",
        "asset:/a.png#frame",
        "asset:/dir?x=1/a.png",
        "asset:/a#b.png",
    ] {
        let source = asset(uri, &[1.0, 2.0, 3.0]);
        for ratio in [1.0, 2.0, 3.0] {
            assert!(
                std::sync::Arc::ptr_eq(&source.uri_for(ratio), &source.uri),
                "{uri} at {ratio}"
            );
        }
        let mut c = core();
        at_ratio(&mut c, 3.0);
        apply(&mut c, image_ops(2, source, None));
        let batch = c.commit().unwrap();
        assert_eq!(image_uris(&batch, 2), Some((Some(uri.into()), None)));
    }
}

#[test]
fn image_scales_drop_invalid_values() {
    let set: ImageScales = [f32::NAN, -2.0, 0.0, 2.5, 5.0, f32::INFINITY, 2.0]
        .into_iter()
        .collect();
    assert_eq!(set.iter().collect::<Vec<_>>(), [2.0]);
    assert!(
        [f32::NAN, -1.0]
            .into_iter()
            .collect::<ImageScales>()
            .is_empty()
    );
}

/// An asset's dimensions are its intrinsic size only when they are usable
/// sizes; a bad `size` object does not keep the image itself from decoding.
#[test]
fn image_asset_sizes_decode_only_when_finite_and_positive() {
    use crate::js::host::{HostCx, HostValue};

    let asset = |width, height| {
        TestJs::Object(vec![
            ("url", TestJs::String("asset:/a.png")),
            (
                "size",
                TestJs::Object(vec![
                    ("width", TestJs::Number(width)),
                    ("height", TestJs::Number(height)),
                ]),
            ),
        ])
    };
    let decode =
        |width, height| ImageSource::decode(&asset(width, height), &mut HostCx::default()).unwrap();
    assert_eq!(
        decode(0.5, 0.25).size,
        Some(crate::geometry::size_pt(0.5, 0.25))
    );
    for (width, height) in [
        (0.0, 10.0),
        (10.0, 0.0),
        (-1.0, 10.0),
        (10.0, -1.0),
        (f64::NAN, 10.0),
        (10.0, f64::NAN),
        (f64::INFINITY, 10.0),
        (10.0, f64::NEG_INFINITY),
        (1e300, 10.0),
    ] {
        assert_eq!(decode(width, height).size, None, "{width}x{height}");
    }
}

#[test]
fn image_scales_decode_from_js() {
    use crate::js::host::{HostCx, HostValue};

    let decode = |v: serde_json::Value| ImageSource::decode(&J(v), &mut HostCx::default());

    let source = decode(serde_json::json!({
        "url": "asset:/a.png", "size": { "width": 40, "height": 30 }, "scales": [1, 2, "3", -1, 2.5, 3]
    }))
    .unwrap();
    assert_eq!(source.size, Some(crate::geometry::size_pt(40.0, 30.0)));
    assert_eq!(source.scales.iter().collect::<Vec<_>>(), [1.0, 2.0, 3.0]);
    let plain =
        decode(serde_json::json!({ "url": "asset:/a.png", "size": { "width": 40, "height": 30 } }));
    assert_eq!(plain.unwrap().scales, ImageScales::NONE);
    assert_eq!(
        decode(serde_json::json!("https://x.org/a.png"))
            .unwrap()
            .scales,
        ImageScales::NONE
    );
    let odd = decode(serde_json::json!({ "url": "asset:/a.png", "scales": "2" })).unwrap();
    assert!(odd.scales.is_empty());
    // Only the first entries are read.
    let long = decode(serde_json::json!({
        "url": "asset:/a.png", "scales": [1, 1, 1, 1, 1, 1, 1, 1, 2]
    }));
    assert_eq!(long.unwrap().scales.iter().collect::<Vec<_>>(), [1.0]);
}

#[test]
fn image_scales_mount_the_variant_for_the_pixel_ratio() {
    for (ratio, file) in [
        (1.0, "a.png"),
        (2.0, "a@2x.png"),
        (2.625, "a@3x.png"),
        (3.0, "a@3x.png"),
    ] {
        let mut c = core();
        at_ratio(&mut c, ratio);
        let mut ops = image_ops(
            2,
            asset("asset:/a.png", &[1.0, 2.0, 3.0]),
            Some(asset("asset:/p.png", &[1.0, 2.0])),
        );
        ops.extend(image_ops(3, asset("asset:/a.png", &[1.0, 2.0, 3.0]), None));
        ops.push(style_op(3, &[("alignSelf", StyleValue::Str("flex-start"))]));
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        let placeholder = if ratio > 1.0 { "p@2x.png" } else { "p.png" };
        assert_eq!(
            image_uris(&batch, 2),
            Some((
                Some(format!("asset:/{file}")),
                Some(format!("asset:/{placeholder}"))
            )),
            "at {ratio}"
        );
        // The size in points does not depend on the variant: 40 × 30, its
        // edges on the device pixels of the ratio.
        let size = frame_of(&batch, 3).expect("frame").size;
        let pixel = 1.0 / ratio;
        assert!(
            (size.width.0 - 40.0).abs() <= pixel && (size.height.0 - 30.0).abs() <= pixel,
            "at {ratio}: {size:?}"
        );
    }
}

#[test]
fn image_scales_change_nothing_without_scales() {
    let mut c = core();
    at_ratio(&mut c, 3.0);
    let plain = asset("asset:/a.png", &[]);
    apply(
        &mut c,
        image_ops(2, plain.clone(), Some(asset("asset:/a@3x.png", &[]))),
    );
    let batch = c.commit().unwrap();
    let source = batch.items.iter().find_map(|i| match i {
        MountItem::Image { id: 2, source, .. } => source.clone(),
        _ => None,
    });
    assert_eq!(source, Some(plain));
    assert_eq!(
        image_uris(&batch, 2),
        Some((Some("asset:/a.png".into()), Some("asset:/a@3x.png".into())))
    );
    // A ratio change sends nothing for them.
    at_ratio(&mut c, 2.0);
    let batch = c.commit();
    assert!(
        batch.is_none_or(|b| !b.items.iter().any(|i| matches!(i, MountItem::Image { .. }))),
        "nothing for images without scales"
    );
}

/// An `svg()` the platform draws as an image (the web) is sent with its text
/// color, inherited, for its `currentColor`; an image is not (#1466).
#[test]
fn svg_drawn_as_an_image_carries_its_text_color() {
    let mut c = core();
    view_with_classes(&mut c, 2, "text-red-500");
    let image = |c: &mut Core<FakeEngine>, id: NodeId, svg: bool| {
        let mut ops = vec![
            Op::Create {
                id,
                tag: Tag::Image,
            },
            Op::SetProp {
                id,
                prop: Prop::Source(Some(ImageSource {
                    uri: "asset:/icon.svg".into(),
                    ..Default::default()
                })),
            },
        ];
        if svg {
            ops.push(Op::SetProp {
                id,
                prop: Prop::Image(ImageProp::SvgCurrentColor(true)),
            });
        }
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
        apply(c, ops);
    };
    image(&mut c, 3, true);
    image(&mut c, 4, false);
    let color_of = |batch: &MountBatch, id: NodeId| {
        batch.items.iter().rev().find_map(|i| match i {
            MountItem::Image { id: i, options, .. } if *i == id => Some(options.current_color),
            _ => None,
        })
    };
    let batch = c.commit().unwrap();
    assert_eq!(color_of(&batch, 3), Some(Some(Color(0xfb2c_36ff))));
    assert_eq!(color_of(&batch, 4), Some(None));
    // The ancestor's color changes: the svg's is sent again.
    c.apply(class_op(2, "text-blue-500")).unwrap();
    let batch = c.commit().unwrap();
    let blue = color_of(&batch, 3).flatten().unwrap();
    assert_ne!(blue, Color(0xfb2c_36ff));
    assert_eq!(color_of(&batch, 4), None);
}

/// A `data:` image with no size in its style lays out at its own size, as an
/// asset does: the bytes are in hand, so their header gives the size. One
/// side set keeps the aspect ratio. (Native platforms had laid it out at
/// nothing; Omamail #545.)
#[test]
fn data_image_uses_the_size_in_its_bytes() {
    // A 60×30 PNG's header, percent-encoded into a `data:` URI.
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    png.extend(60u32.to_be_bytes());
    png.extend(30u32.to_be_bytes());
    png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    let uri: String = std::iter::once("data:image/png,".to_owned())
        .chain(png.iter().map(|b| format!("%{b:02X}")))
        .collect();
    let source = || {
        Prop::Source(Some(ImageSource {
            uri: uri.as_str().into(),
            ..ImageSource::default()
        }))
    };
    let mut c = core();
    let mut ops = Vec::new();
    // Unsized; a width; a max width narrower than the image; stretched to
    // the column (320 points) within a max width.
    for (id, align, side) in [
        (2, "flex-start", None),
        (3, "flex-start", Some(("width", 120.0))),
        (4, "flex-start", Some(("maxWidth", 40.0))),
        (5, "stretch", Some(("maxWidth", 100.0))),
    ] {
        ops.push(Op::Create {
            id,
            tag: Tag::Image,
        });
        let mut style = vec![("alignSelf", StyleValue::Str(align))];
        if let Some((prop, value)) = side {
            style.push((prop, StyleValue::Number(value)));
        }
        ops.push(style_op(id, &style));
        ops.push(Op::SetProp { id, prop: source() });
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(
        frame_of(&batch, 2).map(|f| (f.size.width.0, f.size.height.0)),
        Some((60.0, 30.0))
    );
    assert_eq!(
        frame_of(&batch, 3).map(|f| (f.size.width.0, f.size.height.0)),
        Some((120.0, 60.0))
    );
    assert_eq!(
        frame_of(&batch, 4).map(|f| (f.size.width.0, f.size.height.0)),
        Some((40.0, 20.0))
    );
    assert_eq!(
        frame_of(&batch, 5).map(|f| (f.size.width.0, f.size.height.0)),
        Some((100.0, 50.0))
    );
}

#[test]
fn drawn_header_sits_inside_screen_borders() {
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
                id: 2,
                tag: Tag::Stack,
            },
            style_op(2, &[("flex", StyleValue::Number(1.0))]),
            Op::Create {
                id: 3,
                tag: Tag::Screen,
            },
            style_op(
                3,
                &[
                    ("borderLeftWidth", StyleValue::Number(2.0)),
                    ("borderRightWidth", StyleValue::Number(1.0)),
                    ("borderTopWidth", StyleValue::Number(3.0)),
                ],
            ),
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
            style_op(6, &[("height", StyleValue::Number(44.0))]),
            Op::Create {
                id: 8,
                tag: Tag::View,
            },
            style_op(8, &[("flex", StyleValue::Number(1.0))]),
            insert(4, 6),
            insert(3, 4),
            insert(3, 8),
            insert(2, 3),
            insert(ROOT_ID, 2),
        ],
    );
    c.set_viewport(size_pt(320.0, 480.0));
    c.commit().unwrap();
    let header = c.measure(4).expect("header laid out");
    let body = c.measure(8).expect("body laid out");
    // The drawn header aligns with the screen's body inside its border box.
    assert_eq!(header.page.x.0, 2.0);
    assert_eq!(header.page.y.0, 3.0);
    assert_eq!(header.frame.size.width.0, 320.0 - 2.0 - 1.0);
    assert_eq!(header.frame.size.height.0, 44.0);
    assert_eq!(body.page.x.0, header.page.x.0);
    assert_eq!(body.frame.size.width.0, header.frame.size.width.0);
    assert_eq!(body.page.y.0, header.page.y.0 + header.frame.size.height.0);

    for ratio in [1.25, 1.5, 1.75, 2.0, 1.0] {
        at_ratio(&mut c, ratio);
        drop(c.commit());
        let header = c.measure(4).unwrap();
        let body = c.measure(8).unwrap();
        let close =
            |a: Points, b: Points| assert!((a.0 - b.0).abs() < 0.001, "{ratio}: {a:?} != {b:?}");
        close(header.page.x, body.page.x);
        close(header.frame.size.width, body.frame.size.width);
        close(header.page.y + header.frame.size.height, body.page.y);
    }
}

/// A recorded `fillStyle`/`strokeStyle` of `currentColor` is the canvas
/// view's text color, filled in when the drawing is painted (#5078).
#[test]
fn canvas_current_color_paints_with_the_text_color() {
    use crate::{
        canvas::{CanvasOp, Num, Paint, ViewPaint},
        js::canvas::{CV_FILL_RECT, CV_FILL_STYLE, CV_STROKE_STYLE},
        style::Color,
    };

    let list = L(vec![
        serde_json::json!(CV_FILL_STYLE),
        serde_json::json!("currentColor"),
        serde_json::json!(CV_FILL_RECT),
        serde_json::json!(0),
        serde_json::json!(0),
        serde_json::json!(4),
        serde_json::json!(4),
        serde_json::json!(CV_STROKE_STYLE),
        serde_json::json!(" CURRENTCOLOR "),
        serde_json::json!(CV_FILL_STYLE),
        serde_json::json!("#ff0000"),
    ]);
    let drawing = crate::js::canvas::decode(&list, 0, list.0.len()).unwrap();
    assert_eq!(
        drawing.view_paints,
        [
            (0, ViewPaint::FillCurrentColor),
            (2, ViewPaint::StrokeCurrentColor)
        ]
    );
    let red = Color(0xdc26_26ff);
    let painted = drawing.painted(
        &crate::style::PaintStyle::default(),
        red,
        Color::TRANSPARENT,
        &[],
        crate::geometry::size_pt(4.0, 4.0),
    );
    assert_eq!(painted.ops[0], CanvasOp::FillStyle(Paint::Color(red)));
    assert_eq!(
        painted.ops[1],
        CanvasOp::FillRect([
            Num::Const(0.0),
            Num::Const(0.0),
            Num::Const(4.0),
            Num::Const(4.0)
        ])
    );
    assert_eq!(painted.ops[2], CanvasOp::StrokeStyle(Paint::Color(red)));
    assert_eq!(
        painted.ops[3],
        CanvasOp::FillStyle(Paint::Color(Color(0xff00_00ff)))
    );
}

/// A drawing reads up to 65 536 animated values, one slot each: the ones
/// past that are 0 (or transparent) rather than another value's slot, and
/// the values it reads keep their slots after it.
#[test]
fn canvas_animated_values_past_the_slots_do_not_alias() {
    use crate::{
        animation::NodeId,
        canvas::{CanvasOp, Num, Paint, PathOp},
        js::canvas::{CV_FILL_STYLE, CV_LINE_TO, CV_MOVE_TO, CV_STROKE_STYLE},
        style::Color,
    };

    const SLOTS: usize = 65_536;
    let av = |n: usize| serde_json::json!({ "__av": n });
    let mut list = Vec::new();
    // Values 1 to SLOTS + 2, each its own.
    for n in 1..=SLOTS + 2 {
        list.extend([serde_json::json!(CV_MOVE_TO), av(n), serde_json::json!(0)]);
    }
    // The first and the last with a slot, read again; one without.
    list.extend([serde_json::json!(CV_LINE_TO), av(1), av(SLOTS)]);
    list.extend([serde_json::json!(CV_LINE_TO), av(SLOTS + 1), av(40_000)]);
    list.extend([serde_json::json!(CV_FILL_STYLE), av(40_000)]);
    list.extend([serde_json::json!(CV_STROKE_STYLE), av(SLOTS + 2)]);
    let list = L(list);
    let drawing = crate::js::canvas::decode(&list, 0, list.0.len()).unwrap();

    let ids: Vec<NodeId> = (1..=SLOTS as NodeId).collect();
    assert_eq!(drawing.slots, ids);
    let zero = Num::Const(0.0);
    for (i, op) in drawing.ops[..SLOTS].iter().enumerate() {
        assert_eq!(
            *op,
            CanvasOp::Path(PathOp::MoveTo(Num::Slot(i as u16), zero))
        );
    }
    let at = |i: usize| &drawing.ops[SLOTS + i];
    assert_eq!(*at(0), CanvasOp::Path(PathOp::MoveTo(zero, zero)));
    assert_eq!(*at(1), CanvasOp::Path(PathOp::MoveTo(zero, zero)));
    assert_eq!(
        *at(2),
        CanvasOp::Path(PathOp::LineTo(Num::Slot(0), Num::Slot(u16::MAX)))
    );
    assert_eq!(
        *at(3),
        CanvasOp::Path(PathOp::LineTo(zero, Num::Slot(39_999)))
    );
    assert_eq!(*at(4), CanvasOp::FillStyle(Paint::Slot(39_999)));
    assert_eq!(
        *at(5),
        CanvasOp::StrokeStyle(Paint::Color(Color::TRANSPARENT))
    );
    assert_eq!(drawing.ops.len(), SLOTS + 6);
}

/// The sizes of a box styled `hug` in a view 300 × 200, and of what it
/// holds: a 40 × 30 image styled `image`, in `depth` plain views, after a
/// box as wide as `beside`.
fn image_in_box(
    hug: &[(&str, StyleValue)],
    image: &[(&str, StyleValue)],
    depth: u32,
    beside: Option<f32>,
) -> [Size<Points>; 2] {
    let mut c = core();
    let view = |id| Op::Create { id, tag: Tag::View };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let number = StyleValue::Number;
    let mut ops = vec![
        view(2),
        style_op(2, &[("width", number(300.0)), ("height", number(200.0))]),
        insert(ROOT_ID, 2),
        view(3),
        style_op(3, hug),
        insert(2, 3),
    ];
    let mut parent = 3;
    for id in 10..10 + depth {
        ops.extend([view(id), insert(parent, id)]);
        parent = id;
    }
    if let Some(width) = beside {
        ops.extend([
            view(4),
            style_op(4, &[("width", number(width)), ("height", number(10.0))]),
            insert(parent, 4),
        ]);
    }
    ops.extend([
        Op::Create {
            id: 5,
            tag: Tag::Image,
        },
        style_op(5, image),
        Op::SetProp {
            id: 5,
            prop: Prop::Source(Some(ImageSource {
                uri: "asset:/logo.png".into(),
                size: Some(size_pt(40.0, 30.0)),
                scales: ImageScales::NONE,
                data: None,
            })),
        },
        insert(parent, 5),
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    [3, 5].map(|id| frame_of(&batch, id).unwrap().size)
}

/// An image without a size keeps its natural one in a box sized by its
/// content, as in a browser (the sizes are Chrome's): a column asked for its
/// height in all of the space offered, and that height made the image and
/// the boxes around it as wide as the space.
#[test]
fn a_box_sized_by_its_content_keeps_its_image_at_its_natural_size() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let start = ("alignSelf", text("flex-start"));
    let absolute = ("position", text("absolute"));
    let grow = ("flexGrow", number(1.0));
    let cases: [(&[_], &[_], u32, Option<f32>, _, _); 14] = [
        (&[start], &[], 0, None, (40.0, 30.0), (40.0, 30.0)),
        (&[start], &[], 3, None, (40.0, 30.0), (40.0, 30.0)),
        (&[absolute], &[], 0, None, (40.0, 30.0), (40.0, 30.0)),
        (
            &[("alignSelf", text("center"))],
            &[],
            1,
            None,
            (40.0, 30.0),
            (40.0, 30.0),
        ),
        (
            &[start, ("direction", text("rtl"))],
            &[],
            0,
            None,
            (40.0, 30.0),
            (40.0, 30.0),
        ),
        (
            &[start, ("padding", number(10.0))],
            &[],
            0,
            None,
            (60.0, 50.0),
            (40.0, 30.0),
        ),
        (
            &[start],
            &[("padding", number(5.0))],
            0,
            None,
            (50.0, 40.0),
            (50.0, 40.0),
        ),
        (
            &[start],
            &[("maxWidth", number(20.0))],
            0,
            None,
            (20.0, 15.0),
            (20.0, 15.0),
        ),
        (
            &[start],
            &[("maxWidth", text("100%"))],
            1,
            None,
            (40.0, 30.0),
            (40.0, 30.0),
        ),
        (
            &[start],
            &[("maxHeight", number(15.0))],
            0,
            None,
            (20.0, 15.0),
            (20.0, 15.0),
        ),
        (
            &[start],
            &[("aspectRatio", number(2.0))],
            0,
            None,
            (40.0, 20.0),
            (40.0, 20.0),
        ),
        // Stretched, it is as wide as the box a wider item makes, and as
        // tall as its proportions make it there.
        (&[start], &[], 0, Some(120.0), (120.0, 100.0), (120.0, 90.0)),
        (&[start], &[], 2, Some(120.0), (120.0, 100.0), (120.0, 90.0)),
        (
            &[start, ("minWidth", number(80.0))],
            &[grow],
            1,
            None,
            (80.0, 60.0),
            (80.0, 60.0),
        ),
    ];
    for (hug, image, depth, beside, outer, inner) in cases {
        assert_eq!(
            image_in_box(hug, image, depth, beside),
            [size_pt(outer.0, outer.1), size_pt(inner.0, inner.1)],
            "an image {image:?} in {hug:?}, {depth} views deep, beside {beside:?}"
        );
    }
    // Without a box sized by its content, a column stretches it as before.
    let [_, image] = image_in_box(&[], &[], 0, None);
    assert_eq!(image, size_pt(300.0, 225.0));
}

/// An image that takes a percentage of its box's height is as wide as its
/// proportions make it there, and so is the box (the sizes are Chrome's):
/// the box's width was worked out without its known height, and the image
/// filled the space.
#[test]
fn a_box_of_known_height_is_as_wide_as_its_image_there() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let center = [("alignItems", text("center"))];
    let row = [
        ("flexDirection", text("row")),
        ("alignItems", text("flex-start")),
    ];
    let height = ("height", number(40.0));
    let most = [("maxHeight", text("100%"))];
    let cases: [(&[_], &[_], &[_], bool, _, _); 7] = [
        (&center, &[height], &most, false, (80.0, 40.0), (80.0, 40.0)),
        (
            &center,
            &[height, ("padding", number(5.0))],
            &most,
            false,
            (70.0, 40.0),
            (60.0, 30.0),
        ),
        (
            &center,
            &[("maxHeight", number(40.0))],
            &most,
            false,
            (80.0, 40.0),
            (80.0, 40.0),
        ),
        (
            &center,
            &[height, ("position", text("absolute"))],
            &most,
            false,
            (80.0, 40.0),
            (80.0, 40.0),
        ),
        (&row, &[height], &most, false, (80.0, 40.0), (80.0, 40.0)),
        (&center, &[height], &most, true, (80.0, 40.0), (80.0, 40.0)),
        (
            &center,
            &[height],
            &[("maxHeight", text("50%"))],
            false,
            (40.0, 40.0),
            (40.0, 20.0),
        ),
    ];
    for (outer, hug, image, beside, box_size, image_size) in cases {
        let mut c = core();
        let mut outer = outer.to_vec();
        outer.extend([("width", number(300.0)), ("height", number(200.0))]);
        let mut ops = Vec::new();
        // The box holds a 400 x 200 image, after a plain one with `beside`.
        for (id, parent, style, natural) in [
            (2, ROOT_ID, &outer[..], None),
            (3, 2, hug, None),
            (4, 3, &[], Some(size_pt(40.0, 30.0))),
            (5, 3, image, Some(size_pt(400.0, 200.0))),
        ] {
            if id == 4 && !beside {
                continue;
            }
            let tag = natural.map_or(Tag::View, |_| Tag::Image);
            ops.extend([Op::Create { id, tag }, style_op(id, style)]);
            if natural.is_some() {
                let source = ImageSource {
                    uri: "asset:/photo.png".into(),
                    size: natural,
                    scales: ImageScales::NONE,
                    data: None,
                };
                ops.push(Op::SetProp {
                    id,
                    prop: Prop::Source(Some(source)),
                });
            }
            ops.push(Op::Insert {
                parent,
                child: id,
                before: None,
            });
        }
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        assert_eq!(
            [3, 5].map(|id| frame_of(&batch, id).unwrap().size),
            [
                size_pt(box_size.0, box_size.1),
                size_pt(image_size.0, image_size.1)
            ],
            "an image {image:?} in {hug:?} in {outer:?}, beside another: {beside}"
        );
    }

    // So is a box between them that takes a percentage of the height, which
    // leaves the rest of the row to the view next to them.
    let mut c = core();
    let fixed = [
        ("width", number(300.0)),
        ("height", number(200.0)),
        ("flexDirection", text("row")),
    ];
    let between = [("height", text("100%")), ("flexDirection", text("row"))];
    let mut ops = Vec::new();
    for (id, parent, tag, style) in [
        (2, ROOT_ID, Tag::View, &fixed[..]),
        (3, 2, Tag::View, &[height]),
        (4, 3, Tag::View, &between),
        (5, 4, Tag::Image, &[]),
        (6, 2, Tag::View, &[("flexGrow", number(1.0)), height]),
    ] {
        ops.extend([Op::Create { id, tag }, style_op(id, style)]);
        if tag == Tag::Image {
            ops.push(Op::SetProp {
                id,
                prop: Prop::Source(Some(ImageSource {
                    uri: "asset:/photo.png".into(),
                    size: Some(size_pt(400.0, 200.0)),
                    scales: ImageScales::NONE,
                    data: None,
                })),
            });
        }
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let wide = size_pt(80.0, 40.0);
    assert_eq!(
        [3, 4, 5, 6].map(|id| frame_of(&batch, id).unwrap().size),
        [wide, wide, wide, size_pt(220.0, 40.0)]
    );
}

/// So does a box with an `aspectRatio` around an image.
#[test]
fn a_box_of_known_height_is_as_wide_as_a_ratio_there() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    let mut c = core();
    let mut ops = Vec::new();
    for (id, parent, tag, style) in [
        (
            2,
            ROOT_ID,
            Tag::View,
            &[
                ("alignSelf", text("flex-start")),
                ("alignItems", text("flex-start")),
                ("height", number(200.0)),
            ][..],
        ),
        (
            3,
            2,
            Tag::View,
            &[("height", text("50%")), ("aspectRatio", number(2.0))],
        ),
        (4, 3, Tag::Image, &[("height", number(10.0))]),
    ] {
        ops.extend([Op::Create { id, tag }, style_op(id, style)]);
        if tag == Tag::Image {
            ops.push(Op::SetProp {
                id,
                prop: Prop::Source(Some(ImageSource {
                    uri: "asset:/logo.png".into(),
                    size: Some(size_pt(30.0, 90.0)),
                    scales: ImageScales::NONE,
                    data: None,
                })),
            });
        }
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(
        [2, 3].map(|id| frame_of(&batch, id).unwrap().size),
        [size_pt(200.0, 200.0), size_pt(200.0, 100.0)]
    );
}

/// Boxes sized by their content, each a percentage of the one around it at
/// most, do not multiply layouts around an image: 16 deep with padding and
/// one in each took 139,795.
#[test]
fn nested_boxes_around_an_image_do_not_multiply_layouts() {
    let (number, text) = (StyleValue::Number, StyleValue::Str);
    // The layouts, and the size of the outermost image.
    let nest = |depth: u32, padding: f32| {
        let mut c = core();
        let mut ops = Vec::new();
        for level in 0..=depth {
            let id = 2 + level * 2;
            let parent = if level == 0 { ROOT_ID } else { id - 2 };
            let style = if level == 0 {
                vec![("width", number(300.0))]
            } else {
                vec![
                    ("alignSelf", text("flex-start")),
                    ("maxWidth", text("90%")),
                    ("padding", number(padding)),
                ]
            };
            ops.extend([
                Op::Create { id, tag: Tag::View },
                style_op(id, &style),
                Op::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            ]);
            if level > 0 {
                ops.extend([
                    Op::Create {
                        id: id + 1,
                        tag: Tag::Image,
                    },
                    Op::SetProp {
                        id: id + 1,
                        prop: Prop::Source(Some(ImageSource {
                            uri: "asset:/photo.png".into(),
                            size: Some(size_pt(40.0, 30.0)),
                            scales: ImageScales::NONE,
                            data: None,
                        })),
                    },
                    Op::Insert {
                        parent: id,
                        child: id + 1,
                        before: None,
                    },
                ]);
            }
        }
        apply(&mut c, ops);
        let batch = c.commit().unwrap();
        let image = frame_of(&batch, 5).unwrap().size;
        (c.layout.computed, image)
    };
    for (depth, padding, most) in [(16, 4.0, 1200), (16, 0.0, 1000), (8, 0.0, 270)] {
        let (layouts, _) = nest(depth, padding);
        assert!(
            layouts <= most,
            "{depth} deep, padding {padding}: {layouts} layouts"
        );
    }
    // Within the limit, as in Chrome.
    assert_eq!(nest(3, 4.0).1, size_pt(56.0, 42.0));
}

/// An image shown, hidden or given another natural size in a box sized by
/// its content lays out as in a new tree.
#[test]
fn a_box_sized_by_its_content_follows_its_image() {
    let mut c = core();
    let view = |id| Op::Create { id, tag: Tag::View };
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    let source = |w, h| Op::SetProp {
        id: 5,
        prop: Prop::Source(Some(ImageSource {
            uri: "asset:/logo.png".into(),
            size: Some(size_pt(w, h)),
            scales: ImageScales::NONE,
            data: None,
        })),
    };
    apply(
        &mut c,
        vec![
            view(2),
            style_op(2, &[("width", StyleValue::Number(300.0))]),
            insert(ROOT_ID, 2),
            view(3),
            style_op(3, &[("alignSelf", StyleValue::Str("flex-start"))]),
            insert(2, 3),
            view(4),
            insert(3, 4),
            Op::Create {
                id: 5,
                tag: Tag::Image,
            },
            source(40.0, 30.0),
            insert(4, 5),
        ],
    );
    let size = |c: &mut Core<_>| frame_of(&c.commit().unwrap(), 3).unwrap().size;
    assert_eq!(size(&mut c), size_pt(40.0, 30.0));
    apply(&mut c, vec![source(60.0, 20.0)]);
    assert_eq!(size(&mut c), size_pt(60.0, 20.0));
    apply(
        &mut c,
        vec![style_op(5, &[("display", StyleValue::Str("none"))])],
    );
    assert_eq!(size(&mut c), size_pt(0.0, 0.0));
    apply(&mut c, vec![style_op(5, &[])]);
    assert_eq!(size(&mut c), size_pt(60.0, 20.0));
    apply(
        &mut c,
        vec![style_op(5, &[("width", StyleValue::Number(30.0))])],
    );
    assert_eq!(size(&mut c), size_pt(30.0, 10.0));
}
