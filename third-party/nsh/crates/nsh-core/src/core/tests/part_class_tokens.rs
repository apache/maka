use super::*;
use crate::{color::rgb, element::AdaptiveColor};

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
