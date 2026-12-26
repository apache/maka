use super::*;
use crate::{
    effects::{BlendMode, Cursor, Filter, GradientKind, Keyframes},
    geometry::{DefiniteLength, deg, px},
    style::{Color, FontFamily, Style},
    transform::TransformKind,
};

/// The Tailwind theme with the design tokens apps have.
fn themed() -> Theme {
    let mut theme = Theme::default();
    theme.set_tokens(&ui_theme());
    theme
}

fn ui_theme() -> crate::element::Tokens {
    crate::element::tokens::sample()
}

fn cx(states: u16) -> (ClassEnvironment, u16) {
    (ClassEnvironment::default(), states)
}

/// Applies `classes` with the given environment and states.
fn styled_with(
    classes: &str,
    env: ClassEnvironment,
    window: (f32, f32),
    states: u16,
) -> (Style, ClassProps) {
    let theme = themed();
    let list = parse(&theme, classes);
    assert!(
        list.unknown().is_empty(),
        "unknown classes: {:?}",
        list.unknown()
    );
    let mut style = Style::default();
    let mut props = ClassProps::default();
    let group = |_: &str| 0;
    let context = Context {
        env,
        window: crate::geometry::size_pt(window.0, window.1),
        rtl: false,
        states,
        position: 0,
        group: &group,
    };
    list.apply(&context, &theme, &mut style, &mut props, |_| {});
    // As the core does: the style's node props.
    style.node_props(&mut props);
    (style, props)
}

#[test]
fn arbitrary_font_feature_settings() {
    let s = styled("tabular-nums [font-feature-settings:'tnum'_0,'ss01'_2]");
    assert_eq!(
        styled("tabular-nums font-features-[\"tnum\"_0,'ss01'_2]")
            .text
            .font_feature_settings,
        s.text.font_feature_settings
    );
    assert_eq!(
        styled("font-features-['a\\_b1'_2]")
            .text
            .font_feature_settings,
        crate::FontFeatureSettings::new(&[(*b"a_b1", 2)])
    );
    assert_eq!(
        s.text
            .font_feature_settings
            .unwrap()
            .effective(s.text.font_variant.unwrap())
            .collect::<Vec<_>>(),
        [(*b"ss01", 2), (*b"tnum", 0)]
    );
    assert_eq!(
        styled("[font-feature-settings:normal]")
            .text
            .font_feature_settings,
        Some(Default::default())
    );
    assert_eq!(
        styled("font-features-['liga'_0] font-features-[normal]")
            .text
            .font_feature_settings,
        Some(Default::default())
    );
    for invalid in [
        "[font-feature-settings:liga]",
        "font-features-[liga]",
        "-font-features-['liga']",
    ] {
        assert!(!parse(&themed(), invalid).unknown().is_empty(), "{invalid}");
    }
}

#[test]
fn arbitrary_font_variation_settings() {
    let settings = |classes| styled(classes).text.font_variation_settings;
    assert_eq!(
        settings("[font-variation-settings:'GRAD'_150,'wdth'_75]"),
        crate::FontVariationSettings::parse("'GRAD' 150, 'wdth' 75")
    );
    assert_eq!(
        settings("[font-variation-settings:'GRAD'_150] [font-variation-settings:normal]"),
        Some(Default::default())
    );
    for invalid in [
        "[font-variation-settings:GRAD]",
        "[font-variation-settings:'GRAD']",
        "-[font-variation-settings:'GRAD'_150]",
    ] {
        assert!(!parse(&themed(), invalid).unknown().is_empty(), "{invalid}");
    }
}

fn styled(classes: &str) -> Style {
    let (env, states) = cx(0);
    styled_with(classes, env, (390.0, 844.0), states).0
}

#[test]
fn spacing_and_layout() {
    let s = styled(
        "flex flex-row items-center justify-between gap-3 p-4 px-2 -mt-1 w-1/2 h-12 min-w-0",
    );
    assert_eq!(s.layout.flex_direction, taffy::FlexDirection::Row);
    assert_eq!(s.layout.align_items, taffy::AlignItems::CENTER);
    assert_eq!(s.layout.justify_content, taffy::AlignContent::SPACE_BETWEEN);
    assert_eq!(s.layout.gap.width, taffy::LengthPercentage::length(12.0));
    assert_eq!(s.layout.padding.left, taffy::LengthPercentage::length(8.0));
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(16.0));
    assert_eq!(
        s.layout.margin.top,
        taffy::LengthPercentageAuto::length(-4.0)
    );
    assert_eq!(s.layout.size.width, taffy::Dimension::percent(0.5));
    assert_eq!(s.layout.size.height, taffy::Dimension::length(48.0));
    let s = styled("flex-[2]");
    assert_eq!(s.layout.flex_grow, 2.0);
    let s = styled("flex-[3_0_50%]");
    assert_eq!((s.layout.flex_grow, s.layout.flex_shrink), (3.0, 0.0));
    assert_eq!(s.layout.flex_basis, taffy::Dimension::percent(0.5));
    // CSS's shorthand, read as a style's `flex` is.
    let s = styled("flex-[auto]");
    assert_eq!((s.layout.flex_grow, s.layout.flex_shrink), (1.0, 1.0));
    assert_eq!(s.layout.flex_basis, taffy::Dimension::auto());
    let s = styled("flex-[2_1rem]");
    assert_eq!((s.layout.flex_grow, s.layout.flex_shrink), (2.0, 1.0));
    assert_eq!(s.layout.flex_basis, taffy::Dimension::length(16.0));
    let s = styled("p-[13px] m-auto inset-0 absolute size-10 basis-1/3 flex-1");
    assert_eq!(s.layout.padding.left, taffy::LengthPercentage::length(13.0));
    assert_eq!(s.layout.margin.left, taffy::LengthPercentageAuto::auto());
    assert_eq!(s.layout.position, taffy::Position::Absolute);
    assert_eq!(
        s.layout.inset.right,
        taffy::LengthPercentageAuto::length(0.0)
    );
    assert_eq!(s.layout.size.height, taffy::Dimension::length(40.0));
    assert_eq!(s.layout.flex_grow, 1.0);
    // CSS's automatic minimum; unset, a minimum is 0 (Yoga's).
    let s = styled("min-w-auto min-h-auto");
    assert_eq!(s.layout.min_size.width, taffy::LengthPercentageAuto::auto());
    assert_eq!(
        s.layout.min_size.height,
        taffy::LengthPercentageAuto::auto()
    );
}

#[test]
fn physical_classes_keep_their_sides_right_to_left() {
    // As in CSS, and as style keys do: the core lays left and right out
    // where they say in either direction, so a class needs no direction.
    let theme = themed();
    let resolve = |classes: &str, rtl: bool| {
        let list = parse(&theme, classes);
        assert_eq!(list.deps() & deps::RTL, 0, "{classes}");
        let group = |_: &str| 0;
        let cx = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(390.0, 844.0),
            rtl,
            states: 0,
            position: 0,
            group: &group,
        };
        let mut style = Style::default();
        list.apply(&cx, &theme, &mut style, &mut ClassProps::default(), |_| {});
        style
    };
    for rtl in [false, true] {
        let s = resolve("pl-4 mr-2 left-1", rtl);
        assert_eq!(s.layout.padding.left, taffy::LengthPercentage::length(16.0));
        assert_eq!(
            s.layout.margin.right,
            taffy::LengthPercentageAuto::length(8.0)
        );
        assert_eq!(
            s.layout.inset.left,
            taffy::LengthPercentageAuto::length(4.0)
        );
    }
    let s = resolve("text-left", true);
    assert_eq!(s.text.text_align, Some(crate::style::TextAlign::Left));
    assert!(s.text.text_align_physical);
    // `text-start` and `text-end` follow the direction, as CSS's `start`
    // and `end`.
    let s = resolve("text-end", true);
    assert_eq!(s.text.text_align, Some(crate::style::TextAlign::Right));
    assert!(!s.text.text_align_physical);
    let s = resolve(
        "text-start ps-4 me-2 start-1 rounded-s-lg border-e-2 px-2",
        true,
    );
    assert_eq!(s.text.text_align, Some(crate::style::TextAlign::Left));
    assert!(!s.text.text_align_physical);
}

#[test]
fn space_gives_the_children_margins() {
    // `space-x-4` is `:where(& > :not(:last-child)) { margin-inline-end }`:
    // the view's children get it, not the view (no gap).
    let (s, props) = styled_with(
        "gap-2 space-x-4 -space-y-px",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    assert_eq!(s.layout.gap.width, taffy::LengthPercentage::length(8.0));
    assert_eq!(s.layout.gap.height, taffy::LengthPercentage::length(8.0));
    assert_eq!(
        s.layout.margin.right,
        taffy::LengthPercentageAuto::length(0.0)
    );
    let space = props.space.unwrap();
    let margin = |n: f32| crate::PropertyValue::Lpa(taffy::LengthPercentageAuto::length(n));
    assert_eq!(space.x, Some(margin(16.0)));
    assert_eq!(space.y, Some(margin(-1.0)));
    assert!(!space.reverse_x);
    let (_, props) = styled_with(
        "space-y-reverse space-y-2",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    let space = props.space.unwrap();
    assert!(space.reverse_y);
    let mut child = Style::default();
    space.apply(&mut child, false, false);
    assert_eq!(
        child.layout.margin.top,
        taffy::LengthPercentageAuto::length(8.0)
    );
    assert_eq!(
        child.layout.margin.bottom,
        taffy::LengthPercentageAuto::length(0.0)
    );
}

#[test]
fn widths_without_a_color_are_current_color() {
    let theme = themed();
    let resolve = |classes: &str, current: CurrentColor| {
        let list = parse(&theme, classes);
        let group = |_: &str| 0;
        let cx = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(390.0, 844.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        let mut style = Style::default();
        list.apply_with(
            &cx,
            &NO_TREE,
            &theme,
            current,
            DEFAULT_CH,
            &mut style,
            &mut ClassProps::default(),
            |_| {},
        );
        style
    };
    let white = Color(0xffff_ffff);
    let inherited = CurrentColor {
        inherited: Some(white),
        inline: None,
    };
    // Preflight's `border: 0 solid` is `currentColor`; so are a ring's and
    // an outline's: the inherited text color...
    let s = resolve("border-2 outline ring", inherited);
    assert_eq!(s.view.borders.colors, [white; 4]);
    assert_eq!(s.view.outline.color, white);
    let e = s.view.effects.unwrap();
    assert_eq!(e.box_shadows[0].color, white);
    assert_ne!(parse(&theme, "border").deps() & deps::CURRENT_COLOR, 0);
    assert_ne!(
        parse(&theme, "inset-ring-2").deps() & deps::CURRENT_COLOR,
        0
    );
    assert_eq!(
        parse(&theme, "border-red-500 p-4").deps() & deps::CURRENT_COLOR,
        0
    );
    // A template image's tint (#5077).
    let s = resolve("tint-current", inherited);
    assert_eq!(s.view.tint_color, Some(white));
    let s = resolve("tint-current text-red-500", inherited);
    assert_eq!(s.view.tint_color, Some(Color(0xfb2c_36ff)));
    assert_ne!(
        parse(&theme, "tint-current").deps() & deps::CURRENT_COLOR,
        0
    );
    // ...or the node's own, a class's or its inline style's...
    let red = Color(0xfb2c_36ff);
    let s = resolve("border-t text-red-500 inset-ring", inherited);
    assert_eq!(s.view.borders.colors[0], red);
    assert_eq!(s.view.effects.unwrap().box_shadows[0].color, red);
    let blue = Color(0x0000_ffff);
    let s = resolve(
        "border text-red-500",
        CurrentColor {
            inherited: Some(white),
            inline: Some(blue),
        },
    );
    assert_eq!(s.view.borders.colors[0], blue);
    // ...whichever comes first; a color class wins wherever it is.
    let s = resolve(
        "border-sky-500 border-2 outline-red-500 outline-dashed",
        inherited,
    );
    assert_eq!(s.view.borders.colors[0], Color(0x00a6_f4ff));
    assert_eq!(s.view.outline.color, red);
    // Without one, React Native's black, as inline styles have it.
    let s = resolve("border", CurrentColor::default());
    assert_eq!(s.view.borders.colors[0], Color::BLACK);
}

#[test]
fn later_classes_win() {
    let s = styled("p-4 p-2 bg-red-500 bg-blue-500");
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(8.0));
    assert_eq!(s.view.background_color, Color(0x2b7f_ffff));
    // Variants apply after plain utilities, whatever the order.
    let (s, _) = styled_with(
        "active:bg-red-500 bg-blue-500",
        ClassEnvironment::default(),
        (390.0, 844.0),
        state::PRESSED,
    );
    assert_eq!(s.view.background_color, Color(0xfb2c_36ff));
}

#[test]
fn colors_and_opacity() {
    let s = styled("bg-white/50 text-zinc-900 border border-[#ff0000] opacity-75");
    assert_eq!(s.view.background_color, Color(0xffff_ff80));
    assert_eq!(s.text.color, Some(Color(0x1818_1bff)));
    assert_eq!(s.view.borders.widths.to_array().map(|w| w.0), [1.0; 4]);
    assert_eq!(s.view.borders.colors[0], Color(0xff00_00ff));
    assert_eq!(s.view.opacity, 0.75);
    // `border-none` is `border-style: none`: no border, in any order, and a
    // later style shows it again.
    for classes in [
        "border-2 border-none",
        "border-none border-2",
        "border-hidden border-t-4",
    ] {
        let s = styled(classes);
        assert!(!s.view.borders.is_visible(), "{classes}");
        assert_eq!(s.layout.border.top, taffy::LengthPercentage::length(0.0));
    }
    let (env, states) = cx(0);
    let (s, _) = styled_with(
        "border border-none md:border-solid",
        env,
        (800.0, 844.0),
        states,
    );
    assert_eq!(s.view.borders.widths.to_array().map(|w| w.0), [1.0; 4]);
    let s = styled("bg-[rgb(0_0_255)]/25 text-black/[0.5]");
    assert_eq!(s.view.background_color, Color(0x0000_ff40));
    assert_eq!(s.text.color, Some(Color(0x0000_0080)));
}

#[test]
fn theme_tokens() {
    let ui = ui_theme();
    let dark = ClassEnvironment {
        dark: true,
        ..Default::default()
    };
    let s = styled("bg-primary text-muted-foreground border border-border rounded-(--radius)");
    assert_eq!(
        s.view.background_color,
        Color::from(ui.color("primary").unwrap().light)
    );
    assert_eq!(
        s.text.color,
        Some(Color::from(ui.color("muted-foreground").unwrap().light))
    );
    assert_eq!(
        s.view.borders.colors[0],
        Color::from(ui.color("border").unwrap().light)
    );
    assert_eq!(s.view.border_radius, px(ui.number("radius").unwrap()));
    let (s, _) = styled_with(
        "bg-primary text-(--muted-foreground)",
        dark,
        (390.0, 844.0),
        0,
    );
    assert_eq!(
        s.view.background_color,
        Color::from(ui.color("primary").unwrap().dark)
    );
    assert_eq!(
        s.text.color,
        Some(Color::from(ui.color("muted-foreground").unwrap().dark))
    );
    // Opacity modifiers, longer prefixes, variants, the long form.
    let s = styled("bg-primary/50 border-t-2 border-t-ring");
    assert_eq!(
        s.view.background_color,
        Color::from(ui.color("primary").unwrap().light).with_alpha(0.5)
    );
    assert_eq!(
        s.view.borders.colors[0],
        Color::from(ui.color("ring").unwrap().light)
    );
    // Parts and props: shadows, rings, gradients, the caret, placeholders.
    let (s, props) = styled_with(
        "shadow-md shadow-primary ring-2 ring-ring bg-linear-to-r from-primary to-accent caret-primary placeholder:text-muted-foreground",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    assert_eq!(
        props.caret_color,
        Some(Color::from(ui.color("primary").unwrap().light))
    );
    assert_eq!(
        props.placeholder_color,
        Some(Color::from(ui.color("muted-foreground").unwrap().light))
    );
    let e = s.view.effects.as_ref().unwrap();
    assert!(
        e.box_shadows
            .iter()
            .any(|l| l.color == Color::from(ui.color("ring").unwrap().light))
    );
    // The shadow's color keeps each layer's alpha.
    assert!(
        e.box_shadows
            .iter()
            .any(|l| l.color.0 >> 8 == Color::from(ui.color("primary").unwrap().light).0 >> 8)
    );
    let g = &e.background_images[0];
    assert_eq!(
        g.stops[0].color,
        Color::from(ui.color("primary").unwrap().light)
    );
    let accent = ui.color("accent").unwrap();
    assert_eq!(g.stops.last().unwrap().color, Color::from(accent.light));
    let (s, _) = styled_with("dark:bg-accent", dark, (390.0, 844.0), 0);
    assert_eq!(s.view.background_color, Color::from(accent.dark));
    let s = styled("text-(length:--font-size) rounded-(--radius-lg)");
    assert_eq!(s.text.font_size, Some(px(ui.number("font-size").unwrap())));
    assert_eq!(s.view.border_radius, px(ui.number("radius-lg").unwrap()));
    // Later utilities still win, in both appearances.
    let (s, _) = styled_with("bg-primary bg-red-500", dark, (390.0, 844.0), 0);
    assert_eq!(s.view.background_color, Color(0xfb2c_36ff));
    let list = parse(&themed(), "bg-primary p-4");
    assert_ne!(list.deps() & deps::THEME, 0);
    assert_ne!(list.deps() & deps::DARK, 0);
    assert_eq!(parse(&themed(), "bg-red-500").deps() & deps::THEME, 0);
    // Names that are no token, and variables there are not.
    let list = parse(&themed(), "bg-nope text-(--nope) w-primary");
    assert_eq!(list.unknown().len(), 3);
}

#[test]
fn number_tokens_take_the_value_type_of_their_utility() {
    // A factor for `scale`, a length for `ring` and `ring-offset`, with or
    // without the `length:` hint: each as its arbitrary value would be.
    let mut tokens = ui_theme();
    tokens.set_number("press", 0.97);
    tokens.set_number("squash", 0.93);
    tokens.set_number("ring-width", 3.0);
    tokens.set_number("ring-gap", 2.0);
    let mut theme = Theme::default();
    theme.set_tokens(&tokens);
    let same = |token: &str, literal: &str| {
        let (a, b) = (styled_in(&theme, token), styled_in(&theme, literal));
        assert_eq!(a.view.transform, b.view.transform, "{token} vs {literal}");
        assert_eq!(a.view.effects, b.view.effects, "{token} vs {literal}");
    };
    same("scale-(--press)", "scale-[0.97]");
    same("scale-(number:--press)", "scale-[0.97]");
    same(
        "scale-x-(--press) scale-y-(--squash)",
        "scale-x-[0.97] scale-y-[0.93]",
    );
    same("-scale-(--press)", "-scale-[0.97]");
    same("ring-(length:--ring-width)", "ring-3");
    same("ring-(--ring-width)", "ring-3");
    same(
        "ring-2 ring-offset-(length:--ring-gap)",
        "ring-2 ring-offset-2",
    );
    same("inset-ring-(length:--ring-width)", "inset-ring-3");
    let op = styled_in(&theme, "scale-(--press)").view.transform.ops()[0];
    assert_eq!(op.kind, TransformKind::Scale);
    assert!((op.value - 0.97).abs() < 1e-6);
    // A color is no factor, a factor no length.
    for class in [
        "scale-(--primary)",
        "scale-(length:--press)",
        "ring-(number:--ring-width)",
    ] {
        assert_eq!(parse(&theme, class).unknown().len(), 1, "{class}");
    }
    // A state variant takes it too.
    let list = parse(&theme, "active:scale-(--press)");
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let group = |_: &str| 0;
    let mut pressed = Style::default();
    let context = Context {
        env: ClassEnvironment::default(),
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states: state::PRESSED,
        position: 0,
        group: &group,
    };
    list.apply(
        &context,
        &theme,
        &mut pressed,
        &mut ClassProps::default(),
        |_| {},
    );
    assert!((pressed.view.transform.ops()[0].value - 0.97).abs() < 1e-6);
    // Other lengths keep their pixels.
    let (a, b) = (
        styled_in(&theme, "p-(--ring-width)"),
        styled_in(&theme, "p-[3px]"),
    );
    assert_eq!(a.layout.padding, b.layout.padding);
}

#[test]
fn tailwind_colors_win_over_tokens_and_tokens_come_from_the_theme() {
    let mut theme = Theme::from_json(r##"{ "colors": { "primary": "#ff0000" } }"##).unwrap();
    let mut ui = crate::element::Tokens::default();
    ui.set_number("radius-card", 10.0);
    ui.set_color(
        "chart-up",
        crate::element::AdaptiveColor::rgb(0x00ff00, 0x008800),
    );
    ui.set_color(
        "chart-grid",
        crate::element::AdaptiveColor::rgb(0x0000ff, 0x0000ff),
    );
    theme.set_tokens(&ui);
    let group = |_: &str| 0;
    let apply = |classes: &str, dark: bool| {
        let list = parse(&theme, classes);
        assert!(list.unknown().is_empty(), "{:?}", list.unknown());
        let mut style = Style::default();
        let context = Context {
            env: ClassEnvironment {
                dark,
                ..Default::default()
            },
            window: crate::geometry::size_pt(390.0, 844.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        list.apply(
            &context,
            &theme,
            &mut style,
            &mut ClassProps::default(),
            |_| {},
        );
        style
    };
    assert_eq!(
        apply("bg-primary", false).view.background_color,
        Color(0xff00_00ff)
    );
    assert_eq!(
        apply("bg-chart-up", false).view.background_color,
        Color(0x00ff_00ff)
    );
    assert_eq!(
        apply("bg-chart-up", true).view.background_color,
        Color(0x0088_00ff)
    );
    // A color set in one mode only is used in both.
    let s = apply("border border-chart-grid rounded-(--radius-card)", true);
    assert_eq!(s.view.borders.colors[0], Color(0x0000_ffff));
    assert_eq!(s.view.border_radius, px(10.0));
}

#[test]
fn typography() {
    let s = styled(
        "text-lg font-semibold italic tracking-wide leading-tight underline decoration-wavy decoration-red-500 uppercase text-center tabular-nums",
    );
    assert_eq!(s.text.font_size, Some(px(18.0)));
    assert_eq!(s.text.font_weight, Some(600));
    assert_eq!(s.text.italic, Some(true));
    assert_eq!(s.text.letter_spacing_em, Some(0.025));
    assert_eq!(s.text.line_height_multiple, Some(1.25));
    assert!(s.text.decoration.unwrap().underline);
    assert_eq!(
        s.text.decoration_style,
        Some(crate::style::DecorationStyle::Wavy)
    );
    assert_eq!(s.text.decoration_color, Some(Color(0xfb2c_36ff)));
    assert_eq!(s.text.text_align, Some(crate::style::TextAlign::Center));
    // Tailwind's CSS: `-webkit-font-smoothing: antialiased`, and `auto`
    // for `subpixel-antialiased`.
    assert_eq!(
        styled("antialiased").text.font_smoothing,
        Some(crate::FontSmoothing::Antialiased)
    );
    assert_eq!(
        styled("subpixel-antialiased").text.font_smoothing,
        Some(crate::FontSmoothing::Auto)
    );
    assert!(
        s.text
            .font_variant
            .unwrap()
            .has(crate::style::FontVariant::TABULAR_NUMS)
    );
    // A unitless arbitrary line height is a multiple of the font size, as
    // in CSS (`line-height: 1.5`); lengths are points.
    let s = styled("text-base leading-[1.5]");
    assert_eq!(s.text.line_height_multiple, Some(1.5));
    assert_eq!(s.text.line_height, None);
    let s = styled("text-sm/[1.25]");
    assert_eq!(s.text.line_height_multiple, Some(1.25));
    assert_eq!(styled("leading-[150%]").text.line_height_em, Some(1.5));
    assert_eq!(styled("leading-[2em]").text.line_height_em, Some(2.0));
    assert_eq!(styled("leading-[22px]").text.line_height, Some(px(22.0)));
    assert_eq!(styled("leading-6").text.line_height, Some(px(24.0)));
    // `leading-*` wins over a size's own line height whatever the order
    // or the variant (`line-height: var(--tw-leading, ...)`).
    let s = styled("leading-tight text-lg");
    assert_eq!(s.text.font_size, Some(px(18.0)));
    assert_eq!(s.text.line_height_multiple, Some(1.25));
    let (env, states) = cx(0);
    let (s, _) = styled_with("leading-tight md:text-lg", env, (800.0, 844.0), states);
    assert_eq!(s.text.line_height_multiple, Some(1.25));
    assert_eq!(
        styled("text-lg").text.line_height_multiple,
        Some(1.75 / 1.125)
    );
    // An explicit `/<line>` is the size utility's own line height.
    assert_eq!(styled("text-lg/6").text.line_height, Some(px(24.0)));
    // `normal-nums` resets `font-variant-numeric` only.
    let s = styled("small-caps tabular-nums normal-nums");
    assert_eq!(
        s.text.font_variant,
        Some(crate::style::FontVariant(
            crate::style::FontVariant::SMALL_CAPS
        ))
    );
    let s = styled("text-sm/6 font-mono");
    assert_eq!(s.text.font_size, Some(px(14.0)));
    assert_eq!(s.text.line_height, Some(px(24.0)));
    assert_eq!(s.text.font_family.unwrap().name().as_ref(), "monospace");
    let (_, props) = styled_with("truncate", ClassEnvironment::default(), (390.0, 844.0), 0);
    assert_eq!(props.number_of_lines, Some(1));
    assert_eq!(props.no_wrap, Some(true));
    // `text-indent`: Tailwind's spacing steps in points, `em` relative to
    // the font size, and no negative class (the first line would hang).
    assert_eq!(styled("indent-4").text.text_indent, Some(px(16.0)));
    let negative = parse(&themed(), "-indent-2");
    let unknown: Vec<&str> = negative.unknown().iter().map(|s| &**s).collect();
    assert_eq!(unknown, ["-indent-2"]);
    let s = styled("indent-[2em]");
    assert_eq!(s.text.text_indent, None);
    assert_eq!(s.text.text_indent_em, Some(2.0));
}

#[test]
fn shadows_and_rings() {
    let s = styled("shadow-md");
    let e = s.view.effects.as_ref().unwrap();
    assert_eq!(e.box_shadows.len(), 2);
    assert_eq!(e.box_shadows[0].offset_y, px(4.0));
    assert_eq!(e.box_shadows[0].spread, px(-1.0));
    let s = styled("shadow-lg shadow-blue-500/50 ring-2 ring-offset-2 ring-red-500");
    let e = s.view.effects.as_ref().unwrap();
    // Ring offset, ring, then the two shadow layers.
    assert_eq!(e.box_shadows.len(), 4);
    assert_eq!(e.box_shadows[0].spread, px(2.0));
    assert_eq!(e.box_shadows[0].color, Color(0xffff_ffff));
    assert_eq!(e.box_shadows[1].spread, px(4.0));
    assert_eq!(e.box_shadows[1].color, Color(0xfb2c_36ff));
    assert_eq!(e.box_shadows[2].color, Color(0x2b7f_ff80));
    // A color replaces each layer's, alpha too (Tailwind's
    // `--tw-shadow-color` at `--tw-shadow-alpha`, 100%).
    let s = styled("shadow-sm shadow-red-500");
    let e = s.view.effects.as_ref().unwrap();
    assert_eq!(e.box_shadows[0].color, Color(0xfb2c_36ff));
    assert!(styled("shadow-md shadow-none").view.effects.is_none());
    // A size's modifier is the layers' alpha, and the color's.
    let s = styled("shadow-xl/20");
    let e = s.view.effects.as_ref().unwrap();
    assert_eq!(e.box_shadows[0].color, Color(0x0000_0033));
    let s = styled("shadow-red-500/50 shadow-xl/20");
    let e = s.view.effects.as_ref().unwrap();
    assert_eq!(e.box_shadows[0].color, Color(0xfb2c_361a));
    // Arbitrary layers take colors and modifiers too.
    let s = styled("shadow-[0_35px_35px_red]/20");
    let e = s.view.effects.as_ref().unwrap();
    assert_eq!(e.box_shadows[0].color, Color(0xff00_0033));
    // `currentColor` everywhere Tailwind has `-current`.
    let s =
        styled("text-red-500 shadow-md shadow-current/50 ring-2 ring-offset-2 ring-offset-current");
    let e = s.view.effects.as_ref().unwrap();
    let red = Color(0xfb2c_36ff);
    assert_eq!(e.box_shadows[0].color, red);
    assert_eq!(e.box_shadows[2].color, red.with_alpha(0.5));
    let s = styled("text-red-500 bg-current/50 decoration-current");
    assert_eq!(s.view.background_color, red.with_alpha(0.5));
    assert_eq!(s.text.decoration_color, Some(red));
    let s = styled("text-red-500 drop-shadow-md drop-shadow-current");
    match s.view.effects.as_ref().unwrap().filters[0] {
        Filter::DropShadow { color, .. } => assert_eq!(color, red),
        f => panic!("{f:?}"),
    }
    let s = styled("drop-shadow-blue-500/50 drop-shadow-lg");
    match s.view.effects.as_ref().unwrap().filters[0] {
        Filter::DropShadow { color, .. } => assert_eq!(color, Color(0x2b7f_ff80)),
        f => panic!("{f:?}"),
    }
}

#[test]
fn bg_clip_text() {
    let s = styled("bg-clip-text text-transparent bg-linear-to-r from-blue-500 to-pink-500");
    let e = s.view.effects.as_ref().unwrap();
    assert!(e.background_clip_text);
    assert_eq!(e.background_images.len(), 1);
    let s = styled("bg-clip-text bg-clip-border");
    assert!(
        s.view
            .effects
            .as_ref()
            .is_none_or(|e| !e.background_clip_text)
    );
}

#[test]
fn gradients() {
    let s = styled("bg-linear-to-r from-blue-500 via-purple-500 via-40% to-pink-500");
    let g = &s.view.effects.as_ref().unwrap().background_images[0];
    assert_eq!(g.kind, GradientKind::Linear { angle: deg(90.0) });
    // Tailwind's stops, and between them stops sampled in Oklab (Tailwind
    // writes `in oklab`).
    let blue = Color(0x2b7f_ffff);
    let purple = Color(0xad46_ffff);
    let pink = Color(0xf633_9aff);
    let at = |stop: &crate::effects::ColorStop| match stop.position {
        Some(DefiniteLength::Fraction(f)) => f.0,
        _ => panic!("placed by fractions"),
    };
    assert!(g.stops.len() > 3);
    assert_eq!((g.stops[0].color, at(&g.stops[0])), (blue, 0.0));
    let via = g.stops.iter().position(|s| s.color == purple).unwrap();
    assert!((at(&g.stops[via]) - 0.4).abs() < 1e-6);
    let last = g.stops.last().unwrap();
    assert_eq!((last.color, at(last)), (pink, 1.0));
    assert!(g.stops.windows(2).all(|w| at(&w[0]) < at(&w[1])));
    // Halfway from blue to purple, the Oklab mix (CSS's `color-mix(in
    // oklab, ...)`), not the sRGB one.
    let mid = g
        .stops
        .iter()
        .find(|s| (at(s) - 0.2).abs() < 1e-6)
        .expect("a stop halfway");
    assert_eq!(
        mid.color,
        crate::css::color("color-mix(in oklab, #2b7fff, #ad46ff)").unwrap()
    );
    let s = styled("bg-linear-to-br from-red-500");
    let g = &s.view.effects.as_ref().unwrap().background_images[0];
    assert!(matches!(
        g.kind,
        GradientKind::LinearCorner {
            right: true,
            bottom: true
        }
    ));
    assert_eq!(g.stops[1].color, Color::TRANSPARENT);
    let s = styled("bg-[linear-gradient(45deg,red,blue)]");
    let g = &s.view.effects.as_ref().unwrap().background_images[0];
    assert_eq!(g.kind, GradientKind::Linear { angle: deg(45.0) });
    assert_eq!(g.stops.len(), 2);
    // At an arbitrary position Tailwind writes no `in oklab`: CSS's default,
    // Oklab with the palette's (OKLCH) colors, sRGB with legacy ones.
    let stops = |classes: &str| {
        styled(classes).view.effects.unwrap().background_images[0]
            .stops
            .len()
    };
    assert!(stops("bg-linear-[25deg] from-red-500 to-blue-500") > 2);
    assert_eq!(stops("bg-linear-[25deg] from-[#f00] to-[rgb(0_0_255)]"), 2);
    assert!(stops("bg-linear-[25deg] from-[#f00] to-[oklch(60%_0.2_250)]") > 2);
    assert!(stops("bg-linear-45 from-[#f00] to-[#00f]") > 2);
    assert!(stops("bg-conic from-[#f00] to-[#00f]") > 2);
    assert_eq!(stops("bg-conic-[90deg] from-[#f00] to-[#00f]"), 2);
    let s = styled("bg-[repeating-linear-gradient(90deg,red_0px,blue_10px)]");
    let g = &s.view.effects.as_ref().unwrap().background_images[0];
    assert!(g.repeating);
    assert_eq!(g.stops[1].position, Some(DefiniteLength::from(px(10.0))));
}

#[test]
fn state_backgrounds_show_over_gradients() {
    let classes = "bg-linear-to-b from-zinc-700 to-zinc-800 active:bg-zinc-600";
    let pressed = |classes| {
        let (env, _) = cx(0);
        styled_with(classes, env, (390.0, 844.0), state::PRESSED).0
    };
    assert!(
        !styled(classes)
            .view
            .effects
            .as_ref()
            .unwrap()
            .background_images
            .is_empty()
    );
    let s = pressed(classes);
    assert!(s.view.effects.is_none());
    assert_eq!(s.view.background_color, Color(0x52_52_5c_ff));
    let s = pressed("text-red-500 bg-linear-to-b from-zinc-700 active:bg-current");
    assert!(s.view.effects.is_none());
    assert_eq!(s.view.background_color, s.text.color.unwrap());
    // A state that sets its own gradient keeps it.
    let s = pressed("bg-linear-to-b from-zinc-700 active:bg-zinc-600 active:from-zinc-500");
    assert_eq!(s.view.effects.as_ref().unwrap().background_images.len(), 1);
    // A later plain color is not feedback.
    let env = ClassEnvironment {
        dark: true,
        ..Default::default()
    };
    let (s, _) = styled_with(
        "bg-linear-to-b from-zinc-700 active:bg-zinc-600 dark:bg-black",
        env,
        (390.0, 844.0),
        state::PRESSED,
    );
    assert_eq!(s.view.effects.as_ref().unwrap().background_images.len(), 1);
    // Plain colors keep CSS's order: the gradient is drawn over them.
    let s = styled("bg-zinc-600 bg-linear-to-b from-zinc-700");
    assert_eq!(s.view.effects.as_ref().unwrap().background_images.len(), 1);
}

#[test]
fn transforms() {
    let s = styled("-translate-x-1/2 translate-y-2 rotate-45 scale-110");
    let ops = s.view.transform.ops();
    assert_eq!(ops[0].kind, TransformKind::TranslateXFraction);
    assert_eq!(ops[0].value, -0.5);
    assert_eq!(ops[1].kind, TransformKind::TranslateY);
    assert_eq!(ops[1].value, 8.0);
    assert_eq!(ops[2].kind, TransformKind::Rotate);
    assert_eq!(ops[3].kind, TransformKind::Scale);
    assert!((ops[3].value - 1.1).abs() < 1e-6);
    let t = s
        .view
        .transform
        .resolve_fractions(crate::geometry::size(px(100.0), px(40.0)));
    assert_eq!(t.ops()[0].kind, TransformKind::TranslateX);
    assert_eq!(t.ops()[0].value, -50.0);
    let kinds = |classes: &str| {
        styled(classes)
            .view
            .transform
            .ops()
            .iter()
            .map(|op| (op.kind, op.value))
            .collect::<Vec<_>>()
    };
    // `transform-none` is `transform: none`: the 3D rotations and the
    // skews; `translate`, `rotate` and `scale` are properties of their own.
    assert_eq!(
        kinds("translate-x-2 rotate-12 scale-90 rotate-x-45 skew-x-6 transform-none"),
        [
            (TransformKind::TranslateX, 8.0),
            (TransformKind::Rotate, 12.0),
            (TransformKind::Scale, 0.9),
        ]
    );
    assert_eq!(
        kinds("translate-x-2 rotate-12 scale-90 rotate-x-45 translate-none scale-none rotate-none"),
        [(TransformKind::RotateX, 45.0)]
    );
    // `rotate-z-*` is `rotateZ()` in `transform`, after `rotateX()` and
    // `rotateY()`, and composes with `rotate-*` (CSS's `rotate`, applied
    // after the transform).
    assert_eq!(
        kinds("rotate-z-30 rotate-x-45 rotate-12 scale-50"),
        [
            (TransformKind::Rotate, 12.0),
            (TransformKind::Scale, 0.5),
            (TransformKind::RotateX, 45.0),
            (TransformKind::Rotate, 30.0),
        ]
    );
    // `perspective-*` is CSS's `perspective`: its children's depth, no
    // step of its own transform.
    let s = styled("perspective-near rotate-x-45");
    assert_eq!(s.perspective, Some(px(300.0)));
    assert_eq!(
        kinds("perspective-near rotate-x-45"),
        [(TransformKind::RotateX, 45.0)]
    );
    // Every step Tailwind composes fits.
    assert_eq!(
        kinds(
            "translate-x-1 translate-y-2 rotate-3 scale-x-50 scale-y-75 rotate-x-6 rotate-y-12 rotate-z-45 skew-x-1 skew-y-2"
        )
        .len(),
        10
    );
}

#[test]
fn corner_shapes() {
    assert!(styled("rounded-xl corner-squircle").view.continuous_corners);
    assert!(
        !styled("corner-squircle corner-round")
            .view
            .continuous_corners
    );
}

#[test]
fn glass() {
    use crate::GlassEffect;
    assert_eq!(styled("glass").view.glass_effect, GlassEffect::Regular);
    assert_eq!(styled("glass-clear").view.glass_effect, GlassEffect::Clear);
    assert_eq!(
        styled("glass glass-none").view.glass_effect,
        GlassEffect::None
    );
    // A dialog's panel: the glass with its blur for other systems.
    assert_eq!(
        styled("rounded-2xl glass backdrop-blur-xl")
            .view
            .glass_effect,
        GlassEffect::Regular
    );
}

#[test]
fn effects_and_interaction() {
    let s = styled(
        "blur-sm brightness-125 backdrop-blur-md mix-blend-multiply outline-2 outline-offset-2 outline-blue-500 invisible cursor-pointer",
    );
    let e = s.view.effects.as_ref().unwrap();
    assert_eq!(
        e.filters,
        vec![
            crate::effects::Filter::Blur(px(8.0)),
            crate::effects::Filter::Brightness(1.25)
        ]
    );
    assert_eq!(
        e.backdrop_filters,
        vec![crate::effects::Filter::Blur(px(12.0))]
    );
    assert_eq!(s.view.blend_mode, BlendMode::Multiply);
    // Every layer of a drop shadow is a `drop-shadow()` of the chain, after
    // the other filters, as Tailwind's `--tw-drop-shadow`.
    use crate::effects::Filter;
    let filters = |classes| {
        styled(classes)
            .view
            .effects
            .map(|e| e.filters.clone())
            .unwrap_or_default()
    };
    let drop = |y: f32, blur: f32, alpha: u32| Filter::DropShadow {
        offset_x: px(0.0),
        offset_y: px(y),
        blur: px(blur),
        color: Color(alpha),
    };
    assert_eq!(
        filters("drop-shadow blur-sm"),
        vec![
            Filter::Blur(px(8.0)),
            drop(1.0, 2.0, 0x1a),
            drop(1.0, 1.0, 0x0f)
        ]
    );
    assert_eq!(filters("drop-shadow-md").len(), 1);
    assert_eq!(
        filters("drop-shadow-[0_1px_1px_#000,0_2px_4px_#f00]").len(),
        2
    );
    assert!(filters("drop-shadow drop-shadow-none").is_empty());
    assert_eq!(s.view.outline.width, px(2.0));
    assert_eq!(s.view.outline.offset, px(2.0));
    assert!(s.view.hidden);
    // `outline-<n>` is `outline-style: var(--tw-outline-style)`: solid
    // unless a style utility is anywhere in the string.
    use crate::style::BorderStyle;
    let outline = |classes| {
        let o = styled(classes).view.outline;
        (o.style, o.width)
    };
    assert_eq!(outline("outline-2"), (BorderStyle::Solid, px(2.0)));
    assert_eq!(outline("outline"), (BorderStyle::Solid, px(1.0)));
    assert_eq!(
        outline("outline-dashed outline-2"),
        (BorderStyle::Dashed, px(2.0))
    );
    assert_eq!(
        outline("outline-2 outline-dotted"),
        (BorderStyle::Dotted, px(2.0))
    );
    assert_eq!(outline("outline-none outline-2").1, px(0.0));
    assert_eq!(outline("outline-2 outline-hidden").1, px(0.0));
    // A style alone is CSS's initial `medium` width.
    assert_eq!(outline("outline-dashed"), (BorderStyle::Dashed, px(3.0)));
    assert_eq!(outline("outline-solid"), (BorderStyle::Solid, px(3.0)));
    let (env, states) = cx(state::FOCUSED);
    let (focused, _) = styled_with(
        "outline-2 focus:outline-dashed",
        env,
        (390.0, 844.0),
        states,
    );
    assert_eq!(
        (focused.view.outline.style, focused.view.outline.width),
        (BorderStyle::Dashed, px(2.0))
    );
    assert_eq!(s.view.cursor, Cursor::Pointer);
}

#[test]
fn cursors_keep_their_shapes() {
    use crate::style::StyleValue;

    for (name, expected) in [
        ("nwse-resize", Cursor::NwseResize),
        ("nw-resize", Cursor::NwResize),
        ("se-resize", Cursor::SeResize),
        ("nesw-resize", Cursor::NeswResize),
        ("ne-resize", Cursor::NeResize),
        ("sw-resize", Cursor::SwResize),
        ("col-resize", Cursor::ColResize),
        ("row-resize", Cursor::RowResize),
        ("ew-resize", Cursor::EwResize),
        ("ns-resize", Cursor::NsResize),
        ("n-resize", Cursor::NResize),
        ("e-resize", Cursor::EResize),
        ("s-resize", Cursor::SResize),
        ("w-resize", Cursor::WResize),
        ("move", Cursor::Move),
        ("text", Cursor::Text),
        ("vertical-text", Cursor::VerticalText),
    ] {
        let mut inline = Style::default();
        inline.set("cursor", StyleValue::Str(name)).unwrap();
        assert_eq!(inline.view.cursor, expected, "inline {name}");
        assert_eq!(
            styled(&format!("cursor-{name}")).view.cursor,
            expected,
            "{name}"
        );
        assert_eq!(
            styled(&format!("cursor-[{name}]")).view.cursor,
            expected,
            "arbitrary {name}"
        );
        assert_eq!(Cursor::parse(expected.name()), Some(expected));
    }
}

#[test]
fn transition_shorthand_obeys_motion_reduce_and_last_match() {
    for classes in [
        "[transition:none] duration-200",
        "duration-200 [transition:none]",
    ] {
        assert_eq!(styled(classes).view.transitions().count(), 0);
    }
    let classes = "[transition:all_250ms,opacity_150ms_ease-out] motion-reduce:transition-none";
    let normal = styled(classes);
    let tracks = normal.view.transitions().collect::<Vec<_>>();
    assert_eq!(tracks.len(), 2);
    assert!(!tracks[0].properties.has(crate::TransitionProps::OPACITY));
    assert_eq!(tracks[1].duration, 150.0);
    let exit = styled("[transition:opacity_150ms,transform_250ms] duration-100");
    assert_eq!(
        exit.view
            .transitions()
            .map(|t| t.duration)
            .collect::<Vec<_>>(),
        [100.0, 100.0]
    );
    let env = ClassEnvironment {
        reduce_motion: true,
        ..Default::default()
    };
    let (reduced, _) = styled_with(classes, env, (800.0, 600.0), 0);
    assert_eq!(reduced.view.transitions().count(), 0);
}

#[test]
fn transitions_and_animations() {
    let s = styled("transition-colors duration-300 ease-out delay-75");
    let t = s.view.transition.unwrap();
    assert_eq!(t.duration, 300.0);
    assert_eq!(t.delay, 75.0);
    assert_eq!(t.easing, [0.0, 0.0, 0.2, 1.0]);
    assert!(t.properties.has(crate::effects::TransitionProps::COLORS));
    assert!(!t.properties.has(crate::effects::TransitionProps::TRANSFORM));
    let s = styled("transition");
    let t = s.view.transition.unwrap();
    assert_eq!(t.duration, 150.0);
    assert!(t.properties.has(crate::effects::TransitionProps::FILTER));
    // NSH's spring: it times itself, so the duration is kept but not used.
    let t = styled("transition-transform ease-spring-[620,36]")
        .view
        .transition
        .unwrap();
    let spring = t.spring.expect("a spring");
    assert_eq!(
        (spring.stiffness, spring.damping, spring.mass),
        (620.0, 36.0, 1.0)
    );
    assert!((t.run_ms() - spring.settle_ms()).abs() < f32::EPSILON);
    let t = styled("transition ease-spring-[992,45,2]")
        .view
        .transition
        .unwrap();
    assert_eq!(t.spring.unwrap().mass, 2.0);
    // The later timing function wins.
    let t = styled("transition ease-spring-[620,36] ease-out")
        .view
        .transition
        .unwrap();
    assert_eq!((t.easing, t.spring), ([0.0, 0.0, 0.2, 1.0], None));
    for unknown in [
        "ease-spring-[620]",
        "ease-spring-[620,0]",
        "ease-spring",
        "ease-spring-620",
    ] {
        let list = parse(&themed(), unknown);
        assert_eq!(list.unknown(), [Box::<str>::from(unknown)], "{unknown}");
    }
    // A Bézier past 0..1 is kept as written: it overshoots.
    let t = styled("transition ease-[cubic-bezier(0.3,1.25,0.6,1)]")
        .view
        .transition
        .unwrap();
    assert_eq!((t.easing, t.spring), ([0.3, 1.25, 0.6, 1.0], None));
    // An argument that is not a number is not skipped over: it makes the
    // curve invalid, even with four numbers around it.
    for unknown in [
        "ease-[cubic-bezier(0.4,0,,0.2,1)]",
        "ease-[cubic-bezier(0.4,0,0.2,1,)]",
        "ease-[cubic-bezier(0.4,oops,0,0.2,1)]",
    ] {
        let list = parse(&themed(), unknown);
        assert_eq!(list.unknown(), [Box::<str>::from(unknown)], "{unknown}");
    }
    let s = styled("animate-spin");
    assert_eq!(s.view.animation.unwrap().keyframes, Keyframes::Spin);
}

#[test]
fn ease_cubic_bezier_validates_x_control_points_in_unit_range() {
    // Boundary x1/x2 values (0 and 1) and overshooting y1/y2 values are valid.
    for (class, expected) in [
        (
            "transition ease-[cubic-bezier(0,0,1,1)]",
            [0.0, 0.0, 1.0, 1.0],
        ),
        (
            "transition ease-[cubic-bezier(0,-0.5,1,1.5)]",
            [0.0, -0.5, 1.0, 1.5],
        ),
        (
            "transition ease-[cubic-bezier(0.3,1.25,0.6,-0.25)]",
            [0.3, 1.25, 0.6, -0.25],
        ),
        (
            "transition ease-[cubic-bezier(1,0,0,1)]",
            [1.0, 0.0, 0.0, 1.0],
        ),
    ] {
        let t = styled(class).view.transition.unwrap();
        assert_eq!((t.easing, t.spring), (expected, None), "{class}");
    }
    // Per CSS Easing Functions Level 1 §2.2.1, x1 and x2 must lie in [0, 1],
    // and all control points must be finite numbers.
    for unknown in [
        "ease-[cubic-bezier(-0.1,0,0.5,1)]",
        "ease-[cubic-bezier(1.5,0,0.5,1)]",
        "ease-[cubic-bezier(0.5,0,-0.1,1)]",
        "ease-[cubic-bezier(0.5,0,1.5,1)]",
        "ease-[cubic-bezier(-0.5,0,1.5,1)]",
        "ease-[cubic-bezier(NaN,0,0.5,1)]",
        "ease-[cubic-bezier(0.5,0,inf,1)]",
        "ease-[cubic-bezier(0.5,NaN,0.5,1)]",
        "ease-[cubic-bezier(0.5,0,0.5,-inf)]",
    ] {
        let list = parse(&themed(), unknown);
        assert_eq!(list.unknown(), [Box::<str>::from(unknown)], "{unknown}");
    }
}

#[test]
fn arbitrary_transition_properties() {
    use crate::effects::TransitionProps;

    let t = styled("transition-[transform,box-shadow]")
        .view
        .transition
        .unwrap();
    assert_eq!(t.duration, 150.0);
    assert!(t.properties.has(TransitionProps::TRANSFORM));
    assert!(t.properties.has(TransitionProps::SHADOW));
    assert!(!t.properties.has(TransitionProps::COLORS));
    assert!(!t.properties.has(TransitionProps::OPACITY));
    assert!(!t.properties.has(TransitionProps::FILTER));

    // Underscores decode to spaces inside arbitrary values and combine with duration/ease/delay.
    let t = styled("transition-[transform,_box-shadow] duration-200 ease-out delay-50")
        .view
        .transition
        .unwrap();
    assert_eq!(t.duration, 200.0);
    assert_eq!(t.delay, 50.0);
    assert_eq!(t.easing, [0.0, 0.0, 0.2, 1.0]);
    assert!(t.properties.has(TransitionProps::TRANSFORM));
    assert!(t.properties.has(TransitionProps::SHADOW));
    assert!(!t.properties.has(TransitionProps::COLORS));

    // Properties previously only reachable via inline `transitionProperty`.
    let t = styled("transition-[clip-path]").view.transition.unwrap();
    assert_eq!(t.properties, TransitionProps(TransitionProps::CLIP_PATH));

    let t = styled("transition-[mask-image]").view.transition.unwrap();
    assert_eq!(t.properties, TransitionProps(TransitionProps::MASK));

    let t = styled("transition-[filter]").view.transition.unwrap();
    assert_eq!(t.properties, TransitionProps(TransitionProps::FILTER));

    let t = styled("transition-[border-radius,opacity]")
        .view
        .transition
        .unwrap();
    assert_eq!(
        t.properties,
        TransitionProps(TransitionProps::SHAPE | TransitionProps::OPACITY)
    );

    // Later arbitrary utility overrides earlier `transition-all`.
    let t = styled("transition-all transition-[transform,box-shadow]")
        .view
        .transition
        .unwrap();
    assert_eq!(
        t.properties,
        TransitionProps(TransitionProps::TRANSFORM | TransitionProps::SHADOW)
    );

    // Explicit `none` must survive later timing overrides.
    for classes in [
        "transition-all transition-[none]",
        "transition-all transition-[pointer-events]",
        "transition-[transform,box-shadow] transition-none",
    ] {
        let view = styled(classes).view;
        assert_eq!(view.transition.unwrap().properties, TransitionProps(0));
        assert!(view.transitions().next().is_none());
    }

    for unknown in [
        "transition-[]",
        "transition-[bogus]",
        "transition-[transform,bogus]",
        "transition-[transform,]",
        "-transition-[transform]",
        "transition-foo",
    ] {
        let list = parse(&themed(), unknown);
        assert_eq!(list.unknown(), [Box::<str>::from(unknown)], "{unknown}");
    }
}

#[test]
fn display() {
    // As in CSS, a flex container is a row unless a direction utility says
    // otherwise, wherever that utility is in the string.
    let s = styled("flex");
    assert_eq!(s.layout.display, taffy::Display::Flex);
    assert_eq!(s.layout.flex_direction, taffy::FlexDirection::Row);
    assert_eq!(
        styled("inline-flex").layout.flex_direction,
        taffy::FlexDirection::Row
    );
    assert_eq!(
        styled("flex-col flex").layout.flex_direction,
        taffy::FlexDirection::Column
    );
    assert_eq!(
        styled("flex flex-col").layout.flex_direction,
        taffy::FlexDirection::Column
    );
    assert_eq!(
        styled("flex-col-reverse flex").layout.flex_direction,
        taffy::FlexDirection::ColumnReverse
    );
    // Without `flex`, views keep React Native's column.
    assert_eq!(
        styled("items-center").layout.flex_direction,
        taffy::FlexDirection::Column
    );
    // A variant `flex` is a row where it applies; a plain direction still wins.
    let (env, states) = cx(0);
    let wide = |c| styled_with(c, env, (800.0, 844.0), states).0;
    assert_eq!(
        wide("hidden md:flex").layout.flex_direction,
        taffy::FlexDirection::Row
    );
    assert_eq!(
        wide("flex-col md:flex").layout.flex_direction,
        taffy::FlexDirection::Column
    );
    assert_eq!(
        styled("hidden md:flex").layout.display,
        taffy::Display::None
    );
    assert_eq!(
        styled("hidden md:flex").layout.flex_direction,
        taffy::FlexDirection::Column
    );
    // Block formatting contexts use Taffy's block layout.
    assert_eq!(styled("block").layout.display, taffy::Display::Block);
    assert_eq!(styled("flow-root").layout.display, taffy::Display::FlowRoot);
    // Inline boxes in a flex or grid parent are blockified, as a browser
    // computes them (`display: inline-block` -> `block`).
    assert_eq!(styled("inline-block").layout.display, taffy::Display::Block);
    assert_eq!(styled("inline").layout.display, taffy::Display::Block);
    assert_eq!(
        wide("hidden md:inline-block").layout.display,
        taffy::Display::Block
    );
}

#[test]
fn grid() {
    let s = styled("grid grid-cols-3 gap-2 col-span-2");
    assert_eq!(s.layout.display, taffy::Display::Grid);
    assert_eq!(s.layout.grid_template_columns.len(), 1);
    assert_eq!(s.layout.grid_column.start, taffy::GridPlacement::Span(2));
    // Line names.
    let s = styled("grid grid-cols-[[a]_40px_[b]_1fr] col-[a/b] row-start-[main]");
    assert_eq!(s.layout.grid_template_columns.len(), 2);
    assert_eq!(s.layout.grid_template_column_names.len(), 3);
    let named = |n: &str| taffy::GridPlacement::NamedLine(n.to_owned(), 0);
    assert_eq!(s.layout.grid_column.start, named("a"));
    assert_eq!(s.layout.grid_column.end, named("b"));
    assert_eq!(s.layout.grid_row.start, named("main"));
    // Invalid arbitrary placements and tracks stay known classes that set
    // nothing (the style logs them); a negative named line is unknown.
    let theme = themed();
    let list = parse(
        &theme,
        "col-[1_2] row-start-[1a] auto-rows-[3zz] -col-start-[a]",
    );
    assert_eq!(list.unknown().len(), 2, "{:?}", list.unknown());
    let s = styled("col-[1_2] auto-rows-[3zz]");
    assert_eq!(s.layout.grid_column, Style::default().layout.grid_column);
    assert_eq!(
        s.layout.grid_auto_rows,
        Style::default().layout.grid_auto_rows
    );
}

/// Each alignment class against the declaration Tailwind CSS (v4.3)
/// generates for it, in the comment: the same property, the same value.
#[test]
fn alignment_follows_tailwind_css() {
    use taffy::{AlignContent as C, AlignItems as I};
    let content: &[(&str, C, C)] = &[
        // (class, align-content, justify-content)
        ("justify-start", C::NORMAL, C::FLEX_START), // justify-content: flex-start
        ("justify-end", C::NORMAL, C::FLEX_END),     // justify-content: flex-end
        ("justify-center", C::NORMAL, C::CENTER),    // justify-content: center
        ("justify-between", C::NORMAL, C::SPACE_BETWEEN), // justify-content: space-between
        ("justify-around", C::NORMAL, C::SPACE_AROUND), // justify-content: space-around
        ("justify-evenly", C::NORMAL, C::SPACE_EVENLY), // justify-content: space-evenly
        ("justify-stretch", C::NORMAL, C::STRETCH),  // justify-content: stretch
        ("justify-normal", C::NORMAL, C::NORMAL),    // justify-content: normal
        // align-content: normal, which is `stretch` in flex and grid
        // containers (the style's `normal` is the unset value).
        ("content-normal", C::STRETCH, C::NORMAL),
        ("content-start", C::FLEX_START, C::NORMAL), // align-content: flex-start
        ("content-end", C::FLEX_END, C::NORMAL),     // align-content: flex-end
        ("content-center", C::CENTER, C::NORMAL),    // align-content: center
        ("content-between", C::SPACE_BETWEEN, C::NORMAL), // align-content: space-between
        ("content-around", C::SPACE_AROUND, C::NORMAL), // align-content: space-around
        ("content-evenly", C::SPACE_EVENLY, C::NORMAL), // align-content: space-evenly
        ("content-stretch", C::STRETCH, C::NORMAL),  // align-content: stretch
        ("place-content-center", C::CENTER, C::CENTER), // place-content: center
        ("place-content-start", C::START, C::START), // place-content: start
        ("place-content-end", C::END, C::END),       // place-content: end
        ("place-content-between", C::SPACE_BETWEEN, C::SPACE_BETWEEN), /* place-content: space-between */
        ("place-content-stretch", C::STRETCH, C::STRETCH),             // place-content: stretch
    ];
    for &(class, align, justify) in content {
        let s = styled(class);
        assert_eq!(
            (s.layout.align_content, s.layout.justify_content),
            (align, justify),
            "{class}"
        );
    }
    let items: &[(&str, I, I)] = &[
        // (class, align-items, justify-items)
        ("items-start", I::FLEX_START, I::NORMAL), // align-items: flex-start
        ("items-end", I::FLEX_END, I::NORMAL),     // align-items: flex-end
        ("items-center", I::CENTER, I::NORMAL),    // align-items: center
        ("items-baseline", I::BASELINE, I::NORMAL), // align-items: baseline
        ("items-stretch", I::STRETCH, I::NORMAL),  // align-items: stretch
        ("justify-items-start", I::NORMAL, I::START), // justify-items: start
        ("justify-items-end", I::NORMAL, I::END),  // justify-items: end
        ("justify-items-center", I::NORMAL, I::CENTER), // justify-items: center
        ("justify-items-stretch", I::NORMAL, I::STRETCH), // justify-items: stretch
        ("justify-items-normal", I::NORMAL, I::NORMAL), // justify-items: normal
        ("place-items-center", I::CENTER, I::CENTER), // place-items: center
        ("place-items-start", I::START, I::START), // place-items: start
        ("place-items-end", I::END, I::END),       // place-items: end
        ("place-items-stretch", I::STRETCH, I::STRETCH), // place-items: stretch
    ];
    for &(class, align, justify) in items {
        let s = styled(class);
        assert_eq!(
            (s.layout.align_items, s.layout.justify_items),
            (align, justify),
            "{class}"
        );
    }
    let selves: &[(&str, Option<I>, Option<I>)] = &[
        // (class, align-self, justify-self); `auto` is unset.
        ("self-auto", None, None),                  // align-self: auto
        ("self-start", Some(I::FLEX_START), None),  // align-self: flex-start
        ("self-end", Some(I::FLEX_END), None),      // align-self: flex-end
        ("self-center", Some(I::CENTER), None),     // align-self: center
        ("self-stretch", Some(I::STRETCH), None),   // align-self: stretch
        ("self-baseline", Some(I::BASELINE), None), // align-self: baseline
        ("justify-self-auto", None, None),          // justify-self: auto
        ("justify-self-start", None, Some(I::FLEX_START)), // justify-self: flex-start
        ("justify-self-end", None, Some(I::FLEX_END)), // justify-self: flex-end
        ("justify-self-center", None, Some(I::CENTER)), // justify-self: center
        ("justify-self-stretch", None, Some(I::STRETCH)), // justify-self: stretch
        ("place-self-auto", None, None),            // place-self: auto
        ("place-self-start", Some(I::START), Some(I::START)), // place-self: start
        ("place-self-end", Some(I::END), Some(I::END)), // place-self: end
        ("place-self-center", Some(I::CENTER), Some(I::CENTER)), // place-self: center
        ("place-self-stretch", Some(I::STRETCH), Some(I::STRETCH)), // place-self: stretch
    ];
    for &(class, align, justify) in selves {
        let s = styled(class);
        assert_eq!(
            (s.layout.align_self, s.layout.justify_self),
            (align, justify),
            "{class}"
        );
    }
}

/// Grid utilities as Tailwind CSS generates them: a type hint is dropped
/// from the value (`col-[number:2]` is `grid-column: 2`), and the classes
/// it has no negative of are unknown.
#[test]
fn grid_utilities_follow_tailwind_css() {
    let s = styled("col-[number:2] row-span-[number:3] auto-cols-[length:13px]");
    assert_eq!(
        s.layout.grid_column.start,
        taffy::GridPlacement::Line(2.into())
    );
    assert_eq!(s.layout.grid_row.start, taffy::GridPlacement::Span(3));
    assert_eq!(s.layout.grid_auto_columns.len(), 1);
    // `-col-[2]` is `grid-column: calc(2 * -1)`.
    assert_eq!(
        styled("-col-[2]").layout.grid_column.start,
        taffy::GridPlacement::Line((-2).into())
    );
    // A number is no track size: the class sets nothing, as a browser
    // drops `grid-auto-rows: 2`.
    let s = styled("auto-rows-[number:2]");
    assert_eq!(
        s.layout.grid_auto_rows,
        Style::default().layout.grid_auto_rows
    );
    let theme = themed();
    let negatives = "-grid-cols-2 -grid-rows-[13px] -col-span-2 -row-span-1 -auto-cols-[13px] -auto-rows-fr -col-auto";
    let list = parse(&theme, negatives);
    assert_eq!(list.unknown().len(), 7, "{:?}", list.unknown());
}

#[test]
fn variants() {
    let theme = themed();
    let list = parse(
        &theme,
        "bg-white dark:bg-black md:p-8 hover:opacity-80 group-active:scale-95 ios:pt-1 android:pt-2 rtl:ml-2",
    );
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let d = list.deps();
    assert!(
        d & deps::DARK != 0 && d & deps::WIDTH != 0 && d & deps::STATE != 0 && d & deps::GROUP != 0
    );
    assert_eq!(list.tracked_states(), state::HOVERED);
    let dark = ClassEnvironment {
        dark: true,
        platform: Platform::Android,
        reduce_motion: false,
        ..ClassEnvironment::default()
    };
    let (s, _) = styled_with("bg-white dark:bg-black", dark, (390.0, 844.0), 0);
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    let (s, _) = styled_with("p-2 md:p-8", ClassEnvironment::default(), (390.0, 844.0), 0);
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(8.0));
    let (s, _) = styled_with(
        "p-2 md:p-8",
        ClassEnvironment::default(),
        (1024.0, 768.0),
        0,
    );
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(32.0));
    let (s, _) = styled_with(
        "p-2 max-md:p-1",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(4.0));
    let (s, _) = styled_with("pt-1 ios:pt-3 android:pt-5", dark, (390.0, 844.0), 0);
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(20.0));
    let web = ClassEnvironment {
        platform: Platform::Web,
        ..ClassEnvironment::default()
    };
    let (s, _) = styled_with("pt-1 ios:pt-3 web:pt-5", web, (390.0, 844.0), 0);
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(20.0));
    let other = ClassEnvironment {
        platform: Platform::Other,
        ..ClassEnvironment::default()
    };
    let (s, _) = styled_with(
        "pt-1 ios:pt-3 android:pt-5 web:pt-6",
        other,
        (390.0, 844.0),
        0,
    );
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(4.0));
    let (s, _) = styled_with(
        "w-screen h-screen",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    assert_eq!(s.layout.size.width, taffy::Dimension::length(390.0));
    assert_eq!(s.layout.size.height, taffy::Dimension::length(844.0));
}

#[test]
fn pointer_and_terminal_variants_follow_the_device() {
    // Tailwind's `pointer-fine:` / `pointer-coarse:` and NSH's `terminal:`,
    // which comes after them: a terminal is a fine pointer too.
    let theme = themed();
    let list = parse(
        &theme,
        "h-10 pointer-coarse:h-9 pointer-fine:h-7 terminal:h-1",
    );
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    assert_eq!(list.deps(), deps::DEVICE);
    let height = |pointer: Pointer, terminal: bool| {
        let env = ClassEnvironment {
            pointer,
            terminal,
            ..ClassEnvironment::default()
        };
        let (s, _) = styled_with(
            "h-10 pointer-coarse:h-9 pointer-fine:h-7 terminal:h-1",
            env,
            (390.0, 844.0),
            0,
        );
        s.layout.size.height
    };
    assert_eq!(
        height(Pointer::Coarse, false),
        taffy::Dimension::length(36.0)
    );
    assert_eq!(height(Pointer::Fine, false), taffy::Dimension::length(28.0));
    assert_eq!(height(Pointer::Fine, true), taffy::Dimension::length(4.0));
    // A hover look that only a pointer gets.
    let list = parse(&theme, "pointer-fine:hover:bg-white");
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
}

#[test]
fn focus_visible_is_the_shown_focus_not_any_focus() {
    // `focus:` holds while the view has the focus, `focus-visible:` only
    // while the core shows it (the keyboard moved it there).
    let theme = themed();
    let list = parse(&theme, "focus-visible:p-2 group-focus-visible:m-2");
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    // The platform reports `FOCUSED` alone: nothing more to track.
    assert_eq!(list.tracked_states() & !state::FOCUS_VISIBLE, 0);
    let pad = |states: u16| {
        let (env, states) = cx(states);
        styled_with(
            "p-1 focus:p-3 focus-visible:p-5",
            env,
            (390.0, 844.0),
            states,
        )
        .0
        .layout
        .padding
        .top
    };
    let p = |n: f32| taffy::LengthPercentage::length(n);
    assert_eq!(pad(0), p(4.0));
    assert_eq!(pad(state::FOCUSED), p(12.0));
    // After `focus:` in Tailwind's order: it wins while both hold.
    assert_eq!(pad(state::FOCUSED | state::FOCUS_VISIBLE), p(20.0));
}

#[test]
fn checked_variants() {
    let theme = themed();
    let list = parse(&theme, "checked:bg-black group-checked:translate-x-4");
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    assert!(list.deps() & deps::STATE != 0 && list.deps() & deps::GROUP != 0);
    // The core sets it: nothing for the platform to report.
    assert_eq!(list.tracked_states(), 0);
    let env = ClassEnvironment::default();
    let (s, _) = styled_with(
        "bg-white checked:bg-black",
        env,
        (390.0, 844.0),
        state::CHECKED,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // A value state: `selected:` and the interaction states go over it.
    let both = state::CHECKED | state::SELECTED;
    let (s, _) = styled_with(
        "selected:bg-white checked:bg-black",
        env,
        (390.0, 844.0),
        both,
    );
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
    let hovered = state::CHECKED | state::HOVERED;
    let (s, _) = styled_with(
        "hover:bg-white checked:bg-black",
        env,
        (390.0, 844.0),
        hovered,
    );
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
}

#[test]
fn expanded_variants() {
    let theme = themed();
    let list = parse(
        &theme,
        "aria-expanded:bg-black group-aria-expanded:rotate-180",
    );
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    assert!(list.deps() & deps::STATE != 0 && list.deps() & deps::GROUP != 0);
    // The core sets it: nothing for the platform to report.
    assert_eq!(list.tracked_states(), 0);
    let env = ClassEnvironment::default();
    let (s, _) = styled_with(
        "bg-white aria-expanded:bg-black",
        env,
        (390.0, 844.0),
        state::EXPANDED,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // Tailwind's `aria-*` variants come after the pseudo-classes: an open
    // trigger keeps its look while hovered or pressed.
    let pressed = state::EXPANDED | state::HOVERED | state::PRESSED;
    let (s, _) = styled_with(
        "hover:bg-white active:bg-white aria-expanded:bg-black",
        env,
        (390.0, 844.0),
        pressed,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
}

/// Applies `classes` to a node with the `data-*` attributes `own`, inside
/// a group (unnamed) with `group`, in `states`.
fn styled_data(classes: &str, own: &[&str], group: &[&str], states: u16) -> Style {
    let theme = themed();
    let list = parse(&theme, classes);
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let mut style = Style::default();
    let mut props = ClassProps::default();
    let groups = |_: &str| 0;
    let data = |g: Option<&str>, name: &str| match g {
        None => own.contains(&name),
        Some("") => group.contains(&name),
        Some(_) => false,
    };
    let context = Context {
        env: ClassEnvironment::default(),
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states,
        position: 0,
        group: &groups,
    };
    let container = |_: &str| None;
    let tree = Tree {
        data: &data,
        container: &container,
    };
    list.apply_with(
        &context,
        &tree,
        &theme,
        CurrentColor::default(),
        DEFAULT_CH,
        &mut style,
        &mut props,
        |_| {},
    );
    style
}

/// `data-<name>:` and `group-data-<name>:` as Tailwind v4 has them in their
/// boolean form (`&[data-range-start]`, `:where(.group)[data-range-start]
/// &`): the attributes a component's part shows (`project_data`), ordered
/// after the `aria-*` variants and by their names.
#[test]
fn data_variants() {
    let theme = themed();
    let list = parse(
        &theme,
        "data-range-start:bg-black data-range-end:rounded-r-md group-data-range-middle:opacity-50 \
         group-data-today/day:font-bold data-a1-b2:p-1",
    );
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    assert!(list.deps() & deps::DATA != 0 && list.deps() & deps::GROUP != 0);
    // Not a state: nothing for the platform to report.
    assert_eq!(list.tracked_states(), 0);
    // Only the boolean form: a value (`data-[state=open]:`), an empty or an
    // upper case name are unknown.
    let unknown = parse(
        &theme,
        "data-[state=open]:bg-black data-:bg-black data-Open:bg-black group-data-[x]:p-1",
    );
    assert_eq!(unknown.unknown().len(), 4, "{:?}", unknown.unknown());
    // A view's own.
    let s = styled_data(
        "bg-white data-range-start:bg-black",
        &["range-start"],
        &[],
        0,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    let s = styled_data("bg-white data-range-start:bg-black", &["range-end"], &[], 0);
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
    // Two: both are needed.
    let both = "bg-white data-range-start:data-range-end:bg-black";
    let s = styled_data(both, &["range-start"], &[], 0);
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
    let s = styled_data(both, &["range-end", "range-start"], &[], 0);
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // The group's, not the view's own.
    let grouped = "opacity-100 group-data-range-middle:opacity-50";
    let s = styled_data(grouped, &["range-middle"], &[], 0);
    assert_eq!(s.view.opacity, 1.0);
    let s = styled_data(grouped, &[], &["range-middle"], 0);
    assert_eq!(s.view.opacity, 0.5);
    // With a state of the same group.
    let hovered = "opacity-100 group-hover:group-data-range-middle:opacity-50";
    let s = styled_data(hovered, &[], &["range-middle"], 0);
    assert_eq!(s.view.opacity, 1.0);
    // After the `aria-*` variants: a selected day at the start of a range
    // keeps the start's look.
    let s = styled_data(
        "data-range-start:bg-black aria-selected:bg-white selected:bg-white",
        &["range-start"],
        &[],
        state::SELECTED,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // Among themselves by their names, before `motion-safe:`.
    let s = styled_data("data-b:bg-black data-a:bg-white", &["a", "b"], &[], 0);
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    let s = styled_data("motion-safe:bg-white data-a:bg-black", &["a"], &[], 0);
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
}

/// `aria-pressed:`, `aria-busy:`, `aria-checked:`, `aria-invalid:` and
/// `aria-selected:` as Tailwind v4 has them (`&[aria-pressed="true"]`, ...): the core's
/// states from the accessibility state, ordered by their names after the
/// pseudo-classes.
#[test]
fn aria_state_variants() {
    let theme = themed();
    let list = parse(
        &theme,
        "aria-pressed:bg-black aria-busy:opacity-50 aria-checked:p-1 aria-selected:p-2 \
         aria-invalid:p-5 group-aria-pressed:rotate-180 group-aria-busy:opacity-0 \
         group-aria-checked:p-3 group-aria-selected:p-4 group-aria-invalid:p-6",
    );
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    assert!(list.deps() & deps::STATE != 0 && list.deps() & deps::GROUP != 0);
    // The core sets them: nothing for the platform to report.
    assert_eq!(list.tracked_states(), 0);
    // `aria-current:` and the states NSH does not have are unknown, as
    // Tailwind has no `aria-current` variant (`aria-[current=page]:` is
    // an arbitrary one).
    let unknown = parse(&theme, "aria-current:bg-black aria-readonly:bg-black");
    assert_eq!(unknown.unknown().len(), 2, "{:?}", unknown.unknown());
    let env = ClassEnvironment::default();
    let at = (390.0, 844.0);
    let (s, _) = styled_with(
        "bg-white aria-pressed:bg-black",
        env,
        at,
        state::ARIA_PRESSED,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // Not a press in progress: `active:` waits for its own state.
    let (s, _) = styled_with("bg-white aria-pressed:bg-black", env, at, state::PRESSED);
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
    let (s, _) = styled_with(
        "active:bg-white aria-pressed:bg-black",
        env,
        at,
        state::PRESSED,
    );
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
    // The `aria-*` variants come after the pseudo-classes: a toggle that
    // is on keeps its look while pressed or hovered.
    let pressed = state::ARIA_PRESSED | state::HOVERED | state::PRESSED;
    let (s, _) = styled_with(
        "hover:bg-white active:bg-white aria-pressed:bg-black",
        env,
        at,
        pressed,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // Among themselves, by their names: busy, checked, expanded, invalid,
    // pressed, selected.
    let all = state::BUSY
        | state::CHECKED
        | state::EXPANDED
        | state::INVALID
        | state::ARIA_PRESSED
        | state::SELECTED;
    let order = [
        ("aria-busy", Color(0xfb2c_36ff)),
        ("aria-checked", Color(0x0000_00ff)),
        ("aria-expanded", Color(0xffff_ffff)),
        ("aria-invalid", Color(0xe4e4_e7ff)),
        ("aria-pressed", Color(0x00bc_7dff)),
        ("aria-selected", Color(0x2b7f_ffff)),
    ];
    let classes = |order: &[(&str, Color)]| {
        let names = [
            "red-500",
            "black",
            "white",
            "zinc-200",
            "emerald-500",
            "blue-500",
        ];
        order
            .iter()
            .zip(names)
            .map(|((v, _), c)| format!("{v}:bg-{c}"))
            .collect::<Vec<_>>()
    };
    let mut reversed = classes(&order);
    reversed.reverse();
    let (s, _) = styled_with(&reversed.join(" "), env, at, all);
    assert_eq!(s.view.background_color, order[5].1);
    for i in 0..5 {
        let below = order[..=i].iter().fold(0, |states, (v, _)| {
            states
                | match *v {
                    "aria-busy" => state::BUSY,
                    "aria-checked" => state::CHECKED,
                    "aria-expanded" => state::EXPANDED,
                    "aria-invalid" => state::INVALID,
                    "aria-pressed" => state::ARIA_PRESSED,
                    _ => state::SELECTED,
                }
        });
        let (s, _) = styled_with(&reversed.join(" "), env, at, below);
        assert_eq!(s.view.background_color, order[i].1, "{}", order[i].0);
    }
    // `aria-checked:` is checked, after `checked:`; `aria-selected:` is
    // selected, after `selected:`.
    let (s, _) = styled_with(
        "aria-checked:bg-black checked:bg-white",
        env,
        at,
        state::CHECKED,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    let (s, _) = styled_with(
        "aria-selected:bg-black selected:bg-white",
        env,
        at,
        state::SELECTED,
    );
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
}

#[test]
fn indeterminate_variants() {
    let theme = themed();
    let list = parse(
        &theme,
        "indeterminate:bg-black group-indeterminate:opacity-50",
    );
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    assert!(list.deps() & deps::STATE != 0 && list.deps() & deps::GROUP != 0);
    // The core sets it: nothing for the platform to report.
    assert_eq!(list.tracked_states(), 0);
    let env = ClassEnvironment::default();
    let classes = "bg-white checked:bg-black indeterminate:bg-red-500";
    let (s, _) = styled_with(classes, env, (390.0, 844.0), state::INDETERMINATE);
    assert_eq!(s.view.background_color, Color(0xfb2c_36ff));
    // Not checked: `checked:` waits for its own state.
    let (s, _) = styled_with(classes, env, (390.0, 844.0), state::CHECKED);
    assert_eq!(s.view.background_color, Color(0x0000_00ff));
    // A value state: the interaction states go over it.
    let hovered = state::INDETERMINATE | state::HOVERED;
    let (s, _) = styled_with(
        "hover:bg-white indeterminate:bg-black",
        env,
        (390.0, 844.0),
        hovered,
    );
    assert_eq!(s.view.background_color, Color(0xffff_ffff));
}

#[test]
fn groups() {
    let theme = themed();
    let root = parse(&theme, "group/card p-2");
    assert_eq!(root.groups(), ["card".into()] as [Box<str>; 1]);
    let child = parse(&theme, "opacity-100 group-hover/card:opacity-50");
    let mut style = Style::default();
    let mut props = ClassProps::default();
    let group = |name: &str| if name == "card" { state::HOVERED } else { 0 };
    let context = Context {
        env: ClassEnvironment::default(),
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states: 0,
        position: 0,
        group: &group,
    };
    child.apply(&context, &theme, &mut style, &mut props, |_| {});
    assert_eq!(style.view.opacity, 0.5);
    // Tailwind registers `group-*` before `first:` ... `even:`, so the
    // structural variants win over it whatever the order in the string
    // (`.group:hover .x` comes before `.y:last-child` in the CSS).
    let child = parse(&theme, "last:opacity-25 group-hover/card:opacity-50");
    let context = Context {
        position: position::LAST,
        ..context
    };
    child.apply(&context, &theme, &mut style, &mut props, |_| {});
    assert_eq!(style.view.opacity, 0.25);
}

#[test]
fn stacked_positional_variants_require_all_positions() {
    let theme = themed();
    let opacity_at = |classes: &str, position: u8| {
        let list = parse(&theme, classes);
        assert!(
            list.unknown().is_empty(),
            "unknown classes: {:?}",
            list.unknown()
        );
        assert_ne!(list.deps() & deps::POSITION, 0, "{classes}");
        let mut style = Style::default();
        let mut props = ClassProps::default();
        let group = |_: &str| 0;
        let context = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(390.0, 844.0),
            rtl: false,
            states: 0,
            position,
            group: &group,
        };
        list.apply(&context, &theme, &mut style, &mut props, |_| {});
        style.view.opacity
    };

    // Stacked positional variants nest selectors in Tailwind v4 (AND), so
    // `first:last:` matches only when the node is both first and last.
    assert_eq!(
        opacity_at(
            "opacity-100 first:last:opacity-25",
            position::FIRST | position::ODD,
        ),
        1.0
    );
    assert_eq!(
        opacity_at(
            "opacity-100 first:last:opacity-25",
            position::LAST | position::EVEN,
        ),
        1.0
    );
    assert_eq!(
        opacity_at(
            "opacity-100 first:last:opacity-25",
            position::FIRST | position::LAST | position::ONLY | position::ODD,
        ),
        0.25
    );

    // Mutually exclusive positional variants never match.
    assert_eq!(
        opacity_at("opacity-100 odd:even:opacity-25", position::EVEN),
        1.0
    );
    assert_eq!(
        opacity_at("opacity-100 odd:even:opacity-25", position::ODD),
        1.0
    );

    // Single positional variants still match when their bit is set.
    assert_eq!(
        opacity_at("opacity-100 first:opacity-25", position::FIRST),
        0.25
    );
    assert_eq!(
        opacity_at("opacity-100 first:opacity-25", position::LAST),
        1.0
    );
}

#[test]
fn unknown_classes_are_reported() {
    let theme = themed();
    let list = parse(&theme, "p-4 bg-nope-500 flexx hover:wat antialiased");
    let unknown: Vec<&str> = list.unknown().iter().map(|s| &**s).collect();
    assert_eq!(unknown, ["bg-nope-500", "flexx", "hover:wat"]);
}

#[test]
fn classes_without_a_native_meaning_are_unknown() {
    let theme = themed();
    let unknown = |classes: &str| -> Vec<String> {
        parse(&theme, classes)
            .unknown()
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    let all_unknown = |classes: &str| {
        assert_eq!(
            unknown(classes),
            classes.split_whitespace().collect::<Vec<_>>(),
            "{classes}"
        );
    };
    // What Tailwind CSS generates that NSH cannot do: unknown, never a
    // different meaning.
    all_unknown(
        "transform-3d order-1 order-first -order-2 order-[3] select-all border-double outline-double",
    );
    all_unknown("min-w-fit min-h-max max-w-min max-h-fit");
    all_unknown(
        "snap-x snap-center scroll-smooth scroll-mt-4 scroll-px-2 overscroll-none touch-none isolate md:snap-x scroll-anything",
    );
    // What Tailwind CSS generates nothing for.
    all_unknown(
        "-gap-4 -gap-x-2 -space-x-1/2 -w-4 -h-2 -size-4 -min-w-0 -max-w-sm -basis-4 -flex-1 -grow -opacity-50 -text-lg -text-red-500 -bg-red-500 -rounded-lg -border-2 -blur-sm -p-4 -px-2 -leading-6 -shadow-md -ring-2 -from-red-500 -perspective-near -duration-100",
    );
    all_unknown(
        "p-1/2 p-full px-1/3 m-full m-1/2 -m-full mt-1/4 gap-1/2 gap-full gap-x-full space-y-1/2",
    );
    all_unknown("z-1.5 z-[1.5] -z-auto inset-shadow");
    // What stays: rendering hints, `antialiased` / `subpixel-antialiased`
    // (`fontSmoothing`), negatives and fractions Tailwind has.
    assert_eq!(
        unknown(
            "antialiased subpixel-antialiased box-border isolation-auto appearance-none appearance-auto will-change-transform will-change-[opacity] md:antialiased"
        ),
        Vec::<String>::new()
    );
    assert_eq!(
        unknown(
            "-mt-2 -mx-px -m-4 -top-1/2 -inset-x-4 -start-2 -z-10 z-[100] -z-[5] -translate-x-1/2 -rotate-6 -rotate-x-12 -scale-x-100 -skew-y-3 -tracking-wide -underline-offset-2 -outline-offset-2 -hue-rotate-30 -backdrop-hue-rotate-15 -bg-linear-45 -bg-conic-90 -col-start-2 -row-end-1 -space-y-2 w-1/2 inset-full basis-1/3 translate-full"
        ),
        Vec::<String>::new()
    );
    assert_eq!(styled("-z-10").z_index, -10);
    assert_eq!(styled("z-[100]").z_index, 100);
    // A theme of the app's own may give the bare form a value, as a
    // `--inset-shadow` in Tailwind's `@theme` does.
    let theme =
        Theme::from_json(r#"{"insetShadow": {"": "inset 0 1px 2px rgb(0 0 0 / 0.1)"}}"#).unwrap();
    assert!(parse(&theme, "inset-shadow").unknown().is_empty());
}

#[test]
fn negative_arbitrary_tracking() {
    let s = styled("-tracking-[0.02em]");
    assert_eq!(s.text.letter_spacing_em, Some(-0.02));
    assert_eq!(s.text.letter_spacing, None);

    let s = styled("-tracking-[1px]");
    assert_eq!(s.text.letter_spacing, Some(px(-1.0)));
    assert_eq!(s.text.letter_spacing_em, None);

    let s = styled("-tracking-[0.5rem]");
    assert_eq!(s.text.letter_spacing, Some(px(-8.0)));
    assert_eq!(s.text.letter_spacing_em, None);

    // Positive arbitrary tracking stays unchanged.
    let s = styled("tracking-[0.02em]");
    assert_eq!(s.text.letter_spacing_em, Some(0.02));
    assert_eq!(s.text.letter_spacing, None);

    let s = styled("tracking-[1px]");
    assert_eq!(s.text.letter_spacing, Some(px(1.0)));
    assert_eq!(s.text.letter_spacing_em, None);

    // Negating a negative arbitrary length matches Tailwind v4's `calc(<v> * -1)`.
    let s = styled("-tracking-[-0.02em]");
    assert_eq!(s.text.letter_spacing_em, Some(0.02));
    assert_eq!(s.text.letter_spacing, None);

    let s = styled("-tracking-[-1px]");
    assert_eq!(s.text.letter_spacing, Some(px(1.0)));
    assert_eq!(s.text.letter_spacing_em, None);

    // Negated zero values normalize away `-0.0`.
    let em = styled("-tracking-[0em]").text.letter_spacing_em.unwrap();
    assert_eq!(em, 0.0);
    assert!(!em.is_sign_negative());

    let pts = styled("-tracking-[0px]").text.letter_spacing.unwrap();
    assert_eq!(pts, px(0.0));
    assert!(!pts.0.is_sign_negative());

    let normal = styled("-tracking-normal").text.letter_spacing_em.unwrap();
    assert_eq!(normal, 0.0);
    assert!(!normal.is_sign_negative());

    // Named negative tracking utilities keep working.
    assert_eq!(
        styled("-tracking-wide").text.letter_spacing_em,
        Some(-0.025)
    );
    assert_eq!(
        styled("-tracking-tight").text.letter_spacing_em,
        Some(0.025)
    );

    // Non-length keywords and invalid arbitrary values are rejected.
    let theme = themed();
    for invalid in ["-tracking-[normal]", "-tracking-[invalid]", "-tracking-[]"] {
        assert_eq!(
            parse(&theme, invalid).unknown(),
            [Box::<str>::from(invalid)].as_slice(),
            "{invalid}"
        );
    }
}

#[test]
fn pointer_events() {
    use crate::props::PointerEvents as P;
    let resolve = |classes: &str, env: ClassEnvironment, states: u16| {
        styled_with(classes, env, (390.0, 844.0), states)
            .1
            .pointer_events
    };
    let default_env = ClassEnvironment::default();
    assert_eq!(
        resolve("pointer-events-none", default_env, 0),
        Some(P::None)
    );
    assert_eq!(
        resolve("pointer-events-auto", default_env, 0),
        Some(P::Auto)
    );
    assert_eq!(
        resolve("pointer-events-box-none", default_env, 0),
        Some(P::BoxNone)
    );
    // Later class wins.
    assert_eq!(
        resolve(
            "pointer-events-none pointer-events-box-none",
            default_env,
            0
        ),
        Some(P::BoxNone)
    );
    assert_eq!(
        resolve(
            "pointer-events-box-none pointer-events-auto",
            default_env,
            0
        ),
        Some(P::Auto)
    );
    // Variants apply conditionally.
    assert_eq!(
        resolve("hover:pointer-events-box-none", default_env, 0),
        None
    );
    assert_eq!(
        resolve("hover:pointer-events-box-none", default_env, state::HOVERED),
        Some(P::BoxNone)
    );
    let dark_env = ClassEnvironment {
        dark: true,
        ..default_env
    };
    assert_eq!(
        resolve("dark:pointer-events-box-none", default_env, 0),
        None
    );
    assert_eq!(
        resolve("dark:pointer-events-box-none", dark_env, 0),
        Some(P::BoxNone)
    );
    // Inline style wins over plain classes; `!` wins over inline style.
    let theme = themed();
    let apply_inline = |classes: &str, inline: P| {
        let list = parse(&theme, classes);
        assert!(
            list.unknown().is_empty(),
            "unknown classes: {:?}",
            list.unknown()
        );
        let mut style = Style::default();
        let mut props = ClassProps::default();
        let group = |_: &str| 0;
        let context = Context {
            env: default_env,
            window: crate::geometry::size_pt(390.0, 844.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        list.apply(&context, &theme, &mut style, &mut props, |s| {
            let _ = s.apply_value(
                crate::style::StyleKey::PointerEvents,
                &crate::style::PropertyValue::PointerEvents(Some(inline)),
            );
        });
        style.node_props(&mut props);
        props.pointer_events
    };
    assert_eq!(
        apply_inline("pointer-events-box-none", P::None),
        Some(P::None)
    );
    assert_eq!(
        apply_inline("!pointer-events-box-none", P::Auto),
        Some(P::BoxNone)
    );
    assert_eq!(
        apply_inline("pointer-events-box-none!", P::Auto),
        Some(P::BoxNone)
    );
    // Negated or invalid forms are rejected.
    for invalid in [
        "-pointer-events-box-none",
        "pointer-events-box",
        "pointer-events-[box-none]",
    ] {
        assert_eq!(
            parse(&theme, invalid).unknown(),
            [Box::<str>::from(invalid)].as_slice(),
            "{invalid}"
        );
    }
}

#[test]
fn placeholder_and_props() {
    let (style, props) = styled_with(
        "placeholder:text-zinc-400 selection:bg-blue-500 caret-blue-500 line-clamp-2 pointer-events-none object-contain select-none",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    assert_eq!(props.placeholder_color, Some(Color(0x9f9f_a9ff)));
    assert_eq!(props.caret_color, Some(Color(0x2b7f_ffff)));
    assert_eq!(props.selection_color, Some(Color(0x2b7f_ffff)));
    assert_eq!(props.number_of_lines, Some(2));
    assert_eq!(
        props.pointer_events,
        Some(crate::props::PointerEvents::None)
    );
    assert_eq!(
        style.pending.object_fit,
        Some(crate::ops::ResizeMode::Contain)
    );
    assert_eq!(props.selectable, Some(false));
    // CSS's `object-fit: none` (natural size) and `scale-down`.
    let resize = |c| {
        styled_with(c, ClassEnvironment::default(), (390.0, 844.0), 0)
            .0
            .pending
            .object_fit
    };
    assert_eq!(resize("object-none"), Some(crate::ops::ResizeMode::Center));
    assert_eq!(
        resize("object-scale-down"),
        Some(crate::ops::ResizeMode::ScaleDown)
    );
    // `::selection`'s background is the highlight; the color of the
    // selected glyphs and the other properties of the pseudo-elements
    // have no native counterpart.
    let theme = themed();
    let list = parse(
        &theme,
        "selection:text-blue-500 placeholder:italic placeholder:bg-red-500 selection:opacity-50 placeholder:text-muted-foreground selection:bg-primary",
    );
    let unknown: Vec<&str> = list.unknown().iter().map(|s| &**s).collect();
    assert_eq!(
        unknown,
        [
            "selection:text-blue-500",
            "placeholder:italic",
            "placeholder:bg-red-500",
            "selection:opacity-50"
        ]
    );
}

#[test]
fn font_tokens_are_tailwinds_sans_and_mono() {
    let mut theme = Theme::default();
    assert_eq!(
        styled_in(&theme, "font-mono").text.font_family,
        Some(FontFamily::new("monospace"))
    );
    let mut ui = crate::element::Tokens::default();
    ui.set_font(crate::element::FONT_SANS, "Inter");
    ui.set_font(crate::element::FONT_MONO, "JetBrains Mono");
    theme.set_tokens(&ui);
    assert_eq!(
        styled_in(&theme, "font-sans").text.font_family,
        Some(FontFamily::new("Inter"))
    );
    assert_eq!(
        styled_in(&theme, "font-mono").text.font_family,
        Some(FontFamily::new("JetBrains Mono"))
    );
    assert_eq!(
        styled_in(&theme, "font-(family-name:--font-mono)")
            .text
            .font_family,
        Some(FontFamily::new("JetBrains Mono"))
    );
    assert_eq!(
        styled_in(&theme, "font-[family-name:Fira_Code]")
            .text
            .font_family,
        Some(FontFamily::new("Fira Code"))
    );
    assert_eq!(
        styled_in(&theme, "font-['Fira_Code']").text.font_family,
        Some(FontFamily::new("Fira Code"))
    );
    assert_ne!(parse(&theme, "font-sans").deps() & deps::THEME, 0);

    // Fallback stacks with quotes, commas inside quotes, and underscores stay intact.
    let mut stacks = crate::element::Tokens::default();
    stacks.set_font(
        crate::element::FONT_SANS,
        "\"Inter\", \"Noto Sans SC\", sans-serif",
    );
    stacks.set_font(
        crate::element::FONT_MONO,
        "'JetBrains Mono', Menlo, monospace",
    );
    stacks.set_font("font-display", "'ACME, Inc', My_Font, serif");
    theme.set_tokens(&stacks);
    assert_eq!(
        styled_in(&theme, "font-sans").text.font_family,
        Some(FontFamily::new("\"Inter\", \"Noto Sans SC\", sans-serif"))
    );
    assert_eq!(
        styled_in(&theme, "font-mono").text.font_family,
        Some(FontFamily::new("'JetBrains Mono', Menlo, monospace"))
    );
    assert_eq!(
        styled_in(&theme, "font-(family-name:--font-mono)")
            .text
            .font_family,
        Some(FontFamily::new("'JetBrains Mono', Menlo, monospace"))
    );
    assert_eq!(
        styled_in(&theme, "font-display").text.font_family,
        Some(FontFamily::new("'ACME, Inc', My_Font, serif"))
    );
    assert_eq!(
        styled_in(&theme, "font-(family-name:--font-display)")
            .text
            .font_family,
        Some(FontFamily::new("'ACME, Inc', My_Font, serif"))
    );
    assert_eq!(
        styled_in(&theme, "font-['ACME,_Inc']").text.font_family,
        Some(FontFamily::new("'ACME, Inc'"))
    );
    assert_eq!(
        styled_in(&theme, "font-['serif']").text.font_family,
        Some(FontFamily::new("'serif'"))
    );
}

#[test]
fn font_number_and_generic_name_hints_disambiguate_weight_and_family() {
    let mut theme = Theme::default();
    let mut tokens = crate::element::Tokens::default();
    tokens.set_number("heading-weight", 650.0);
    theme.set_tokens(&tokens);

    for class in [
        "font-[number:650]",
        "font-(number:--heading-weight)",
        "font-[number:var(--heading-weight)]",
    ] {
        let parsed = parse(&theme, class);
        assert!(
            parsed.unknown().is_empty(),
            "{class}: {:?}",
            parsed.unknown()
        );
        let style = styled_in(&theme, class);
        assert_eq!(style.text.font_weight, Some(650), "{class}");
        assert_eq!(style.text.font_family, None, "{class}");
    }

    let style = styled_in(&theme, "font-[number:700]");
    assert_eq!(style.text.font_weight, Some(700));
    assert_eq!(style.text.font_family, None);

    // Invalid `number:` hints and empty family hints are rejected rather than
    // silently applied as a literal `fontFamily`.
    for bad in [
        "font-[number:bold]",
        "font-[number:-100]",
        "font-[number:]",
        "font-[family-name:]",
        "font-[generic-name:]",
    ] {
        let parsed = parse(&theme, bad);
        assert_eq!(parsed.unknown(), &[Box::from(bad)], "{bad}");
        assert!(parsed.is_empty(), "{bad}");
    }

    // `generic-name:` sets `fontFamily` without leaking the hint prefix.
    let style = styled_in(&theme, "font-[generic-name:monospace]");
    assert_eq!(style.text.font_family, Some(FontFamily::new("monospace")));
    assert_eq!(style.text.font_weight, None);

    // Bare arbitrary numbers and family names continue to work.
    assert_eq!(styled_in(&theme, "font-[700]").text.font_weight, Some(700));
    assert_eq!(
        styled_in(&theme, "font-['Inter']").text.font_family,
        Some(FontFamily::new("Inter"))
    );
}

/// `rounded-<step>` and `text-<step>` read the numbers `radius-<step>` and
/// `text-<step>` when the tokens have them, as Tailwind 4's `--radius-*`
/// and `--text-*`; without them they are the theme's steps, and do not
/// depend on the tokens.
#[test]
fn named_steps_read_their_tokens() {
    let mut theme = Theme::default();
    let mut tokens = crate::element::Tokens::default();
    tokens.set_number("radius", 10.0);
    theme.set_tokens(&tokens);
    // `radius` alone (the default theme's) names no step.
    for class in ["rounded-md", "rounded", "text-sm", "text-sm/6"] {
        assert_eq!(parse(&theme, class).deps() & deps::THEME, 0, "{class}");
    }
    assert_eq!(styled_in(&theme, "rounded-md").view.border_radius, px(6.0));
    assert_eq!(styled_in(&theme, "rounded").view.border_radius, px(4.0));
    assert_eq!(styled_in(&theme, "text-sm").text.font_size, Some(px(14.0)));

    tokens.set_number("radius-sm", 6.0);
    tokens.set_number("radius-md", 8.0);
    tokens.set_number("text-sm", 13.0);
    // A name that is no step of the scale makes no class.
    tokens.set_number("radius-card", 20.0);
    tokens.set_number("text-ui", 15.0);
    theme.set_tokens(&tokens);
    assert_eq!(styled_in(&theme, "rounded-md").view.border_radius, px(8.0));
    // Bare `rounded` and `rounded-t` are `sm`.
    assert_eq!(styled_in(&theme, "rounded").view.border_radius, px(6.0));
    let corners = styled_in(&theme, "rounded-t").view.corner_radius;
    assert_eq!(corners.top_left, Some(px(6.0)));
    assert_eq!(corners.bottom_left, None);
    let corners = styled_in(&theme, "rounded-tl-md rounded-b-md")
        .view
        .corner_radius;
    assert_eq!(corners.top_left, Some(px(8.0)));
    assert_eq!(corners.bottom_right, Some(px(8.0)));
    // Steps without a token, and the keywords, stay Tailwind's.
    assert_eq!(styled_in(&theme, "rounded-lg").view.border_radius, px(8.0));
    assert_eq!(
        styled_in(&theme, "rounded-none").view.border_radius,
        px(0.0)
    );
    assert!(parse(&theme, "rounded-card").unknown().len() == 1);
    for class in [
        "rounded-md",
        "rounded",
        "rounded-t",
        "rounded-tl-md",
        "text-sm",
        "text-sm/6",
    ] {
        assert_ne!(parse(&theme, class).deps() & deps::THEME, 0, "{class}");
    }
    for class in [
        "rounded-lg",
        "rounded-full",
        "rounded-[3px]",
        "text-base",
        "text-red-500",
    ] {
        assert_eq!(parse(&theme, class).deps() & deps::THEME, 0, "{class}");
    }

    // The size is the token's; the line height stays the step's multiple,
    // which a modifier or any `leading-*` still replaces.
    let s = styled_in(&theme, "text-sm");
    assert_eq!(s.text.font_size, Some(px(13.0)));
    assert_eq!(s.text.line_height_multiple, Some(1.25 / 0.875));
    let s = styled_in(&theme, "text-sm/6");
    assert_eq!(s.text.font_size, Some(px(13.0)));
    assert_eq!(s.text.line_height, Some(px(24.0)));
    let s = styled_in(&theme, "leading-tight text-sm");
    assert_eq!(s.text.line_height_multiple, Some(1.25));
    assert_eq!(
        styled_in(&theme, "text-base").text.font_size,
        Some(px(16.0))
    );

    // A token wins over `nsh.json` `"tailwind"`'s step of the same name,
    // which wins over Tailwind's.
    let mut configured = Theme::from_json(r#"{ "radius": { "md": 20, "lg": 18 } }"#).unwrap();
    configured.set_tokens(&tokens);
    assert_eq!(
        styled_in(&configured, "rounded-md").view.border_radius,
        px(8.0)
    );
    assert_eq!(
        styled_in(&configured, "rounded-lg").view.border_radius,
        px(18.0)
    );

    // A changed value resolves them again, as other classes naming tokens.
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);
    let list = tailwind.get("rounded-md text-sm").0;
    let s = applied(tailwind.theme(), &list, false);
    assert_eq!(
        (s.view.border_radius, s.text.font_size),
        (px(8.0), Some(px(13.0)))
    );
    tokens.set_number("radius-md", 12.0);
    tokens.set_number("text-sm", 15.0);
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    let list = tailwind.get("rounded-md text-sm").0;
    let s = applied(tailwind.theme(), &list, false);
    assert_eq!(
        (s.view.border_radius, s.text.font_size),
        (px(12.0), Some(px(15.0)))
    );
}

/// `text-<step>` takes its line height from `text-<step>--line-height`, as
/// Tailwind 4's `--text-*--line-height`: a length when written with a unit,
/// a multiple of the size when written without. A modifier or `leading-*`
/// still wins, and without the token the step is as before.
#[test]
fn text_steps_read_their_line_height_tokens() {
    let ratio = 1.25 / 0.875;
    // Other step tokens, none of them a line height: as before.
    let mut tokens = crate::element::Tokens::default();
    tokens.set_number("text-sm", 13.0);
    let mut theme = Theme::default();
    theme.set_tokens(&tokens);
    let s = styled_in(&theme, "text-sm");
    assert_eq!(
        (
            s.text.font_size,
            s.text.line_height,
            s.text.line_height_multiple
        ),
        (Some(px(13.0)), None, Some(ratio))
    );
    let mut plain = Theme::default();
    plain.set_tokens(&crate::element::Tokens::default());
    for class in ["text-base", "text-lg/7", "leading-tight text-lg"] {
        assert_eq!(
            format!("{:?}", styled_in(&theme, class)),
            format!("{:?}", styled_in(&plain, class)),
            "{class}"
        );
        assert_eq!(parse(&theme, class).deps() & deps::THEME, 0, "{class}");
    }

    // A length.
    tokens.set_number("text-sm--line-height", 20.0);
    // A unitless number: a multiple of the size.
    tokens.set_number("text-lg--line-height", 1.5);
    tokens.mark_unitless("text-lg--line-height");
    // A negative one is none; a name that is no step makes no class.
    tokens.set_number("text-xs--line-height", -4.0);
    tokens.set_number("text-2xs--line-height", 12.0);
    theme.set_tokens(&tokens);
    let s = styled_in(&theme, "text-sm");
    assert_eq!(
        (
            s.text.font_size,
            s.text.line_height,
            s.text.line_height_multiple
        ),
        (Some(px(13.0)), Some(px(20.0)), None)
    );
    // Without a size token, the step's size with the token's line height.
    let s = styled_in(&theme, "text-lg");
    assert_eq!(
        (
            s.text.font_size,
            s.text.line_height,
            s.text.line_height_multiple
        ),
        (Some(px(18.0)), None, Some(1.5))
    );
    let s = styled_in(&theme, "text-xs");
    assert_eq!(s.text.line_height_multiple, Some(1.0 / 0.75));
    assert!(parse(&theme, "text-2xs").unknown().len() == 1);
    for class in ["text-sm", "text-lg", "text-sm/6"] {
        assert_ne!(parse(&theme, class).deps() & deps::THEME, 0, "{class}");
    }
    // `text-lg/7`'s line height is its own, and `text-base` has no token.
    for class in ["text-lg/7", "text-base"] {
        assert_eq!(parse(&theme, class).deps() & deps::THEME, 0, "{class}");
    }

    // A modifier or any `leading-*` wins over the token.
    let s = styled_in(&theme, "text-sm/6");
    assert_eq!(
        (s.text.line_height, s.text.line_height_multiple),
        (Some(px(24.0)), None)
    );
    let s = styled_in(&theme, "leading-tight text-sm");
    assert_eq!(
        (s.text.line_height, s.text.line_height_multiple),
        (None, Some(1.25))
    );
    let s = styled_in(&theme, "text-lg leading-[22px]");
    assert_eq!(
        (s.text.line_height, s.text.line_height_multiple),
        (Some(px(22.0)), None)
    );

    // A token wins over `nsh.json` `"tailwind"`'s step, with or without a
    // line height of its own.
    let mut configured =
        Theme::from_json(r#"{ "fontSize": { "sm": [15, 1.6], "body": 15 } }"#).unwrap();
    tokens.set_number("text-body--line-height", 22.0);
    configured.set_tokens(&tokens);
    let s = styled_in(&configured, "text-sm");
    assert_eq!(
        (s.text.font_size, s.text.line_height),
        (Some(px(13.0)), Some(px(20.0)))
    );
    let s = styled_in(&configured, "text-body");
    assert_eq!(
        (s.text.font_size, s.text.line_height),
        (Some(px(15.0)), Some(px(22.0)))
    );

    // A changed value, or the same value of another kind, resolves them
    // again.
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);
    let line = |tailwind: &mut Tailwind| {
        let list = tailwind.get("text-sm").0;
        let s = applied(tailwind.theme(), &list, false);
        (s.text.line_height, s.text.line_height_multiple)
    };
    assert_eq!(line(&mut tailwind), (Some(px(20.0)), None));
    tokens.set_number("text-sm--line-height", 1.5);
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    assert_eq!(line(&mut tailwind), (Some(px(1.5)), None));
    tokens.mark_unitless("text-sm--line-height");
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    assert_eq!(line(&mut tailwind), (None, Some(1.5)));
    tokens.set_number("text-sm--line-height", 24.0);
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    assert_eq!(line(&mut tailwind), (Some(px(24.0)), None));
}

/// `classes` applied with `theme`, in light appearance.
fn styled_in(theme: &Theme, classes: &str) -> Style {
    let group = |_: &str| 0;
    let list = parse(theme, classes);
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let mut style = Style::default();
    let context = Context {
        env: ClassEnvironment::default(),
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states: 0,
        position: 0,
        group: &group,
    };
    list.apply(
        &context,
        theme,
        &mut style,
        &mut ClassProps::default(),
        |_| {},
    );
    style
}

#[test]
fn current_colors_follow_the_cascade_and_inherit() {
    for classes in [
        "text-red-500 border-2 border-blue-500 border-current ring ring-blue-500 ring-current outline-2 outline-blue-500 outline-current",
        "text-red-500 border-current border-2 ring-current ring outline-current outline-2",
    ] {
        let s = styled(classes);
        let color = s.text.color.unwrap();
        assert_eq!(s.view.borders.colors, [color; 4], "{classes}");
        assert_eq!(s.view.outline.color, color, "{classes}");
        assert!(
            s.view
                .effects
                .as_ref()
                .unwrap()
                .box_shadows
                .iter()
                .all(|shadow| shadow.color == color)
        );
    }
    assert_eq!(styled("text-red-500 text-inherit").text.color, None);
    assert_eq!(styled("text-red-500 text-current").text.color, None);
}

#[test]
fn arbitrary_current_colors_are_the_text_color() {
    let red = Color(0xff00_00ff);
    let s = styled(
        "text-[#ff0000] bg-[currentColor] border-2 border-[currentColor]/50 outline-2 outline-[color:currentColor]",
    );
    assert_eq!(s.view.background_color, red);
    assert_eq!(s.view.borders.colors[0].0 >> 8, 0xff_0000);
    assert!((0x7f..=0x80).contains(&(s.view.borders.colors[0].0 & 0xff)));
    assert_eq!(s.view.outline.color, red);
    // `currentColor` inside a value: filled in with the text color.
    let s = styled(
        "text-[#ff0000] decoration-[color-mix(in_srgb,currentColor_50%,#0000ff)] bg-[linear-gradient(currentColor,#0000ff)]",
    );
    let mix = s.text.decoration_color.unwrap().0;
    assert_eq!((mix >> 24, (mix >> 8) & 0xff), (0x80, 0x80), "{mix:x}");
    let stops = &s.view.effects.as_ref().unwrap().background_images[0].stops;
    assert_eq!(stops[0].color, red);
    let theme = themed();
    assert_ne!(
        parse(
            &theme,
            "bg-[color-mix(in_srgb,currentColor_50%,transparent)]"
        )
        .deps()
            & deps::CURRENT_COLOR,
        0
    );
    assert!(
        !parse(&theme, "bg-[color-mix(in_nope,currentColor,red)]")
            .unknown()
            .is_empty()
    );
}

#[test]
fn arbitrary_lengths_require_css_units_and_use_the_configured_rem() {
    let mut theme = themed();
    theme.rem = 20.0;
    for (classes, expected) in [("w-[2rem]", 40.0), ("w-[2pt]", 8.0 / 3.0)] {
        let list = parse(&theme, classes);
        let group = |_: &str| 0;
        let cx = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(390.0, 844.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        let mut s = Style::default();
        list.apply(&cx, &theme, &mut s, &mut ClassProps::default(), |_| {});
        assert_eq!(s.layout.size.width, taffy::Dimension::length(expected));
    }
    for classes in [
        "w-[100]",
        "p-[8]",
        "text-[14]",
        "rounded-[8]",
        "rotate-1.5",
        "scale-x-12.5",
    ] {
        assert_eq!(parse(&theme, classes).unknown().len(), 1, "{classes}");
    }
    assert_eq!(
        styled("inset-s-4").logical.inset[0],
        styled("start-4").logical.inset[0]
    );
    assert_eq!(
        styled("inset-e-4").logical.inset[1],
        styled("end-4").logical.inset[1]
    );
}

#[test]
fn configured_rem_reaches_composite_css_values() {
    let mut theme = themed();
    theme.rem = 20.0;
    let list = parse(&theme, "shadow-[0_1rem_2rem_3px_#000]");
    let mut style = Style::default();
    let group = |_: &str| 0;
    let context = Context {
        env: ClassEnvironment::default(),
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states: 0,
        position: 0,
        group: &group,
    };
    list.apply(
        &context,
        &theme,
        &mut style,
        &mut ClassProps::default(),
        |_| {},
    );
    let effects = style.view.effects.unwrap();
    assert_eq!(effects.box_shadows[0].offset_y, px(20.0));
    assert_eq!(effects.box_shadows[0].blur, px(40.0));
    assert_eq!(effects.box_shadows[0].spread, px(3.0));
}

#[test]
fn arbitrary_rem_breakpoints_and_container_queries_use_configured_rem() {
    let mut theme = themed();
    theme.rem = 20.0;
    let p = taffy::LengthPercentage::length;

    let at_window = |classes: &str, width: f32| {
        let list = parse(&theme, classes);
        assert!(list.unknown().is_empty(), "{classes}: {:?}", list.unknown());
        let group = |_: &str| 0;
        let cx = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(width, 844.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        let mut style = Style::default();
        list.apply(&cx, &theme, &mut style, &mut ClassProps::default(), |_| {});
        style.layout.padding.left
    };

    let at_container = |classes: &str, width: f32| {
        let list = parse(&theme, classes);
        assert!(list.unknown().is_empty(), "{classes}: {:?}", list.unknown());
        let group = |_: &str| 0;
        let cx = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(1024.0, 768.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        let data = |_: Option<&str>, _: &str| false;
        let container = |_: &str| Some(width);
        let tree = Tree {
            data: &data,
            container: &container,
        };
        let mut style = Style::default();
        list.apply_with(
            &cx,
            &tree,
            &theme,
            CurrentColor::default(),
            DEFAULT_CH,
            &mut style,
            &mut ClassProps::default(),
            |_| {},
        );
        style.layout.padding.left
    };

    // Viewport breakpoints: 40rem * 20pt/rem = 800pt (not 640pt).
    assert_eq!(at_window("p-2 min-[40rem]:p-4", 640.0), p(8.0));
    assert_eq!(at_window("p-2 min-[40rem]:p-4", 799.0), p(8.0));
    assert_eq!(at_window("p-2 min-[40rem]:p-4", 800.0), p(16.0));
    assert_eq!(at_window("p-2 max-[40rem]:p-4", 640.0), p(16.0));
    assert_eq!(at_window("p-2 max-[40rem]:p-4", 799.0), p(16.0));
    assert_eq!(at_window("p-2 max-[40rem]:p-4", 800.0), p(8.0));
    // Case-insensitive units and non-rem units remain consistent.
    assert_eq!(at_window("p-2 min-[40REM]:p-4", 799.0), p(8.0));
    assert_eq!(at_window("p-2 min-[40REM]:p-4", 800.0), p(16.0));
    assert_eq!(at_window("p-2 min-[600px]:p-4", 599.0), p(8.0));
    assert_eq!(at_window("p-2 min-[600px]:p-4", 600.0), p(16.0));
    assert_eq!(at_window("p-2 min-[600PX]:p-4", 599.0), p(8.0));
    assert_eq!(at_window("p-2 min-[600PX]:p-4", 600.0), p(16.0));
    assert_eq!(at_window("p-2 min-[300pt]:p-4", 399.0), p(8.0));
    assert_eq!(at_window("p-2 min-[300pt]:p-4", 400.0), p(16.0));
    assert_eq!(at_window("p-2 sm:p-4", 639.0), p(8.0));
    assert_eq!(at_window("p-2 sm:p-4", 640.0), p(16.0));

    // Container queries: 30rem * 20pt/rem = 600pt (not 480pt).
    for classes in [
        "p-2 @[30rem]:p-4",
        "p-2 @min-[30rem]:p-4",
        "p-2 @[30REM]:p-4",
    ] {
        assert_eq!(at_container(classes, 480.0), p(8.0), "{classes}");
        assert_eq!(at_container(classes, 599.0), p(8.0), "{classes}");
        assert_eq!(at_container(classes, 600.0), p(16.0), "{classes}");
    }
    assert_eq!(at_container("p-2 @max-[30rem]:p-4", 480.0), p(16.0));
    assert_eq!(at_container("p-2 @max-[30rem]:p-4", 599.0), p(16.0));
    assert_eq!(at_container("p-2 @max-[30rem]:p-4", 600.0), p(8.0));

    // Unsupported, negative, and non-finite values are rejected.
    for invalid in [
        "min-[40em]:p-4",
        "min-[-40rem]:p-4",
        "min-[30000000000000000000000000000000000000rem]:p-4",
        "@[30em]:p-4",
    ] {
        assert_eq!(parse(&theme, invalid).unknown().len(), 1, "{invalid}");
    }
}

#[test]
fn arbitrary_rem_stroke_width_uses_configured_rem() {
    let mut theme = themed();
    theme.rem = 20.0;
    for (classes, expected) in [
        ("stroke-[0.5rem]", 10.0),
        ("stroke-[length:0.5rem]", 10.0),
        ("stroke-[0.5REM]", 10.0),
        ("stroke-[length:0.5REM]", 10.0),
        ("stroke-[1.5px]", 1.5),
        ("stroke-[1.5pt]", 2.0),
        ("stroke-[2]", 2.0),
        ("stroke-[number:2.5]", 2.5),
    ] {
        assert_eq!(
            styled_in(&theme, classes).paint.stroke_width,
            Some(px(expected)),
            "{classes}"
        );
    }
    for invalid in [
        "stroke-[-0.5rem]",
        "stroke-[-0.5REM]",
        "stroke-[0.5em]",
        "stroke-[1e38rem]",
        "stroke-[1e38REM]",
    ] {
        assert_eq!(parse(&theme, invalid).unknown().len(), 1, "{invalid}");
    }
}

#[test]
fn object_positions() {
    use crate::style::{ObjectPosition, PositionAxis as A};
    let theme = themed();
    let at = |class: &str| styled_in(&theme, class).view.object_position;
    assert_eq!(at("object-center"), ObjectPosition::CENTER);
    assert_eq!(at("object-top"), ObjectPosition::new(A::CENTER, A::START));
    assert_eq!(at("object-bottom"), ObjectPosition::new(A::CENTER, A::END));
    assert_eq!(at("object-left"), ObjectPosition::new(A::START, A::CENTER));
    assert_eq!(at("object-right"), ObjectPosition::new(A::END, A::CENTER));
    for (a, b) in [
        ("object-top-left", "object-left-top"),
        ("object-top-right", "object-right-top"),
        ("object-bottom-left", "object-left-bottom"),
        ("object-bottom-right", "object-right-bottom"),
    ] {
        assert_eq!(at(a), at(b));
    }
    assert_eq!(
        at("object-top-left"),
        ObjectPosition::new(A::START, A::START)
    );
    assert_eq!(
        at("object-bottom-right"),
        ObjectPosition::new(A::END, A::END)
    );
    assert_eq!(
        at("object-[25%_75%]"),
        ObjectPosition::parse("25% 75%").unwrap()
    );
    assert_eq!(
        at("object-[right_10px_bottom_20%]"),
        ObjectPosition::parse("right 10px bottom 20%").unwrap()
    );
    // `object-fit` beside it.
    let (style, _) = styled_with(
        "object-cover object-top",
        ClassEnvironment::default(),
        (390.0, 844.0),
        0,
    );
    assert_eq!(
        style.pending.object_fit,
        Some(crate::ops::ResizeMode::Cover)
    );
    assert_eq!(style.view.object_position, at("object-top"));
    let list = parse(
        &theme,
        "object-[sideways] object-[1px_2px_3px] object-middle",
    );
    let unknown: Vec<&str> = list.unknown().iter().map(|s| &**s).collect();
    assert_eq!(
        unknown,
        ["object-[sideways]", "object-[1px_2px_3px]", "object-middle"]
    );
}

/// Tailwind 4.3's order, which `getClassOrder` gives: a class's highest
/// variant decides, then its next highest; one more variant comes later.
#[test]
fn variants_sort_as_tailwind_sorts_them() {
    let pad = |classes: &str, dark: bool, width: f32, states: u16| {
        let env = ClassEnvironment {
            dark,
            ..Default::default()
        };
        styled_with(classes, env, (width, 800.0), states)
            .0
            .layout
            .padding
            .left
    };
    let p = |n: f32| taffy::LengthPercentage::length(n);
    // `max-*` widest first: the narrowest wins.
    assert_eq!(pad("max-md:p-2 max-lg:p-4", false, 600.0, 0), p(8.0));
    assert_eq!(pad("max-lg:p-4 max-md:p-2", false, 600.0, 0), p(8.0));
    // `px` before `rem`: `max-sm` (40rem) after `max-[600px]`.
    assert_eq!(pad("max-sm:p-2 max-[600px]:p-4", false, 500.0, 0), p(8.0));
    // A second variant comes after the first alone.
    let hovered = state::HOVERED;
    assert_eq!(pad("dark:hover:p-2 dark:p-4", true, 390.0, hovered), p(8.0));
    assert_eq!(pad("md:hover:p-2 md:p-4", false, 800.0, hovered), p(8.0));
    // Groups by their state (`focus` after `hover`), not by position.
    let group = ClassEnvironment::default();
    let list = parse(&themed(), "group-focus:p-2 group-hover:p-4");
    let mut style = Style::default();
    let mut props = ClassProps::default();
    let g = |_: &str| state::HOVERED | state::FOCUSED;
    list.apply(
        &Context {
            env: group,
            window: crate::geometry::size_pt(390.0, 800.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &g,
        },
        &themed(),
        &mut style,
        &mut props,
        |_| {},
    );
    assert_eq!(style.layout.padding.left, p(8.0));
    // `indeterminate:` after `checked:`.
    let both = state::CHECKED | state::INDETERMINATE;
    assert_eq!(
        pad("indeterminate:p-2 checked:p-4", false, 390.0, both),
        p(8.0)
    );
}

/// Bare values as Tailwind takes them: written as JavaScript prints
/// numbers, integers where Tailwind wants them.
#[test]
fn bare_values_follow_tailwinds_grammar() {
    let theme = themed();
    for unknown in [
        "p-.5",
        "p-+4",
        "m-1e1",
        "border-1.5",
        "ring-2.5",
        "outline-0.5",
        "duration-1.5",
        "brightness-1.5",
        "grow-1.5",
        "line-clamp-1.5",
        "z-+4",
        "grid-cols-+2",
        "decoration-px",
        "outline-px",
        "outline-offset-px",
        "underline-offset-px",
        "w-prose",
        "min-w-prose",
        "size-screen",
        "w-1.5/2",
        "from-10.5%",
        "p-[-4px]",
        "w-[-10px]",
        "gap-[-2px]",
        "rounded-[-4px]",
        "text-[-4px]",
    ] {
        assert!(
            !parse(&theme, unknown).unknown().is_empty(),
            "{unknown} is no Tailwind class (or no valid CSS)"
        );
    }
    for known in [
        "p-0.5",
        "p-3.25",
        "opacity-2.5",
        "bg-red-500/2.5",
        "max-w-prose",
        "w-dvh",
        "size-dvw",
        "basis-3xs",
        "-m-[4px]",
        "z-[+4]",
        "perspective-none",
        "bg-mauve-500",
        "text-taupe-950",
        "border-olive-200",
        "ring-mist-400",
        "shadow-current",
        "inset-shadow-current",
        "text-shadow-current",
        "drop-shadow-current",
        "drop-shadow-red-500",
        "ring-offset-current",
        "decoration-current",
        "caret-current",
        "from-current",
        "via-current",
        "to-current",
        "bg-current/50",
        "shadow-xl/20",
        "drop-shadow-md/20",
        "text-shadow-md/20",
    ] {
        assert_eq!(
            parse(&theme, known).unknown(),
            &[] as &[Box<str>],
            "{known}"
        );
    }
}

#[test]
fn sticky_is_position_sticky() {
    // `sticky` is CSS's `position: sticky`; a later position wins.
    let s = styled("sticky top-0");
    assert!(s.pending.sticky_position);
    assert_eq!(s.layout.position, taffy::Position::Relative);
    assert!(!styled("sticky absolute").pending.sticky_position);
}

/// Tailwind CSS 4's `fill-*` / `stroke-*`: `fill: <color>`, `fill: none`,
/// `fill: currentcolor`, `fill: inherit`, `stroke: <color>`,
/// `stroke-width: <number>` and an arbitrary length.
#[test]
fn svg_paint_utilities_follow_tailwind_css() {
    use crate::style::SvgPaint;
    let s = styled("fill-red-500/50 stroke-blue-500 stroke-2");
    assert_eq!(s.paint.fill, Some(SvgPaint::Color(Color(0xfb2c_3680))));
    assert_eq!(s.paint.stroke, Some(SvgPaint::Color(Color(0x2b7f_ffff))));
    assert_eq!(s.paint.stroke_width, Some(px(2.0)));
    let s = styled("fill-none stroke-current stroke-[1.5px]");
    assert_eq!(s.paint.fill, Some(SvgPaint::None));
    assert_eq!(s.paint.stroke, Some(SvgPaint::CurrentColor));
    assert_eq!(s.paint.stroke_width, Some(px(1.5)));
    let s = styled("fill-current stroke-none stroke-0 stroke-[#00ff00]");
    assert_eq!(s.paint.fill, Some(SvgPaint::CurrentColor));
    assert_eq!(s.paint.stroke, Some(SvgPaint::Color(Color(0x00ff_00ff))));
    assert_eq!(s.paint.stroke_width, Some(px(0.0)));
    // `inherit` takes the parent's, which is what an unset property does.
    let s = styled("fill-red-500 fill-inherit");
    assert_eq!(s.paint.fill, None);
    // The design tokens, light and dark.
    let ui = ui_theme();
    let s = styled("stroke-primary");
    assert_eq!(
        s.paint.stroke,
        Some(SvgPaint::Color(Color::from(
            ui.color("primary").unwrap().light
        )))
    );
}

#[test]
fn env_in_arbitrary_spacing() {
    use crate::style::EnvVar::*;
    let s = styled(
        "pb-[env(safe-area-inset-bottom)] pt-[calc(env(safe-area-inset-top)+8px)] \
         mb-[env(keyboard-inset-height)] ml-[calc(4px_+_env(safe-area-inset-left))] \
         px-[env(safe-area-inset-right,_4px)]",
    );
    assert_eq!(
        s.pending.env.padding,
        [
            Some(SafeAreaInsetTop),
            Some(SafeAreaInsetRight),
            Some(SafeAreaInsetBottom),
            Some(SafeAreaInsetRight)
        ]
    );
    assert_eq!(s.layout.padding.top, taffy::LengthPercentage::length(8.0));
    assert_eq!(
        s.pending.env.margin,
        [
            None,
            None,
            Some(KeyboardInsetHeight),
            Some(SafeAreaInsetLeft)
        ]
    );
    assert_eq!(
        s.layout.margin.left,
        taffy::LengthPercentageAuto::length(4.0)
    );
    // A later utility wins, as in CSS.
    assert_eq!(
        styled("pb-[env(keyboard-inset-height)] pb-2")
            .pending
            .env
            .padding[2],
        None
    );
    // Unsupported: unknown classes.
    let list = parse(
        &themed(),
        "ps-[env(safe-area-inset-left)] -mb-[env(keyboard-inset-height)] pb-[env(nope)] \
         pb-[calc(env(safe-area-inset-top)*2)] w-[env(safe-area-inset-top)]",
    );
    assert_eq!(list.unknown().len(), 5, "{:?}", list.unknown());
}

/// `var()` of a design token inside an arbitrary value, which Tailwind CSS
/// writes through to CSS and CSS resolves: the same as the `(--name)`
/// shorthand Tailwind defines as `[var(--name)]`.
#[test]
fn var_of_a_token_in_an_arbitrary_value() {
    let mut tokens = ui_theme();
    tokens.set_number("press", 0.97);
    tokens.set_number("ring-width", 3.0);
    let mut theme = Theme::default();
    theme.set_tokens(&tokens);
    let same = |written: &str, shorthand: &str| {
        let (a, b) = (styled_in(&theme, written), styled_in(&theme, shorthand));
        assert_eq!(
            format!("{a:?}"),
            format!("{b:?}"),
            "{written} vs {shorthand}"
        );
    };
    same("rounded-[var(--radius)]", "rounded-(--radius)");
    same("bg-[var(--primary)]", "bg-(--primary)");
    same("bg-[color:var(--primary)]", "bg-(color:--primary)");
    same("scale-[var(--press)]", "scale-(--press)");
    same("-scale-x-[var(--press)]", "-scale-x-(--press)");
    same(
        "ring-[length:var(--ring-width)]",
        "ring-(length:--ring-width)",
    );
    same("scale-[number:var(--press)]", "scale-(number:--press)");
    let radius = tokens.number("radius").unwrap();
    assert_eq!(
        styled_in(&theme, "rounded-[var(--radius)]")
            .view
            .border_radius,
        px(radius)
    );
    // Two tokens in one value, inside a function that stays as written.
    let hex = |name: &str| format!("#{:08x}", Color::from(tokens.color(name).unwrap().light).0);
    same(
        "bg-[linear-gradient(90deg,var(--primary),var(--muted))]",
        &format!(
            "bg-[linear-gradient(90deg,{},{})]",
            hex("primary"),
            hex("muted")
        ),
    );
    // It follows the tokens, as the shorthand does; a value naming none
    // doesn't.
    let list = parse(&theme, "rounded-[var(--radius)]");
    assert_ne!(list.deps() & deps::THEME, 0);
    let list = parse(&theme, "w-[nope(1px)] rounded-[myvar(--radius)]");
    assert_eq!(list.deps() & deps::THEME, 0);
    assert_eq!(list.unknown().len(), 2, "{:?}", list.unknown());
    // A token there is not, a fallback, or a hint the token can't take
    // stays unknown.
    let list = parse(
        &theme,
        "rounded-[var(--nope)] rounded-[var(--radius,_4px)] bg-[image:var(--primary)]",
    );
    assert_eq!(list.unknown().len(), 3, "{:?}", list.unknown());
}

#[test]
fn calc_in_arbitrary_length() {
    let mut tokens = ui_theme();
    tokens.set_number("radius-ui", 10.0);
    tokens.set_number("text-ui", 13.0);
    tokens.set_number("x", 20.0);
    tokens.set_number("a", 10.0);
    tokens.set_number("b", 4.0);
    let mut theme = Theme::default();
    theme.set_tokens(&tokens);

    // Control group: plain var() and shorthand resolve to 10px.
    for control in ["rounded-[var(--radius-ui)]", "rounded-(--radius-ui)"] {
        let list = parse(&theme, control);
        assert!(list.unknown().is_empty(), "{control}: {:?}", list.unknown());
        assert_ne!(list.deps() & deps::THEME, 0, "{control}");
        assert_eq!(styled_in(&theme, control).view.border_radius, px(10.0));
    }

    // Scaling by unitless factors and length addition / subtraction.
    for (class, expected) in [
        ("rounded-[calc(var(--radius-ui)*0.8)]", 8.0),
        ("rounded-[calc(0.8*var(--radius-ui))]", 8.0),
        ("rounded-[calc(10px*0.8)]", 8.0),
        ("rounded-[calc(var(--radius-ui)+4px)]", 14.0),
        ("rounded-[calc(var(--radius-ui)-2px)]", 8.0),
        ("rounded-[calc(1rem+4px)]", 20.0),
        ("rounded-[calc(var(--a)+var(--b))]", 14.0),
        ("rounded-[calc(var(--radius-ui)_+_4px)]", 14.0),
        ("rounded-[calc(var(--radius-ui)_-_2px)]", 8.0),
        ("rounded-[calc(var(--radius-ui)_*_0.8)]", 8.0),
    ] {
        assert_eq!(
            styled_in(&theme, class).view.border_radius,
            px(expected),
            "{class}"
        );
    }
    assert_eq!(
        styled_in(&theme, "h-[calc(var(--x)*2)]").layout.size.height,
        taffy::Dimension::length(40.0)
    );
    assert_eq!(
        styled_in(&theme, "text-[length:calc(var(--text-ui)*14/13)]")
            .text
            .font_size,
        Some(px(14.0))
    );
    let spaced_text = styled_in(&theme, "text-[length:calc(var(--text-ui)_*_14_/_13)]/6");
    assert_eq!(spaced_text.text.font_size, Some(px(14.0)));
    assert_eq!(spaced_text.text.line_height, Some(px(24.0)));

    // Custom `theme.rem` and theme dependency tracking.
    let mut custom_rem = theme.clone();
    custom_rem.rem = 20.0;
    assert_eq!(
        styled_in(&custom_rem, "rounded-[calc(1rem+4px)]")
            .view
            .border_radius,
        px(24.0)
    );
    assert_ne!(
        parse(&theme, "rounded-[calc(var(--radius-ui)*0.8)]").deps() & deps::THEME,
        0
    );
    assert_eq!(
        parse(&theme, "rounded-[calc(10px*0.8)]").deps() & deps::THEME,
        0
    );

    // Live token updates through `Tailwind::set_tokens`.
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);
    let before = tailwind.get("rounded-[calc(var(--radius-ui)*0.8)]").0;
    assert!(before.unknown().is_empty(), "{:?}", before.unknown());
    assert_eq!(
        applied(tailwind.theme(), &before, false).view.border_radius,
        px(8.0)
    );
    tokens.set_number("radius-ui", 15.0);
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    let after = tailwind.get("rounded-[calc(var(--radius-ui)*0.8)]").0;
    assert!(after.unknown().is_empty(), "{:?}", after.unknown());
    assert_eq!(
        applied(tailwind.theme(), &after, false).view.border_radius,
        px(12.0)
    );

    // Representative rejections: unknown token, division by zero, illegal dimensions,
    // unsupported units, and forms outside the restricted grammar.
    for bad in [
        "rounded-[calc(var(--nope)*0.8)]",
        "rounded-[calc(var(--radius-ui)/0)]",
        "rounded-[calc(10px/0)]",
        "rounded-[calc(10px*2px)]",
        "rounded-[calc(10px/2px)]",
        "rounded-[calc(10px+2)]",
        "rounded-[calc(2+10px)]",
        "rounded-[calc(2/10px)]",
        "w-[calc(100%-20px)]",
        "rounded-[calc(10em+2px)]",
        "w-[calc((var(--a)+var(--b))*2)]",
        "rounded-[calc(calc(10px+4px))]",
        "rounded-[calc(2*4)]",
        "w-[calc(10px+2px*3)]",
        "w-[calc(10px*2+4px)]",
        "rounded-[calc(10px_-4px)]",
        "rounded-[calc(1e38px*10)]",
        "rounded-[calc()]",
        "rounded-[calc(10px+4px]",
        "rounded-[calc(10px+4px))]",
        "rounded-[calc(var(--primary)*2)]",
        "rounded-[calc(2px-10px)]",
    ] {
        let list = parse(&theme, bad);
        assert_eq!(list.unknown().len(), 1, "expected unknown: {bad}");
    }

    // Regression: `calc(env(...))` on spacing utilities stays intact.
    let env_s = styled_in(&theme, "pt-[calc(env(safe-area-inset-top)+var(--a))]");
    assert_eq!(
        env_s.pending.env.padding[0],
        Some(crate::style::EnvVar::SafeAreaInsetTop)
    );
    assert_eq!(
        env_s.layout.padding.top,
        taffy::LengthPercentage::length(10.0)
    );
}

/// `bg-[image:…]`: Tailwind's type hint for an arbitrary background image.
/// The gradient after it is drawn as the one written without the hint.
mod bg_image_hint {
    use super::*;

    fn images(classes: &str) -> Vec<crate::effects::Gradient> {
        styled(classes)
            .view
            .effects
            .map(|e| e.background_images.clone())
            .unwrap_or_default()
    }

    #[test]
    fn a_hinted_gradient_is_the_gradient() {
        for gradient in [
            "linear-gradient(#000,#fff)",
            "linear-gradient(45deg,#f00,#00f)",
            "linear-gradient(to_right,#ff0000,#0000ff_60%)",
            "radial-gradient(circle_at_center,#ff0000,#0000ff)",
            "conic-gradient(from_45deg,#ff0000,#0000ff)",
            "repeating-linear-gradient(45deg,#000_0,#fff_10px)",
            "linear-gradient(currentColor,#0000ff)",
        ] {
            let hinted = images(&format!("bg-[image:{gradient}]"));
            assert!(!hinted.is_empty(), "{gradient}");
            assert_eq!(hinted, images(&format!("bg-[{gradient}]")), "{gradient}");
        }
        // Under a variant, and over a color of the same list.
        let theme = themed();
        let list = parse(
            &theme,
            "bg-red-500 hover:bg-[image:linear-gradient(#000,#fff)]",
        );
        assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    }

    #[test]
    fn what_is_no_gradient_stays_unknown() {
        let theme = themed();
        for class in [
            "bg-[image:#ff0000]",
            "bg-[image:url(a.png)]",
            "bg-[image:linear-gradient(nonsense)]",
            "bg-[image:]",
        ] {
            assert_eq!(parse(&theme, class).unknown().len(), 1, "{class}");
        }
        // A color keeps its own hint.
        assert_eq!(
            styled("bg-[color:#ff0000]").view.background_color,
            Color(0xff00_00ff)
        );
    }
}

/// A text color with an opacity modifier where the color is arbitrary or a
/// design token (`text-[#ff0000]/50`, `text-primary/50`): the color at
/// that alpha, as `bg-` and `border-` take it. A size keeps its line
/// height (`text-[14px]/6`).
mod text_color_opacity {
    use super::*;

    fn text_color(classes: &str, dark: bool) -> Option<Color> {
        let env = ClassEnvironment {
            dark,
            ..Default::default()
        };
        styled_with(classes, env, (390.0, 844.0), 0).0.text.color
    }

    #[test]
    fn an_arbitrary_text_color_takes_an_opacity() {
        for (class, color) in [
            ("text-[#ff0000]", 0xff00_00ff_u32),
            ("text-[#ff0000]/50", 0xff00_0080),
            ("text-[#ff0000]/[0.5]", 0xff00_0080),
            ("text-[color:#ff0000]/50", 0xff00_0080),
            ("text-[rgb(0_0_255)]/25", 0x0000_ff40),
            ("text-[color:rgb(0_0_255)]/25", 0x0000_ff40),
            ("text-[color:rgb(0_0_255)]", 0x0000_ffff),
        ] {
            assert_eq!(text_color(class, false), Some(Color(color)), "{class}");
        }
        // What `bg-` makes of the same value.
        for value in [
            "[#336699]/30",
            "[color:#336699]/30",
            "[hsl(210_50%_40%)]/[30%]",
        ] {
            let s = styled(&format!("text-{value} bg-{value}"));
            assert_eq!(s.text.color, Some(s.view.background_color), "{value}");
        }
    }

    #[test]
    fn a_token_text_color_takes_an_opacity() {
        let ui = ui_theme();
        for dark in [false, true] {
            let primary = ui.color("primary").unwrap();
            let primary = Color::from(if dark { primary.dark } else { primary.light });
            let half = primary.with_alpha(0.5);
            assert_eq!(text_color("text-primary", dark), Some(primary), "{dark}");
            assert_eq!(text_color("text-primary/50", dark), Some(half), "{dark}");
            assert_eq!(
                text_color("text-(--primary)/50", dark),
                Some(half),
                "{dark}"
            );
            assert_eq!(
                text_color("text-(color:--primary)/50", dark),
                Some(half),
                "{dark}"
            );
        }
        // Under a variant too.
        let theme = themed();
        assert!(
            parse(&theme, "hover:text-muted-foreground/70")
                .unknown()
                .is_empty()
        );
    }

    #[test]
    fn a_size_keeps_its_line_height() {
        let s = styled("text-[14px]/6");
        assert_eq!(s.text.font_size, Some(px(14.0)));
        assert_eq!(s.text.line_height, Some(px(24.0)));
        let s = styled("text-[14px]/[1.5]");
        assert_eq!(s.text.font_size, Some(px(14.0)));
        assert_eq!(s.text.line_height_multiple, Some(1.5));
        let s = styled("text-[14px]/[150%]");
        assert_eq!(s.text.line_height_em, Some(1.5));
        assert_eq!(s.text.color, None);
        let s = styled("text-lg/7");
        assert_eq!(s.text.font_size, Some(px(18.0)));
        assert_eq!(s.text.line_height, Some(px(28.0)));
    }
}

fn split(token: &str) -> (Vec<&str>, &str) {
    let split = split_variants(token);
    (split.variants.collect(), split.utility)
}

#[test]
fn variants_split_at_colons_outside_brackets() {
    assert_eq!(split("p-4"), (Vec::new(), "p-4"));
    assert_eq!(split("hover:focus:p-4"), (vec!["hover", "focus"], "p-4"));
    assert_eq!(
        split("min-[600px]:max-[700px]:w-4"),
        (vec!["min-[600px]", "max-[700px]"], "w-4")
    );
    assert_eq!(
        split("data-[state:open]:bg-black"),
        (vec!["data-[state:open]"], "bg-black")
    );
    assert_eq!(
        split("bg-[url(http://example.test/x)]"),
        (Vec::new(), "bg-[url(http://example.test/x)]")
    );
    assert_eq!(split(":p-4"), (vec![""], "p-4"));
    assert_eq!(split("hover::p-4"), (vec!["hover", ""], "p-4"));
    assert_eq!(split("hover[:p-4"), (Vec::new(), "hover[:p-4"));
}

fn applied(theme: &Theme, list: &ClassList, dark: bool) -> Style {
    let group = |_: &str| 0;
    let cx = Context {
        env: ClassEnvironment {
            dark,
            ..ClassEnvironment::default()
        },
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states: 0,
        position: 0,
        group: &group,
    };
    let mut style = Style::default();
    list.apply(&cx, theme, &mut style, &mut ClassProps::default(), |_| {});
    style
}

fn background(theme: &Theme, list: &ClassList, dark: bool) -> Color {
    applied(theme, list, dark).view.background_color
}

#[test]
fn cached_tokens_follow_theme_token_generations() {
    let mut tokens = crate::element::Tokens::default();
    tokens.set_color(
        "brand",
        crate::element::AdaptiveColor::rgb(0x00ff00, 0x00ff00),
    );
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);

    let list = tailwind.get("bg-brand").0;
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let before = background(tailwind.theme(), &list, false);
    assert_eq!(before, Color::from(tokens.color("brand").unwrap().light));

    let missing = tailwind.get("bg-other").0;
    assert_eq!(missing.unknown().len(), 1);

    tokens.set_color(
        "brand",
        crate::element::AdaptiveColor::rgb(0xff0000, 0xff0000),
    );
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    let list = tailwind.get("bg-brand").0;
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let after = background(tailwind.theme(), &list, false);
    assert_eq!(after, Color::from(tokens.color("brand").unwrap().light));
    assert_ne!(before, after);

    let mut renamed = crate::element::Tokens::default();
    renamed.set_color(
        "other",
        crate::element::AdaptiveColor::rgb(0x0000ff, 0x0000ff),
    );
    assert_eq!(tailwind.set_tokens(&renamed), Some(u16::MAX));
    let list = tailwind.get("bg-other").0;
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
}

#[test]
fn token_values_reparse_previously_unknown_substitutions() {
    let mut tokens = crate::element::Tokens::default();
    tokens.set_number("width", -1.0);
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);
    let list = tailwind.get("w-(--width)").0;
    assert_eq!(list.unknown().len(), 1);
    assert_ne!(list.deps() & deps::THEME, 0);

    tokens.set_number("width", 4.0);
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    let list = tailwind.get("w-(--width)").0;
    assert!(list.unknown().is_empty(), "{:?}", list.unknown());
    let style = applied(tailwind.theme(), &list, false);
    assert_eq!(style.layout.size.width, taffy::Dimension::length(4.0));
}

#[test]
fn merged_class_lists_keep_their_union_of_dependencies() {
    let mut tokens = crate::element::Tokens::default();
    tokens.set_number("width", -1.0);
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);
    let base = tailwind.get("p-4").0;
    let over = tailwind.get("w-(--width)").0;
    assert_eq!(over.unknown().len(), 1);
    assert_ne!(over.deps() & deps::THEME, 0);

    let merged = base.merged(&over);
    assert_eq!(merged.deps(), base.deps() | over.deps());
}

#[test]
fn selective_token_invalidation_keeps_only_token_independent_cache_entries() {
    let mut tokens = crate::element::Tokens::default();
    tokens.set_number("width", -1.0);
    tokens.set_color(
        "brand",
        crate::element::AdaptiveColor::rgb(0x00ff00, 0x00ff00),
    );
    let mut tailwind = Tailwind::new();
    tailwind.set_tokens(&tokens);
    tailwind.get("p-4");
    tailwind.get("bg-brand");
    tailwind.get("nope-1");
    tailwind.get("w-(--width)");
    assert_eq!(tailwind.token_cache.entries.len(), 4);
    assert!(matches!(
        tailwind.token_cache.entries.get("w-(--width)"),
        Some(Some(Token::UnknownThemed))
    ));

    tokens.set_color(
        "brand",
        crate::element::AdaptiveColor::rgb(0xff0000, 0xff0000),
    );
    assert_eq!(tailwind.set_tokens(&tokens), Some(deps::THEME));
    assert_eq!(tailwind.token_cache.entries.len(), 1);
    assert!(matches!(
        tailwind.token_cache.entries.get("p-4"),
        Some(Some(Token::Rule(_)))
    ));
}

#[test]
fn cached_unknown_tokens_are_reported_in_every_new_string() {
    let mut tailwind = Tailwind::new();
    for classes in ["nope-1 px-3", "nope-1 py-2"] {
        let list = tailwind.get(classes).0;
        assert_eq!(list.unknown(), [Box::<str>::from("nope-1")]);
    }
}

#[test]
fn token_cache_is_bounded() {
    let mut tailwind = Tailwind::new();
    for i in 0..TOKEN_CACHE + 17 {
        let class = format!("w-[{i}px]");
        tailwind.get(&class);
    }
    assert!(tailwind.token_cache.entries.len() <= TOKEN_CACHE);
}

#[test]
fn set_theme_reparses_cached_tokens() {
    let mut tailwind = Tailwind::new();
    let before = tailwind.get("p-4").0;
    let theme = Theme::from_json(r#"{"spacing":8}"#).unwrap();
    tailwind.set_theme(theme);
    assert!(tailwind.token_cache.entries.is_empty());
    let after = tailwind.get("p-4").0;
    assert_ne!(before, after);
}

#[test]
fn container_queries_parse_as_tailwind_4() {
    let theme = themed();
    assert_eq!(parse(&theme, "@container").containers(), &["".into()]);
    assert_eq!(
        parse(&theme, "@container/side flex").containers(),
        &["side".into()]
    );
    for classes in [
        "@md:p-8",
        "@max-md:p-8",
        "@min-md:p-8",
        "@[480px]:p-8",
        "@max-[30rem]:p-8",
        "@md/side:p-8",
        "@[480px]/side:p-8",
        "@sm:@max-lg:flex-row",
    ] {
        let list = parse(&theme, classes);
        assert!(list.unknown().is_empty(), "{classes}");
        assert_ne!(list.deps() & deps::CONTAINER, 0, "{classes}");
    }
    // Unknown sizes, two containers at once, a name in brackets.
    for classes in ["@huge:p-8", "@md/a:@lg/b:p-2", "@:p-2", "@md/[x]:p-2"] {
        assert_eq!(parse(&theme, classes).unknown().len(), 1, "{classes}");
    }
}

#[test]
fn container_queries_compare_the_container_width() {
    let theme = themed();
    let resolve = |classes: &str, width: Option<f32>| {
        let list = parse(&theme, classes);
        let group = |_: &str| 0;
        let cx = Context {
            env: ClassEnvironment::default(),
            window: crate::geometry::size_pt(1024.0, 768.0),
            rtl: false,
            states: 0,
            position: 0,
            group: &group,
        };
        let data = |_: Option<&str>, _: &str| false;
        let container = |name: &str| if name == "side" { Some(100.0) } else { width };
        let tree = Tree {
            data: &data,
            container: &container,
        };
        let mut style = Style::default();
        list.apply_with(
            &cx,
            &tree,
            &theme,
            CurrentColor::default(),
            DEFAULT_CH,
            &mut style,
            &mut ClassProps::default(),
            |_| {},
        );
        style.layout.padding.left
    };
    let p = |n: f32| taffy::LengthPercentage::length(n);
    // `@md` is 28rem: 448 points, inclusive as `min-width`.
    assert_eq!(resolve("p-2 @md:p-8", Some(447.0)), p(8.0));
    assert_eq!(resolve("p-2 @md:p-8", Some(448.0)), p(32.0));
    assert_eq!(resolve("p-2 @md:p-8", None), p(8.0));
    // `@max-md` below 448; after `@md` in the string, ordered first.
    assert_eq!(resolve("@max-md:p-1 p-2", Some(447.0)), p(4.0));
    assert_eq!(resolve("@max-md:p-1 p-2", Some(448.0)), p(8.0));
    // Arbitrary widths, ordered narrowest first whatever the string.
    assert_eq!(resolve("@[600px]:p-4 @[300px]:p-8", Some(700.0)), p(16.0));
    // A named query reads its own container.
    assert_eq!(resolve("p-2 @[50px]/side:p-4", None), p(16.0));
    assert_eq!(resolve("p-2 @[150px]/side:p-4", Some(1000.0)), p(8.0));
}

#[test]
fn non_positive_aspect_ratios_are_rejected() {
    let theme = Theme::from_json(r#"{"aspect": {"zero": 0, "neg": -1, "photo": 1.5}}"#).unwrap();
    for invalid in [
        "aspect-0/1",
        "aspect-1/0",
        "aspect-[0]",
        "aspect-[0/1]",
        "aspect-[0.0]",
        "aspect-[1e-50]",
        "aspect-[10000000000000000000000000000000000000000/1]",
        "aspect-zero",
        "aspect-neg",
    ] {
        assert_eq!(
            parse(&theme, invalid).unknown(),
            &[invalid.into()],
            "{invalid} should be rejected as unknown"
        );
    }

    assert_eq!(
        styled_in(&theme, "aspect-16/9").layout.aspect_ratio,
        Some(16.0 / 9.0)
    );
    assert_eq!(
        styled_in(&theme, "aspect-[1.5]").layout.aspect_ratio,
        Some(1.5)
    );
    assert_eq!(
        styled_in(&theme, "aspect-photo").layout.aspect_ratio,
        Some(1.5)
    );
    assert_eq!(styled_in(&theme, "aspect-auto").layout.aspect_ratio, None);
    // An invalid ratio must be reported unknown and must not overwrite an earlier valid one.
    let list = parse(&theme, "aspect-video aspect-0/1");
    assert_eq!(list.unknown(), &["aspect-0/1".into()]);
    let group = |_: &str| 0;
    let mut style = Style::default();
    let context = Context {
        env: ClassEnvironment::default(),
        window: crate::geometry::size_pt(390.0, 844.0),
        rtl: false,
        states: 0,
        position: 0,
        group: &group,
    };
    list.apply(
        &context,
        &theme,
        &mut style,
        &mut ClassProps::default(),
        |_| {},
    );
    assert_eq!(style.layout.aspect_ratio, Some(16.0 / 9.0));
}

#[test]
fn arbitrary_aspect_accepts_decimal_ratios_and_rejects_invalid_ones() {
    let theme = Theme::default();
    for (class, expected) in [
        ("aspect-[2.39/1]", 2.39_f32),
        ("aspect-[1.85/1]", 1.85_f32),
        ("aspect-[2.39_/_1]", 2.39_f32),
        ("aspect-[16/9.5]", 16.0_f32 / 9.5_f32),
        ("aspect-[4.5/3]", 1.5_f32),
        ("aspect-[.5/.25]", 2.0_f32),
        ("aspect-[4/3]", 4.0_f32 / 3.0_f32),
    ] {
        let got = styled_in(&theme, class)
            .layout
            .aspect_ratio
            .unwrap_or_else(|| panic!("{class} should set aspect_ratio"));
        assert!(
            (got - expected).abs() < 1e-6,
            "{class}: expected {expected}, got {got}"
        );
    }

    for invalid in [
        "aspect-[0/1]",
        "aspect-[1/0]",
        "aspect-[-2.39/1]",
        "aspect-[2.39/-1]",
        "aspect-[0.0/1]",
        "aspect-[1/0.0]",
        "aspect-[1e38/1e-38]",
        "aspect-[1e-38/1e38]",
        "aspect-[2.39/1/2]",
        "aspect-[2_3/1]",
    ] {
        assert_eq!(
            parse(&theme, invalid).unknown(),
            &[Box::from(invalid)],
            "{invalid} should be rejected as unknown"
        );
    }
}
