use super::*;
use crate::{ListContentStyle, color::rgb, element::AdaptiveColor};

/// A stack with screen 3, its header's classes `names`.
fn page(c: &mut Core<FakeEngine>, names: &str) {
    apply(
        c,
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
            Op::SetProp {
                id: 3,
                prop: Prop::HeaderClass(names.into()),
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
}

/// The header's background and title colors a batch sends for screen 3.
fn header(batch: Option<MountBatch>) -> Option<(Option<Color>, Option<Color>)> {
    batch?.items.iter().find_map(|i| match i {
        MountItem::ScreenConfig { id: 3, config } => {
            Some((config.background_color, config.title_color))
        }
        _ => None,
    })
}

/// The sample tokens with `primary` set.
fn with_primary(color: crate::element::AdaptiveColor) -> crate::element::Tokens {
    let mut tokens = crate::element::tokens::sample();
    tokens.set_color("primary", color);
    tokens
}

#[test]
fn a_headers_token_classes_follow_the_tokens() {
    let mut c = core();
    page(&mut c, "bg-primary text-primary-foreground");
    let foreground = Some(Color::from(token("primary-foreground").light));
    assert_eq!(
        header(c.commit()),
        Some((Some(Color::from(token("primary").light)), foreground))
    );
    // The token's value changes: the header is sent with the new one.
    c.set_tokens(with_primary(AdaptiveColor::rgb(0x00ff00, 0x004400)));
    assert_eq!(
        header(c.commit()),
        Some((Some(Color::from(rgb(0x00ff00))), foreground))
    );
    // It stays the token's in the other appearance.
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color::from(rgb(0x004400))))
    );
    // The same values again send nothing.
    c.set_tokens(with_primary(AdaptiveColor::rgb(0x00ff00, 0x004400)));
    assert_eq!(header(c.commit()), None);
}

#[test]
fn a_header_without_token_classes_is_left_alone() {
    let mut c = core();
    page(&mut c, "bg-[#112233]");
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x1122_33ff)))
    );
    c.set_tokens(with_primary(rgb(0x00ff00).into()));
    assert_eq!(header(c.commit()), None);
}

#[test]
fn a_lists_content_token_classes_follow_the_tokens() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ListContentClass("p-(--radius) gap-2".into()),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit();
    let padding = |c: &Core<FakeEngine>| {
        let key = c.key(2).unwrap();
        let content = c.nodes[key as usize].list.as_ref().unwrap().content;
        (content.padding.top, content.row_gap)
    };
    assert_eq!(padding(&c), (px(12.0), px(8.0)));
    let mut tokens = crate::element::tokens::sample();
    tokens.set_number("radius", 20.0);
    c.set_tokens(tokens);
    c.commit();
    assert_eq!(padding(&c), (px(20.0), px(8.0)));
}

#[test]
fn a_lists_content_class_follows_window_breakpoints() {
    let make_list = |width: f32, content_class: &str, content_style: Option<ListContentStyle>| {
        let mut c = core();
        c.set_viewport(size_pt(width, 800.0));
        let mut ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("flex", StyleValue::Number(1.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(20.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ListContentClass(content_class.into()),
            },
        ];
        if let Some(style) = content_style {
            ops.push(Op::SetProp {
                id: 2,
                prop: Prop::ListContent(style),
            });
        }
        ops.push(Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        });
        apply(&mut c, ops);
        c.commit();
        let (mut next_id, mut cells) = (100, Vec::new());
        assert_eq!(render_binds(&mut c, &mut next_id, &mut cells, 20.0), 1);
        c.commit();
        (c, cells[0])
    };
    let h_padding = |c: &Core<FakeEngine>| {
        let key = c.key(2).unwrap();
        let p = c.nodes[key as usize].list.as_ref().unwrap().content.padding;
        (p.left, p.right)
    };
    let cell_frame = |c: &Core<FakeEngine>, cell: NodeId| {
        let key = c.key(cell).unwrap();
        c.nodes[key as usize].frame
    };
    let resize = |c: &mut Core<FakeEngine>, width: f32| {
        c.set_viewport(size_pt(width, 800.0));
        c.commit();
    };

    let (mut c, cell) = make_list(600.0, "px-2 md:px-8", None);
    let (fresh_600, fresh_600_cell) = make_list(600.0, "px-2 md:px-8", None);
    assert_eq!(h_padding(&c), (px(8.0), px(8.0)));
    assert_eq!(h_padding(&c), h_padding(&fresh_600));
    assert_eq!(cell_frame(&c, cell), cell_frame(&fresh_600, fresh_600_cell));
    assert_eq!(cell_frame(&c, cell), rect(8.0, 0.0, 584.0, 20.0));

    // Cross above the md breakpoint (768pt).
    resize(&mut c, 900.0);
    let (fresh_900, fresh_900_cell) = make_list(900.0, "px-2 md:px-8", None);
    assert_eq!(h_padding(&c), (px(32.0), px(32.0)));
    assert_eq!(h_padding(&c), h_padding(&fresh_900));
    assert_eq!(cell_frame(&c, cell), cell_frame(&fresh_900, fresh_900_cell));
    assert_eq!(cell_frame(&c, cell), rect(32.0, 0.0, 836.0, 20.0));

    // Cross back below the md breakpoint.
    resize(&mut c, 600.0);
    assert_eq!(h_padding(&c), (px(8.0), px(8.0)));
    assert_eq!(h_padding(&c), h_padding(&fresh_600));
    assert_eq!(cell_frame(&c, cell), cell_frame(&fresh_600, fresh_600_cell));
    assert_eq!(cell_frame(&c, cell), rect(8.0, 0.0, 584.0, 20.0));

    // `contentStyle` wins over `contentClass` across breakpoint changes.
    let override_style = ListContentStyle {
        padding: crate::EdgeInsets {
            left: px(4.0),
            right: px(4.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let (mut styled, styled_cell) = make_list(600.0, "px-2 md:px-8", Some(override_style));
    assert_eq!(h_padding(&styled), (px(4.0), px(4.0)));
    assert_eq!(
        cell_frame(&styled, styled_cell),
        rect(4.0, 0.0, 592.0, 20.0)
    );

    resize(&mut styled, 900.0);
    assert_eq!(h_padding(&styled), (px(4.0), px(4.0)));
    assert_eq!(
        cell_frame(&styled, styled_cell),
        rect(4.0, 0.0, 892.0, 20.0)
    );

    // Clearing `contentStyle` while above the breakpoint exposes `md:px-8`.
    apply(
        &mut styled,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::ListContent(ListContentStyle::default()),
        }],
    );
    styled.commit();
    assert_eq!(h_padding(&styled), (px(32.0), px(32.0)));
    assert_eq!(
        cell_frame(&styled, styled_cell),
        rect(32.0, 0.0, 836.0, 20.0)
    );

    resize(&mut styled, 600.0);
    assert_eq!(h_padding(&styled), (px(8.0), px(8.0)));
    assert_eq!(
        cell_frame(&styled, styled_cell),
        rect(8.0, 0.0, 584.0, 20.0)
    );
}

#[test]
fn a_headers_breakpoint_classes_follow_window_size_and_skip_unrelated_changes() {
    let mut c = core();
    c.set_viewport(size_pt(600.0, 800.0));
    page(&mut c, "bg-[#112233] md:bg-[#445566]");
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x1122_33ff)))
    );

    // Unrelated dark mode toggle does not resend a width-only header.
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    assert_eq!(header(c.commit()), None);

    // Crossing the breakpoint updates the header.
    c.set_viewport(size_pt(900.0, 800.0));
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x4455_66ff)))
    );
    c.set_viewport(size_pt(600.0, 800.0));
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x1122_33ff)))
    );

    // A header with neither width nor dark classes is left alone on both.
    let mut static_c = core();
    static_c.set_viewport(size_pt(600.0, 800.0));
    page(&mut static_c, "bg-[#112233]");
    assert_eq!(
        header(static_c.commit()).map(|h| h.0),
        Some(Some(Color(0x1122_33ff)))
    );
    static_c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    assert_eq!(header(static_c.commit()), None);
    static_c.set_viewport(size_pt(900.0, 800.0));
    assert_eq!(header(static_c.commit()), None);
}

#[test]
fn a_headers_breakpoint_classes_send_nothing_without_crossing_a_breakpoint() {
    let mut c = core();
    c.set_viewport(size_pt(600.0, 800.0));
    page(&mut c, "bg-[#112233] md:bg-[#445566]");
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x1122_33ff)))
    );

    // Resizing width without crossing md (768pt) sends no ScreenConfig.
    for width in [620.0, 700.0, 767.0, 600.0] {
        c.set_viewport(size_pt(width, 800.0));
        assert_eq!(header(c.commit()), None, "width {width}");
    }

    // Resizing height alone sends no ScreenConfig.
    for height in [820.0, 900.0, 500.0] {
        c.set_viewport(size_pt(600.0, height));
        assert_eq!(header(c.commit()), None, "height {height}");
    }

    // Crossing up to 768pt sends the updated ScreenConfig once.
    c.set_viewport(size_pt(768.0, 800.0));
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x4455_66ff)))
    );
    for width in [800.0, 900.0, 1024.0] {
        c.set_viewport(size_pt(width, 800.0));
        assert_eq!(header(c.commit()), None, "width {width}");
    }

    // Crossing back below 768pt sends the updated ScreenConfig once.
    c.set_viewport(size_pt(767.0, 800.0));
    assert_eq!(
        header(c.commit()).map(|h| h.0),
        Some(Some(Color(0x1122_33ff)))
    );
}
