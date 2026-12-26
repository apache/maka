//! `ColorPicker`: its parts change one color, which the app owns; a swatch
//! picks its color, a field reads any CSS form when it is submitted, a
//! slider's drag reports each color then the end once, and a channel's
//! field keeps the number typed, an eyedropper picks a color on the screen
//! where the platform has one; a disabled picker takes none of it. In a
//! right-to-left layout a horizontal slider and the area run from the
//! right: their thumbs sit from it, a drag to the left raises them and
//! Left and Right trade places, as they do in `Slider`.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::{
    ColorChannel, ColorFormat, ColorPickerEvent, ColorSpace, color_area, color_eye_dropper,
    color_field, color_picker, color_slider, color_swatch,
};
use nsh_core::{
    Color, Command, EventKind, EventPayload, MountItem, NodeId, Size,
    element::input,
    geometry::point,
    keymap::When,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless, Screen, TouchAction, TouchPointer};

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    format: ColorFormat,
    disabled: bool,
}

/// A picker of `#3b82f6` with an area, HSB's hue and the alpha on tracks
/// 200 long, the color's field, OKLCH's lightness as a number and a red
/// swatch; the color the app keeps and the ends `onChangeEnd` reported.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let changes = signal(0usize);
    let ends = signal(Vec::<String>::new());
    view()
        .child(
            color_picker()
                .value(move || Some(color.get()))
                .format(props.format)
                .disabled(props.disabled)
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(value, _) = e {
                        color.set(*value);
                        changes.update(|n| *n += 1);
                    }
                })
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(_, formatted) = e {
                        ends.update(|log| log.push(formatted.to_string()));
                    }
                })
                .child(
                    color_area()
                        .accessibility_label("Area")
                        .w(px(200.0))
                        .h(px(100.0))
                        .thumb_style(|s| s.size(px(10.0))),
                )
                .child(
                    color_slider()
                        .color_space(ColorSpace::Hsb)
                        .channel(ColorChannel::Hue)
                        .accessibility_label("Hue")
                        .w(px(200.0))
                        .h(px(20.0))
                        .justify_center()
                        .track_style(|s| s.h(px(10.0)))
                        .thumb_style(|s| s.size(px(10.0))),
                )
                .child(
                    color_slider()
                        .channel(ColorChannel::Alpha)
                        .accessibility_label("Alpha")
                        .w(px(200.0))
                        .h(px(20.0))
                        .justify_center()
                        .track_style(|s| s.h(px(10.0)))
                        .thumb_style(|s| s.size(px(10.0))),
                )
                .child(
                    color_field()
                        .accessibility_label("Color")
                        .w(px(200.0))
                        .h(px(30.0)),
                )
                .child(
                    color_field()
                        .color_space(ColorSpace::Oklch)
                        .channel(ColorChannel::Lightness)
                        .accessibility_label("Lightness")
                        .w(px(200.0))
                        .h(px(30.0)),
                )
                .child(
                    color_swatch()
                        .color(Some(rgb(0xff0000).into()))
                        .accessibility_label("Red")
                        .size(px(20.0)),
                )
                .child(
                    color_eye_dropper()
                        .accessibility_label("Pick from screen")
                        .size(px(20.0)),
                ),
        )
        .child(text(move || format!("Ends {}", ends.get().join(", "))))
        .child(text(move || {
            if changes.get() > 0 {
                "Changed"
            } else {
                "Unchanged"
            }
        }))
}

fn start(format: ColorFormat, disabled: bool) -> Headless {
    let props = HarnessProps { format, disabled };
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ends").unwrap();
    app
}

/// The harness on a headless macOS surface (Tab stops at the thumbs: the
/// area's, the hue's, the alpha's), in a right-to-left layout with `rtl`.
fn start_in(rtl: bool) -> Headless {
    let props = HarnessProps {
        format: ColorFormat::Hex,
        disabled: false,
    };
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Harness>(move || {
            props.clone()
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.rtl = rtl;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ends").unwrap();
    app
}

/// The colors `onChangeEnd` reported, in order.
fn ends(screen: &Screen) -> Vec<String> {
    screen
        .texts()
        .into_iter()
        .find_map(|t| t.strip_prefix("Ends"))
        .map(|t| {
            t.split(", ")
                .map(str::trim)
                .filter(|e| !e.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// A picker of `#3b82f6` with one part that takes the keyboard focus: the
/// area (`area`) or HSB's hue on a track 200 long, its thumb
/// `focus:opacity-50`, after a preview swatch (no `color`), which has
/// nothing to press and so is no Tab stop; the ends `onChangeEnd` reported.
#[derive(Clone, PartialEq, Props)]
struct KeysProps {
    area: bool,
}

#[component]
fn Keys(props: KeysProps) -> impl IntoElement {
    let area = props.area;
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let ends = signal(Vec::<String>::new());
    let picker = color_picker()
        .value(move || Some(color.get()))
        .on_change(move |e: &ColorPickerEvent| {
            if let ColorPickerEvent::Change(value, _) = e {
                color.set(*value);
            }
        })
        .on_change_end(move |e: &ColorPickerEvent| {
            if let ColorPickerEvent::ChangeEnd(_, formatted) = e {
                ends.update(|log| log.push(formatted.to_string()));
            }
        })
        .child(
            color_swatch()
                .accessibility_label("Current color")
                .size(px(20.0)),
        );
    let picker = if area {
        picker.child(
            color_area()
                .accessibility_label("Part")
                .w(px(200.0))
                .h(px(100.0))
                .thumb_class("focus:opacity-50")
                .thumb_style(|s| s.size(px(10.0))),
        )
    } else {
        picker.child(
            color_slider()
                .color_space(ColorSpace::Hsb)
                .channel(ColorChannel::Hue)
                .accessibility_label("Part")
                .w(px(200.0))
                .h(px(20.0))
                .justify_center()
                .track_style(|s| s.h(px(10.0)))
                .thumb_class("focus:opacity-50")
                .thumb_style(|s| s.size(px(10.0))),
        )
    };
    view()
        .child(picker)
        .child(text(move || format!("Ends {}", ends.get().join(", "))))
}

/// The ends `keys` report on the area's thumb (`area`) or the hue's, which
/// Tab gives the keyboard focus first (past the preview swatch), in a left-to-right or right-to-left
/// layout (on a headless macOS surface, where Tab stops at them).
fn ends_after_keys(area: bool, rtl: bool, keys: &[&str]) -> Vec<String> {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<Keys>(move || KeysProps {
            area,
        }))
    };
    config.environment.os = Os::MacOs;
    config.environment.rtl = rtl;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ends").unwrap();
    let thumb = app
        .screen()
        .press_target("label:Part")
        .unwrap()
        .expect("a thumb");
    let opacity = Arc::new(Mutex::new(1.0_f32));
    let into = opacity.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ViewStyle { id, style } = item
                && *id == thumb
            {
                *into.lock().unwrap() = style.opacity;
            }
        }
    });
    app.press_key("tab").unwrap();
    app.wait_until(
        "Tab gives the thumb the keyboard focus (`focus:`)",
        Duration::from_secs(5),
        move |_| *opacity.lock().unwrap() < 1.0,
    )
    .unwrap();
    for key in keys {
        app.press_key(key).unwrap();
    }
    let n = keys.len();
    app.wait_until("an end per key", Duration::from_secs(5), move |s| {
        ends(s).len() == n
    })
    .unwrap();
    ends(app.screen())
}

/// The end a drag by `by` from the thumb `selector` names reports, in a
/// left-to-right or right-to-left layout.
fn end_after_drag(rtl: bool, selector: &str, by: f32) -> String {
    let mut app = start_in(rtl);
    app.drag(selector, point(px(by), px(0.0)), DragOptions::default())
        .unwrap();
    app.wait_until("the drag's end", Duration::from_secs(5), |s| {
        ends(s).len() == 1
    })
    .unwrap();
    ends(app.screen()).remove(0)
}

#[test]
fn right_to_left_left_and_right_trade_places_on_the_area() {
    // Left raises the saturation as Right does left to right; Up keeps
    // the brightness.
    assert_eq!(
        ends_after_keys(true, true, &["left", "shift+left", "right", "up"]),
        ends_after_keys(true, false, &["right", "shift+right", "left", "up"]),
    );
    assert_ne!(
        ends_after_keys(true, true, &["left"]),
        ends_after_keys(true, true, &["right"]),
    );
}

#[test]
fn right_to_left_left_and_right_trade_places_on_a_horizontal_slider() {
    // Left raises the hue, Right lowers it; Down and Home keep theirs.
    assert_eq!(
        ends_after_keys(
            false,
            true,
            &["left", "shift+left", "right", "down", "home"]
        ),
        ends_after_keys(
            false,
            false,
            &["right", "shift+right", "left", "down", "home"]
        ),
    );
    assert_ne!(
        ends_after_keys(false, true, &["left"]),
        ends_after_keys(false, true, &["right"]),
    );
}

#[test]
fn right_to_left_a_drag_to_the_left_raises_a_slider_and_the_saturation() {
    // Past the alpha's end, to the left: fully transparent left to right,
    // the right end (opaque) right to left.
    assert_eq!(end_after_drag(true, "label:Alpha", 300.0), "#3b82f600");
    assert_eq!(
        end_after_drag(true, "label:Hue", -300.0),
        end_after_drag(false, "label:Hue", 300.0),
    );
    assert_eq!(
        end_after_drag(true, "label:Area", 300.0),
        end_after_drag(false, "label:Area", -300.0),
    );
}

#[test]
fn right_to_left_the_thumbs_sit_from_the_right() {
    let mut app = start_in(false);
    let lefts = Arc::new(Mutex::new(Vec::<(NodeId, f32)>::new()));
    let thumbs: Vec<NodeId> = ["label:Area", "label:Hue"]
        .into_iter()
        .map(|selector| {
            app.screen()
                .press_target(selector)
                .unwrap()
                .expect("a thumb")
        })
        .collect();
    let into = lefts.clone();
    let watched = thumbs.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Frame { id, frame } = item
                && watched.contains(id)
            {
                into.lock().unwrap().push((*id, frame.origin.x.0));
            }
        }
    });
    let left_of = |thumb: NodeId| {
        lefts
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(id, _)| *id == thumb)
            .map(|(_, x)| *x)
    };
    // #3b82f6: 76% saturation, a hue of 217.2° (60% of 360), along 200.
    app.set_environment("rtl", |env| env.rtl = true).unwrap();
    app.settle();
    let area = left_of(thumbs[0]).expect("the area's thumb moved");
    let hue = left_of(thumbs[1]).expect("the hue's thumb moved");
    assert!((area - 48.0).abs() < 1.0, "{area}");
    assert!((hue - 79.3).abs() < 1.0, "{hue}");
    app.set_environment("ltr", |env| env.rtl = false).unwrap();
    app.settle();
    let area = left_of(thumbs[0]).unwrap();
    let hue = left_of(thumbs[1]).unwrap();
    assert!((area - 152.0).abs() < 1.0, "{area}");
    assert!((hue - 120.7).abs() < 1.0, "{hue}");
}

#[test]
fn a_swatch_and_a_typed_color_change_the_color_the_app_keeps() {
    let mut app = start(ColorFormat::Hex, false);
    assert_eq!(app.screen().count("role:adjustable").unwrap(), 3);
    app.press("label:Red").unwrap();
    app.wait_for("text:Ends #ff0000").unwrap();
    assert!(app.shows("Changed"));
    // Any CSS form, read when the field is submitted.
    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "rgb(0 128 255)").unwrap();
    app.submit("label:Color").unwrap();
    app.wait_for("text:Ends #ff0000, #0080ff").unwrap();
}

#[test]
fn a_slider_drag_reports_the_color_then_its_end_once() {
    let mut app = start(ColorFormat::Hex, false);
    // Past the alpha's start: fully transparent.
    app.drag(
        "label:Alpha",
        point(px(-300.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.wait_for("text:Ends #3b82f600").unwrap();
}

#[test]
fn a_channel_typed_is_kept_in_its_space() {
    let mut app = start(ColorFormat::Oklch, false);
    app.clear("label:Lightness").unwrap();
    app.type_text("label:Lightness", "70").unwrap();
    app.submit("label:Lightness").unwrap();
    app.wait_for("text:Ends oklch(70% 0.188 259.8)").unwrap();
}

#[test]
fn color_field_ignores_non_finite_channel_input_and_parses_uppercase_hsb() {
    let mut app = start(ColorFormat::Hex, false);

    // Typing non-finite floats into a channel field must not emit a change or
    // corrupt the picker color.
    for bad in ["NaN", "inf", "-inf", "infinity"] {
        app.clear("label:Lightness").unwrap();
        app.type_text("label:Lightness", bad).unwrap();
        app.settle();
        assert!(app.shows("Unchanged"), "{bad}");
    }
    app.submit("label:Lightness").unwrap();
    app.wait_for("text:Ends #3b82f6").unwrap();
    assert!(app.shows("Unchanged"));

    // Submitting a non-finite hsb() color leaves the picker unchanged.
    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "hsb(NaN 50% 50%)").unwrap();
    app.submit("label:Color").unwrap();
    app.wait_for("text:Ends #3b82f6, #3b82f6").unwrap();
    assert!(app.shows("Unchanged"));

    // Submitting uppercase HSB(...) parses and updates the color cleanly.
    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "HSB(120 100% 100%)").unwrap();
    app.submit("label:Color").unwrap();
    app.wait_for("text:Ends #3b82f6, #3b82f6, #00ff00").unwrap();
    assert_eq!(ends(app.screen()), vec!["#3b82f6", "#3b82f6", "#00ff00"]);
    assert!(app.shows("Changed"));
}

#[test]
fn a_disabled_picker_takes_no_changes() {
    let mut app = start(ColorFormat::Hex, true);
    // Its parts say so to screen readers, as the picker's own state.
    for part in [
        "label:Area",
        "label:Hue",
        "label:Alpha",
        "label:Color",
        "label:Red",
    ] {
        let state = app.screen().accessibility_state(part).unwrap();
        assert!(state.disabled, "{part}");
    }
    assert_eq!(app.screen().press_target("label:Red").unwrap(), None);
    assert!(app.press("label:Red").is_err());
    app.drag(
        "label:Alpha",
        point(px(-300.0), px(0.0)),
        DragOptions::default(),
    )
    .unwrap();
    app.settle();
    assert!(app.shows("Unchanged"));
}

#[test]
fn an_eyedropper_picks_a_color_on_the_screen_where_the_platform_has_one() {
    let mut app = start(ColorFormat::Hex, false);
    // No eyedropper on this platform: disabled.
    assert!(!app.screen().enabled("label:Pick from screen").unwrap());
    app.on_screen_color(Some(rgb(0x22c55e).into())).unwrap();
    assert!(app.screen().enabled("label:Pick from screen").unwrap());
    app.press("label:Pick from screen").unwrap();
    app.wait_for("text:Ends #22c55e").unwrap();
    // Cancelled: nothing changes.
    app.on_screen_color(None).unwrap();
    app.press("label:Pick from screen").unwrap();
    app.settle();
    assert!(app.shows("Ends #22c55e"));
    assert!(!app.shows("#22c55e, "));
}

/// A picker whose app sets the colors back late, as their text: they
/// wait until `catch-up` is pressed, as events reach a JS app after the
/// user's next keys may have.
#[component]
fn Late() -> impl IntoElement {
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let queued = stored(Vec::<String>::new());
    let ends = signal(Vec::<String>::new());
    view()
        .child(
            color_picker()
                .value(move || Some(color.get()))
                .format(ColorFormat::Oklch)
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(_, formatted) = e {
                        queued.with(|queued| queued.push(formatted.to_string()));
                    }
                })
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(_, formatted) = e {
                        ends.update(|log| log.push(formatted.to_string()));
                    }
                })
                .child(
                    color_field()
                        .color_space(ColorSpace::Oklch)
                        .channel(ColorChannel::Lightness)
                        .accessibility_label("Lightness")
                        .w(px(200.0))
                        .h(px(30.0)),
                ),
        )
        .child(view().test_id("catch-up").size(px(20.0)).on_press(move || {
            for formatted in queued.replace(Vec::new()) {
                color.set(formatted.parse().unwrap());
            }
        }))
        .child(text(move || format!("Ends {}", ends.get().join(", "))))
}

#[test]
fn colors_the_app_sets_back_late_keep_the_channels_set_since() {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Late>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Ends").unwrap();
    app.clear("label:Lightness").unwrap();
    app.type_text("label:Lightness", "7").unwrap();
    app.type_text("label:Lightness", "0").unwrap();
    // 7% then 70%, set back after both.
    app.press("id:catch-up").unwrap();
    app.submit("label:Lightness").unwrap();
    app.wait_for("text:Ends oklch(70% 0.188 259.8)").unwrap();
}

/// A picker's field the app describes by its help line.
#[component]
fn DescribedColorField() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            color_picker().child(
                color_field()
                    .accessibility_label("Color")
                    .accessibility_described_by(help)
                    .w(px(200.0))
                    .h(px(30.0)),
            ),
        )
        .child(text("Hex, RGB or HSL.").element_ref(&help))
}

#[test]
fn a_fields_help_line_is_read_on_the_field() {
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DescribedColorField>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.first_render().unwrap();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("label:Color"),
        Ok(Some(screen.id("text:Hex, RGB or HSL.").unwrap()))
    );
    assert_eq!(
        screen.accessibility_description("label:Color"),
        Ok(Some("Hex, RGB or HSL.".to_owned()))
    );
}

#[derive(Clone, PartialEq, Props)]
struct DisabledPartsProps {
    disabled: bool,
}

/// A picker whose `disabled` flag toggles on a press, with `disabled:` classes
/// on its area panel, slider track, preset swatch and preview swatch, beside a
/// standalone swatch outside any picker.
#[component]
fn DisabledParts(props: DisabledPartsProps) -> impl IntoElement {
    let disabled = signal(props.disabled);
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let swatch_presses = signal(0usize);
    let standalone_presses = signal(0usize);
    view()
        .child(
            color_picker()
                .value(move || Some(color.get()))
                .disabled(move || disabled.get())
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(value, _) = e {
                        color.set(*value);
                    }
                })
                .child(
                    color_area()
                        .test_id("area")
                        .accessibility_label("Area")
                        .w(px(200.0))
                        .h(px(100.0))
                        .panel_class("disabled:opacity-50")
                        .thumb_style(|s| s.size(px(10.0))),
                )
                .child(
                    color_slider()
                        .test_id("hue")
                        .color_space(ColorSpace::Hsb)
                        .channel(ColorChannel::Hue)
                        .accessibility_label("Hue")
                        .w(px(200.0))
                        .h(px(20.0))
                        .justify_center()
                        .track_class("disabled:opacity-50")
                        .track_style(|s| s.h(px(10.0)))
                        .thumb_style(|s| s.size(px(10.0))),
                )
                .child(
                    color_swatch()
                        .test_id("preview")
                        .accessibility_label("Preview")
                        .app_class("disabled:opacity-50")
                        .size(px(20.0)),
                )
                .child(
                    color_swatch()
                        .test_id("swatch")
                        .color(Some(rgb(0xff0000).into()))
                        .accessibility_label("Red")
                        .app_class("disabled:opacity-50")
                        .size(px(20.0))
                        .on_press(move |_: &Hsla| swatch_presses.update(|n| *n += 1)),
                ),
        )
        .child(
            color_swatch()
                .test_id("standalone")
                .color(Some(rgb(0x00ff00).into()))
                .accessibility_label("Green")
                .app_class("disabled:opacity-50")
                .size(px(20.0))
                .on_press(move |_: &Hsla| standalone_presses.update(|n| *n += 1)),
        )
        .child(
            view()
                .test_id("toggle")
                .size(px(20.0))
                .on_press(move || disabled.update(|d| *d = !*d)),
        )
        .child(text(move || format!("Disabled {}", disabled.get())))
        .child(text(move || format!("Swatch {}", swatch_presses.get())))
        .child(text(move || {
            format!("Standalone {}", standalone_presses.get())
        }))
}

fn start_disabled_parts(disabled: bool) -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root_with::<DisabledParts>(
            move || DisabledPartsProps { disabled },
        ))
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for(&format!("text:Disabled {disabled}")).unwrap();
    app
}

/// The sole direct child of `parent` other than `other` (an area's panel or a
/// slider's track beside its thumb).
fn child_beside(screen: &Screen, parent: NodeId, other: NodeId) -> NodeId {
    let mut children = screen
        .layout_nodes()
        .into_iter()
        .filter(|n| n.parent == parent && n.id != other);
    let child = children.next().expect("a child beside the thumb");
    assert!(
        children.next().is_none(),
        "expected one child beside the thumb"
    );
    child.id
}

fn assert_own_opacity(screen: &Screen, selector: &str, expected: f32) {
    let opacity = screen
        .view_style(selector)
        .unwrap()
        .expect("view style")
        .opacity;
    assert!(
        (opacity - expected).abs() < 0.01,
        "{selector}: opacity {opacity} != {expected}"
    );
}

#[test]
fn a_disabled_picker_propagates_disabled_to_swatch_panel_and_track() {
    let mut app = start_disabled_parts(true);
    let screen = app.screen();
    let panel = child_beside(
        screen,
        screen.id("id:area").unwrap(),
        screen.id("label:Area").unwrap(),
    );
    let track = child_beside(
        screen,
        screen.id("id:hue").unwrap(),
        screen.id("label:Hue").unwrap(),
    );

    assert_own_opacity(screen, &format!("view:{panel}"), 0.5);
    assert_own_opacity(screen, &format!("view:{track}"), 0.5);
    assert_own_opacity(screen, "id:swatch", 0.5);
    assert_own_opacity(screen, "id:preview", 0.5);
    assert!(screen.accessibility_state("id:swatch").unwrap().disabled);
    assert!(screen.accessibility_state("id:preview").unwrap().disabled);
    assert_eq!(screen.press_target("id:swatch").unwrap(), None);

    // A disabled picker's swatch blocks presses and does not emit `onPress`.
    assert!(app.press("id:swatch").is_err());
    app.settle();
    assert!(app.shows("Swatch 0"));

    // A standalone swatch outside any picker remains enabled and pressable.
    let screen = app.screen();
    assert_own_opacity(screen, "id:standalone", 1.0);
    assert!(
        !screen
            .accessibility_state("id:standalone")
            .unwrap()
            .disabled
    );
    app.press("id:standalone").unwrap();
    app.wait_for("text:Standalone 1").unwrap();
}

#[test]
fn toggling_picker_disabled_updates_swatch_panel_and_track() {
    let mut app = start_disabled_parts(false);
    let panel = child_beside(
        app.screen(),
        app.screen().id("id:area").unwrap(),
        app.screen().id("label:Area").unwrap(),
    );
    let track = child_beside(
        app.screen(),
        app.screen().id("id:hue").unwrap(),
        app.screen().id("label:Hue").unwrap(),
    );
    let panel_sel = format!("view:{panel}");
    let track_sel = format!("view:{track}");

    // Initially enabled: no `disabled:` styles and swatch emits `onPress`.
    assert_own_opacity(app.screen(), &panel_sel, 1.0);
    assert_own_opacity(app.screen(), &track_sel, 1.0);
    assert_own_opacity(app.screen(), "id:swatch", 1.0);
    assert_own_opacity(app.screen(), "id:preview", 1.0);
    assert!(
        !app.screen()
            .accessibility_state("id:swatch")
            .unwrap()
            .disabled
    );
    assert!(
        !app.screen()
            .accessibility_state("id:preview")
            .unwrap()
            .disabled
    );
    app.press("id:swatch").unwrap();
    app.wait_for("text:Swatch 1").unwrap();

    // Toggling the picker disabled updates styles, accessibility state and presses.
    app.press("id:toggle").unwrap();
    app.wait_for("text:Disabled true").unwrap();
    app.settle();
    assert_own_opacity(app.screen(), &panel_sel, 0.5);
    assert_own_opacity(app.screen(), &track_sel, 0.5);
    assert_own_opacity(app.screen(), "id:swatch", 0.5);
    assert_own_opacity(app.screen(), "id:preview", 0.5);
    let swatch_state = app.screen().accessibility_state("id:swatch").unwrap();
    assert!(swatch_state.disabled);
    assert!(swatch_state.selected);
    assert!(
        app.screen()
            .accessibility_state("id:preview")
            .unwrap()
            .disabled
    );
    assert_eq!(app.screen().press_target("id:swatch").unwrap(), None);
    assert!(app.press("id:swatch").is_err());
    app.settle();
    assert!(app.shows("Swatch 1"));

    // Standalone swatch is unaffected while the picker is disabled.
    assert_own_opacity(app.screen(), "id:standalone", 1.0);
    app.press("id:standalone").unwrap();
    app.wait_for("text:Standalone 1").unwrap();

    // Toggling the picker back to enabled restores all parts.
    app.press("id:toggle").unwrap();
    app.wait_for("text:Disabled false").unwrap();
    app.settle();
    assert_own_opacity(app.screen(), &panel_sel, 1.0);
    assert_own_opacity(app.screen(), &track_sel, 1.0);
    assert_own_opacity(app.screen(), "id:swatch", 1.0);
    assert_own_opacity(app.screen(), "id:preview", 1.0);
    assert!(
        !app.screen()
            .accessibility_state("id:swatch")
            .unwrap()
            .disabled
    );
    assert!(
        !app.screen()
            .accessibility_state("id:preview")
            .unwrap()
            .disabled
    );
    assert!(app.screen().press_target("id:swatch").unwrap().is_some());
    app.press("id:swatch").unwrap();
    app.wait_for("text:Swatch 2").unwrap();
}

/// A picker with whole-color and channel `ColorField`s whose field-level and
/// picker-level `disabled` flags toggle without stealing focus, plus an
/// external input to move focus away.
#[component]
fn ToggleDisabledFields() -> impl IntoElement {
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let picker_disabled = signal(false);
    let field_disabled = signal(false);
    let changes = signal(0usize);
    let ends = signal(Vec::<String>::new());
    view()
        .child(
            color_picker()
                .value(move || Some(color.get()))
                .format(ColorFormat::Hex)
                .disabled(move || picker_disabled.get())
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(value, _) = e {
                        color.set(*value);
                        changes.update(|n| *n += 1);
                    }
                })
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(_, formatted) = e {
                        ends.update(|log| log.push(formatted.to_string()));
                    }
                })
                .child(
                    color_field()
                        .accessibility_label("Color")
                        .disabled(move || field_disabled.get())
                        .w(px(200.0))
                        .h(px(30.0)),
                )
                .child(
                    color_field()
                        .color_space(ColorSpace::Rgb)
                        .channel(ColorChannel::Red)
                        .accessibility_label("Red")
                        .disabled(move || field_disabled.get())
                        .w(px(200.0))
                        .h(px(30.0)),
                ),
        )
        .child(input().label("Other").w(px(200.0)).h(px(30.0)))
        .child(
            view()
                .test_id("toggle-field")
                .focusable(false)
                .size(px(20.0))
                .on_press(move || field_disabled.update(|d| *d = !*d)),
        )
        .child(
            view()
                .test_id("toggle-picker")
                .focusable(false)
                .size(px(20.0))
                .on_press(move || picker_disabled.update(|d| *d = !*d)),
        )
        .child(text(move || {
            format!("Hex #{:06x}", Color::from(color.get()).0 >> 8)
        }))
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Ends {}", ends.get().join(", "))))
        .child(text(move || {
            format!("FieldDisabled {}", field_disabled.get())
        }))
        .child(text(move || {
            format!("PickerDisabled {}", picker_disabled.get())
        }))
}

fn start_toggle_disabled_fields() -> Headless {
    let config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ToggleDisabledFields>())
    };
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:Hex #3b82f6").unwrap();
    app
}

#[test]
fn disabling_color_field_or_picker_discards_draft_and_blocks_commit() {
    let mut app = start_toggle_disabled_fields();

    // Type an uncommitted hex draft, then disable `ColorField` before blur.
    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "#00ff00").unwrap();
    assert_eq!(
        app.screen().input_text("label:Color").unwrap(),
        Some("#00ff00")
    );
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    app.press("id:toggle-field").unwrap();
    app.wait_for("text:FieldDisabled true").unwrap();
    app.settle();

    // Moving focus away and delivering blur/submit/change while disabled must
    // neither mutate the color nor emit `Change`/`ChangeEnd`, and the displayed
    // text must revert to the real color.
    app.type_text("label:Other", "x").unwrap();
    let color_id = app.screen().id("label:Color").unwrap();
    app.engine()
        .control()
        .dispatch_event(color_id, EventKind::Blur, EventPayload::None);
    app.engine().control().dispatch_event(
        color_id,
        EventKind::SubmitEditing,
        EventPayload::Text {
            text: "#00ff00".into(),
            count: 10,
        },
    );
    app.engine().control().dispatch_event(
        color_id,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "#00ff00".into(),
            count: 11,
        },
    );
    app.engine().control().dispatch_event(
        color_id,
        EventKind::SubmitEditing,
        EventPayload::Text {
            text: "#00ff00".into(),
            count: 11,
        },
    );
    app.settle();
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());
    assert_eq!(
        app.screen().input_text("label:Color").unwrap(),
        Some("#3b82f6")
    );

    // Re-enabling must not resurrect the discarded draft.
    app.press("id:toggle-field").unwrap();
    app.wait_for("text:FieldDisabled false").unwrap();
    app.settle();
    assert_eq!(
        app.screen().input_text("label:Color").unwrap(),
        Some("#3b82f6")
    );
    app.submit("label:Color").unwrap();
    app.settle();
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    // Disabling the parent `ColorPicker` while editing immediately discards
    // the draft and blocks later blur/submit/change commits.
    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "#ff00ff").unwrap();
    assert_eq!(
        app.screen().input_text("label:Color").unwrap(),
        Some("#ff00ff")
    );
    app.press("id:toggle-picker").unwrap();
    app.wait_for("text:PickerDisabled true").unwrap();
    app.settle();
    assert_eq!(
        app.screen().input_text("label:Color").unwrap(),
        Some("#3b82f6")
    );
    app.type_text("label:Other", "y").unwrap();
    app.engine().control().dispatch_event(
        color_id,
        EventKind::SubmitEditing,
        EventPayload::Text {
            text: "#ff00ff".into(),
            count: 20,
        },
    );
    app.settle();
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());
    assert_eq!(
        app.screen().input_text("label:Color").unwrap(),
        Some("#3b82f6")
    );

    // Regression guard: re-enabled `ColorField` still commits on Enter and blur.
    app.press("id:toggle-picker").unwrap();
    app.wait_for("text:PickerDisabled false").unwrap();
    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "#00ff00").unwrap();
    app.submit("label:Color").unwrap();
    app.wait_for("text:Hex #00ff00").unwrap();
    assert!(app.shows("Changes 1"));
    assert_eq!(ends(app.screen()), vec!["#00ff00"]);

    app.clear("label:Color").unwrap();
    app.type_text("label:Color", "#112233").unwrap();
    app.type_text("label:Other", "z").unwrap();
    app.wait_for("text:Hex #112233").unwrap();
    assert!(app.shows("Changes 2"));
    assert_eq!(ends(app.screen()), vec!["#00ff00", "#112233"]);
}

#[test]
fn disabled_channel_color_field_ignores_edits_and_commits() {
    let mut app = start_toggle_disabled_fields();
    assert_eq!(app.screen().input_text("label:Red").unwrap(), Some("59"));

    // Create an uncommitted empty draft in the channel field, then disable it.
    app.clear("label:Red").unwrap();
    assert_eq!(app.screen().input_text("label:Red").unwrap(), Some(""));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    app.press("id:toggle-field").unwrap();
    app.wait_for("text:FieldDisabled true").unwrap();
    app.settle();

    // Blur, submit and change events while disabled must not mutate the color
    // or emit `Change`/`ChangeEnd`, and the displayed value reverts to `59`.
    app.type_text("label:Other", "x").unwrap();
    let red_id = app.screen().id("label:Red").unwrap();
    app.engine().control().dispatch_event(
        red_id,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "200".into(),
            count: 10,
        },
    );
    app.engine().control().dispatch_event(
        red_id,
        EventKind::SubmitEditing,
        EventPayload::Text {
            text: "200".into(),
            count: 10,
        },
    );
    app.engine()
        .control()
        .dispatch_event(red_id, EventKind::Blur, EventPayload::None);
    app.settle();
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());
    assert_eq!(app.screen().input_text("label:Red").unwrap(), Some("59"));

    // Parent `ColorPicker.disabled = true` also blocks channel edits/commits.
    app.press("id:toggle-field").unwrap();
    app.wait_for("text:FieldDisabled false").unwrap();
    app.press("id:toggle-picker").unwrap();
    app.wait_for("text:PickerDisabled true").unwrap();
    app.settle();
    app.engine().control().dispatch_event(
        red_id,
        EventKind::ChangeText,
        EventPayload::Text {
            text: "255".into(),
            count: 20,
        },
    );
    app.engine()
        .control()
        .dispatch_event(red_id, EventKind::Blur, EventPayload::None);
    app.settle();
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    // Regression guard: enabled channel field still edits and commits normally.
    app.press("id:toggle-picker").unwrap();
    app.wait_for("text:PickerDisabled false").unwrap();
    app.clear("label:Red").unwrap();
    app.type_text("label:Red", "255").unwrap();
    app.submit("label:Red").unwrap();
    app.wait_for("text:Hex #ff82f6").unwrap();
    assert_eq!(ends(app.screen()), vec!["#ff82f6"]);
}

#[test]
fn disabling_channel_color_field_mid_edit_ends_the_change() {
    let mut app = start_toggle_disabled_fields();
    assert_eq!(app.screen().input_text("label:Red").unwrap(), Some("59"));

    // A channel field applies each typed number live as `Change`.
    app.clear("label:Red").unwrap();
    app.type_text("label:Red", "200").unwrap();
    app.wait_for("text:Hex #c882f6").unwrap();
    assert!(!app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    // Disabling mid-edit closes the published change with one `ChangeEnd`.
    app.press("id:toggle-field").unwrap();
    app.wait_for("text:FieldDisabled true").unwrap();
    app.settle();
    assert_eq!(ends(app.screen()), vec!["#c882f6"]);
    let changes = changes_text(app.screen());

    // Nothing more after the field is disabled.
    let red_id = app.screen().id("label:Red").unwrap();
    app.engine().control().dispatch_event(
        red_id,
        EventKind::SubmitEditing,
        EventPayload::Text {
            text: "10".into(),
            count: 30,
        },
    );
    app.engine()
        .control()
        .dispatch_event(red_id, EventKind::Blur, EventPayload::None);
    app.settle();
    assert!(app.shows("Hex #c882f6"));
    assert_eq!(ends(app.screen()), vec!["#c882f6"]);
    assert_eq!(changes_text(app.screen()), changes);
}

fn changes_text(screen: &Screen) -> String {
    screen
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Changes "))
        .unwrap_or_default()
        .to_owned()
}

/// A picker with `ColorArea` and `ColorSlider` whose part-level (`f8`) and
/// picker-level (`f9`) `disabled` flags toggle without moving focus, plus
/// outer key listeners to verify keymap unbinding when disabled.
#[component]
fn ToggleDisabledControls() -> impl IntoElement {
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let picker_disabled = signal(false);
    let part_disabled = signal(false);
    let changes = signal(0usize);
    let ends = signal(Vec::<String>::new());
    let outer_keys = signal(Vec::<String>::new());
    on_key("f8", move |_| part_disabled.update(|d| *d = !*d));
    on_key("f9", move |_| picker_disabled.update(|d| *d = !*d));
    for key in ["right", "left", "up", "down", "home", "end"] {
        let name = key.to_owned();
        on_key_with(
            key,
            KeyOptions {
                when: When::Always,
                ..Default::default()
            },
            move |_| outer_keys.update(|keys| keys.push(name.clone())),
        );
    }
    view()
        .child(
            color_picker()
                .value(move || Some(color.get()))
                .format(ColorFormat::Hex)
                .disabled(move || picker_disabled.get())
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(value, _) = e {
                        color.set(*value);
                        changes.update(|n| *n += 1);
                    }
                })
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(_, formatted) = e {
                        ends.update(|log| log.push(formatted.to_string()));
                    }
                })
                .child(
                    color_area()
                        .test_id("area")
                        .accessibility_label("Area")
                        .disabled(move || part_disabled.get())
                        .w(px(200.0))
                        .h(px(100.0))
                        .thumb_style(|s| s.size(px(10.0))),
                )
                .child(
                    color_slider()
                        .test_id("hue")
                        .color_space(ColorSpace::Hsb)
                        .channel(ColorChannel::Hue)
                        .accessibility_label("Hue")
                        .disabled(move || part_disabled.get())
                        .w(px(200.0))
                        .h(px(20.0))
                        .justify_center()
                        .track_style(|s| s.h(px(10.0)))
                        .thumb_style(|s| s.size(px(10.0))),
                ),
        )
        .child(text(move || {
            format!("Hex #{:06x}", Color::from(color.get()).0 >> 8)
        }))
        .child(text(move || format!("Changes {}", changes.get())))
        .child(text(move || format!("Ends {}", ends.get().join(", "))))
        .child(text(move || {
            format!("PartDisabled {}", part_disabled.get())
        }))
        .child(text(move || {
            format!("PickerDisabled {}", picker_disabled.get())
        }))
        .child(text(move || {
            format!("OuterKeys [{}]", outer_keys.get().join(", "))
        }))
}

fn start_toggle_disabled_controls(idiom: Idiom) -> Headless {
    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<ToggleDisabledControls>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = idiom;
    let mut app = Headless::start(config).expect("the engine starts");
    app.wait_for("text:OuterKeys []").unwrap();
    app
}

fn hex_text(screen: &Screen) -> String {
    screen
        .texts()
        .into_iter()
        .find(|t| t.starts_with("Hex "))
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn disabling_color_area_or_slider_mid_drag_ends_change_and_blocks_further_moves() {
    // 1. ColorArea: disabling mid-drag closes the published Change with one
    //    ChangeEnd and ignores subsequent moves and release.
    let mut app = start_toggle_disabled_controls(Idiom::Desktop);
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "id:area".into(),
                position: Some(point(px(20.0), px(20.0))),
            },
            TouchAction::Move {
                position: point(px(60.0), px(40.0)),
            },
        ],
    )])
    .unwrap();
    app.settle();
    assert!(!app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    // Disable ColorArea while finger is down -> emits one ChangeEnd immediately.
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled true").unwrap();
    app.settle();
    let frozen_hex = hex_text(app.screen());
    let frozen_changes = changes_text(app.screen());
    assert_eq!(ends(app.screen()).len(), 1);

    // Further moves and release on the active touch must not change color or
    // emit additional Change/ChangeEnd events.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(180.0), px(90.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.settle();
    assert_eq!(hex_text(app.screen()), frozen_hex);
    assert_eq!(changes_text(app.screen()), frozen_changes);
    assert_eq!(ends(app.screen()).len(), 1);

    // Re-enable ColorArea -> normal drag works again.
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled false").unwrap();
    app.drag("id:area", point(px(50.0), px(20.0)), DragOptions::default())
        .unwrap();
    app.wait_until("area re-enabled drag", Duration::from_secs(5), |s| {
        ends(s).len() == 2
    })
    .unwrap();

    // 2. ColorSlider thumb press without moving: disabling must drop the drag
    //    silently (zero ChangeEnd because no Change was published).
    let mut app = start_toggle_disabled_controls(Idiom::Desktop);
    app.touch(&[TouchPointer::new(
        1,
        vec![TouchAction::Down {
            target: "label:Hue".into(),
            position: Some(point(px(5.0), px(5.0))),
        }],
    )])
    .unwrap();
    app.settle();
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    app.press_key("f9").unwrap();
    app.wait_for("text:PickerDisabled true").unwrap();
    app.settle();
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    // Subsequent moves and release while picker is disabled do nothing.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(80.0), px(5.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.settle();
    assert!(app.shows("Hex #3b82f6"));
    assert!(app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    // 3. ColorSlider active drag (after publishing Change): disabling parent
    //    ColorPicker closes the edit with one ChangeEnd and blocks further moves.
    app.press_key("f9").unwrap();
    app.wait_for("text:PickerDisabled false").unwrap();
    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Down {
                target: "id:hue".into(),
                position: Some(point(px(20.0), px(10.0))),
            },
            TouchAction::Move {
                position: point(px(60.0), px(10.0)),
            },
        ],
    )])
    .unwrap();
    app.settle();
    assert!(!app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    app.press_key("f9").unwrap();
    app.wait_for("text:PickerDisabled true").unwrap();
    app.settle();
    let frozen_hex = hex_text(app.screen());
    let frozen_changes = changes_text(app.screen());
    assert_eq!(ends(app.screen()).len(), 1);

    app.touch(&[TouchPointer::new(
        2,
        vec![
            TouchAction::Move {
                position: point(px(190.0), px(10.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.settle();
    assert_eq!(hex_text(app.screen()), frozen_hex);
    assert_eq!(changes_text(app.screen()), frozen_changes);
    assert_eq!(ends(app.screen()).len(), 1);
}

#[test]
fn disabling_color_area_or_slider_drops_focus_and_unbinds_keys() {
    let mut app = start_toggle_disabled_controls(Idiom::Desktop);
    let area_thumb = app.screen().id("label:Area").unwrap();
    let hue_thumb = app.screen().id("label:Hue").unwrap();

    // Focus ColorArea thumb via Tab -> arrow keys mutate color and are consumed.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_until("area key change", Duration::from_secs(5), |s| {
        ends(s).len() == 1
    })
    .unwrap();
    assert!(app.shows("OuterKeys []"));

    // Disable ColorArea while focused -> blurs thumb and unbinds area keys.
    app.clear_commands();
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled true").unwrap();
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == area_thumb && *cmd == Command::Blur),
        "disabling ColorArea must blur its focused thumb"
    );

    let frozen_hex = hex_text(app.screen());
    for key in ["right", "left", "up", "down"] {
        app.press_key(key).unwrap();
    }
    app.wait_for("text:OuterKeys [right, left, up, down]")
        .unwrap();
    assert_eq!(hex_text(app.screen()), frozen_hex);
    assert_eq!(ends(app.screen()).len(), 1);

    // Stray native Focus while disabled must immediately blur without binding keys.
    app.clear_commands();
    app.engine()
        .control()
        .dispatch_event(area_thumb, EventKind::Focus, EventPayload::None);
    app.engine()
        .control()
        .dispatch_event(hue_thumb, EventKind::Focus, EventPayload::None);
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == area_thumb && *cmd == Command::Blur),
        "stray Focus on disabled ColorArea thumb must blur"
    );
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == hue_thumb && *cmd == Command::Blur),
        "stray Focus on disabled ColorSlider thumb must blur"
    );
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right, left, up, down, right]")
        .unwrap();
    assert_eq!(hex_text(app.screen()), frozen_hex);

    // Re-enable -> focus stays cleared until Tab focuses Hue slider, then
    // disabling parent ColorPicker blurs Hue thumb and unbinds slider keys.
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled false").unwrap();
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right, left, up, down, right, right]")
        .unwrap();

    // Tab to Area, then Tab to Hue.
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("home").unwrap();
    app.wait_until("hue key change", Duration::from_secs(5), |s| {
        ends(s).len() == 2
    })
    .unwrap();

    app.clear_commands();
    app.press_key("f9").unwrap();
    app.wait_for("text:PickerDisabled true").unwrap();
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == hue_thumb && *cmd == Command::Blur),
        "disabling ColorPicker must blur focused ColorSlider thumb"
    );
    let frozen_hex = hex_text(app.screen());
    app.press_key("end").unwrap();
    app.wait_for("text:OuterKeys [right, left, up, down, right, right, end]")
        .unwrap();
    assert_eq!(hex_text(app.screen()), frozen_hex);
    assert_eq!(ends(app.screen()).len(), 2);
}

#[test]
fn terminal_color_area_and_slider_cancel_drag_and_drop_focus_when_disabled() {
    let mut app = start_toggle_disabled_controls(Idiom::Terminal);
    let area = app.screen().id("label:Area").unwrap();
    let hue = app.screen().id("label:Hue").unwrap();

    // Mid-drag disable on terminal ColorArea closes Change with one ChangeEnd
    // and ignores further moves/release.
    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Down {
                target: "label:Area".into(),
                position: Some(point(px(2.0), px(2.0))),
            },
            TouchAction::Move {
                position: point(px(40.0), px(20.0)),
            },
        ],
    )])
    .unwrap();
    app.settle();
    assert!(!app.shows("Changes 0"));
    assert!(ends(app.screen()).is_empty());

    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled true").unwrap();
    app.settle();
    let frozen_hex = hex_text(app.screen());
    let frozen_changes = changes_text(app.screen());
    assert_eq!(ends(app.screen()).len(), 1);

    app.touch(&[TouchPointer::new(
        1,
        vec![
            TouchAction::Move {
                position: point(px(160.0), px(80.0)),
            },
            TouchAction::Up,
        ],
    )])
    .unwrap();
    app.settle();
    assert_eq!(hex_text(app.screen()), frozen_hex);
    assert_eq!(changes_text(app.screen()), frozen_changes);
    assert_eq!(ends(app.screen()).len(), 1);

    // Re-enable, focus terminal ColorArea and ColorSlider, then disable ->
    // blurs and unbinds keys in terminal mode too.
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled false").unwrap();

    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    app.wait_until("terminal area key", Duration::from_secs(5), |s| {
        ends(s).len() == 2
    })
    .unwrap();
    app.clear_commands();
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled true").unwrap();
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == area && *cmd == Command::Blur),
        "disabling terminal ColorArea must blur it"
    );
    app.press_key("right").unwrap();
    app.wait_for("text:OuterKeys [right]").unwrap();

    // Re-enable, focus terminal ColorSlider, disable parent picker -> blurs and unbinds.
    app.press_key("f8").unwrap();
    app.wait_for("text:PartDisabled false").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("tab").unwrap();
    app.press_key("home").unwrap();
    app.wait_until("terminal hue key", Duration::from_secs(5), |s| {
        ends(s).len() == 3
    })
    .unwrap();
    app.clear_commands();
    app.press_key("f9").unwrap();
    app.wait_for("text:PickerDisabled true").unwrap();
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == hue && *cmd == Command::Blur),
        "disabling ColorPicker must blur focused terminal ColorSlider"
    );
    app.press_key("end").unwrap();
    app.wait_for("text:OuterKeys [right, end]").unwrap();
    assert_eq!(ends(app.screen()).len(), 3);
}

#[component]
fn StackedBorderedSwatches() -> impl IntoElement {
    const IDS: [&str; 6] = [
        "swatch-0", "swatch-1", "swatch-2", "swatch-3", "swatch-4", "swatch-5",
    ];
    let mut col = view().pl(px(10.2)).pt(px(10.0)).gap_3();
    for (i, id) in IDS.into_iter().enumerate() {
        let swatch = color_swatch()
            .test_id(id)
            .color(Some(rgb(0x268bd2).into()))
            .size(px(26.0))
            .rounded(px([13.0, 4.0, 0.0][i % 3]))
            .border_1()
            .border_color(rgb(0x93a1a1));
        let swatch = if i % 2 == 0 {
            swatch.checkerboard_color(Some(rgb(0xcccccc).into()))
        } else {
            swatch
        };
        col = col.child(swatch);
    }
    col
}

#[test]
fn bordered_swatches_at_fractional_pixel_ratio_fill_flush_to_the_snapped_border() {
    for ratio in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        let mut config = EngineConfig {
            viewport: Size::new(px(400.0), px(844.0)),
            ..EngineConfig::new(nsh_testing::windowed_root::<StackedBorderedSwatches>())
        };
        config.environment.pixel_ratio = ratio;
        let mut app = Headless::start(config).expect("the engine starts");
        app.wait_for("id:swatch-5").unwrap();
        app.settle();

        let screen = app.screen();
        let nodes = screen.layout_nodes();
        let expected_px = if ratio == 2.0 { 2.0 } else { 1.0 };
        for i in 0..6 {
            let selector = format!("id:swatch-{i}");
            let id = screen.id(&selector).unwrap();
            let parent = nodes.iter().find(|n| n.id == id).unwrap().bounds;
            let fill = nodes
                .iter()
                .filter(|n| n.parent == id)
                .find(|n| {
                    screen
                        .view_style(&format!("view:{}", n.id))
                        .ok()
                        .flatten()
                        .is_some_and(|s| s.background_color == Some(0x268bd2ff))
                })
                .expect("inset fill child");
            // An inset rectangle clipped only at the host's outer radius
            // shows four flat chords through a translucent border.
            let inner = px(([13.0, 4.0, 0.0][i % 3] - expected_px / ratio).max(0.0));
            assert_eq!(fill.corners, [inner; 4], "{selector} fill at {ratio}");
            if i % 2 == 0 {
                let board = nodes
                    .iter()
                    .find(|n| n.parent == id && n.kind == nsh_core::ViewKind::Canvas)
                    .expect("checkerboard");
                assert!(board.clips);
                assert_eq!(
                    board.corners, [inner; 4],
                    "{selector} checkerboard at {ratio}"
                );
            }
            let child = fill.bounds;
            for (edge, actual) in [
                ("left", (child.origin.x.0 - parent.origin.x.0) * ratio),
                ("top", (child.origin.y.0 - parent.origin.y.0) * ratio),
                (
                    "right",
                    ((parent.origin.x.0 + parent.size.width.0)
                        - (child.origin.x.0 + child.size.width.0))
                        * ratio,
                ),
                (
                    "bottom",
                    ((parent.origin.y.0 + parent.size.height.0)
                        - (child.origin.y.0 + child.size.height.0))
                        * ratio,
                ),
            ] {
                assert!(
                    (actual - expected_px).abs() < 1.0e-2,
                    "{selector} at ratio {ratio}: {edge} inset is {actual} px, expected {expected_px} px"
                );
            }
        }
    }
}

#[component]
fn PendingEyeDropper() -> impl IntoElement {
    let color = signal(Hsla::from(rgb(0x3b82f6)));
    let picker_disabled = signal(false);
    let dropper_disabled = signal(false);
    let changes = signal(0usize);
    let ends = signal(0usize);
    let picks = signal(0usize);
    let marks = signal(0usize);
    view()
        .child(
            color_picker()
                .value(move || Some(color.get()))
                .disabled(picker_disabled)
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(value, _) = e {
                        color.set(*value);
                        changes.update(|n| *n += 1);
                    }
                })
                .on_change_end(move |_: &ColorPickerEvent| {
                    ends.update(|n| *n += 1);
                })
                .child(
                    color_eye_dropper()
                        .test_id("dropper")
                        .disabled(dropper_disabled)
                        .on_pick(move |_: &Hsla| {
                            picks.update(|n| *n += 1);
                        })
                        .size(px(20.0)),
                ),
        )
        .child(
            view()
                .test_id("disable-dropper")
                .size(px(20.0))
                .on_press(move || dropper_disabled.set(true)),
        )
        .child(
            view()
                .test_id("disable-picker")
                .size(px(20.0))
                .on_press(move || picker_disabled.set(true)),
        )
        .child(
            view()
                .test_id("enable-all")
                .size(px(20.0))
                .on_press(move || {
                    dropper_disabled.set(false);
                    picker_disabled.set(false);
                }),
        )
        .child(
            view()
                .test_id("mark")
                .size(px(20.0))
                .on_press(move || marks.update(|n| *n += 1)),
        )
        .child(text(move || {
            format!(
                "State {} {} {} {}",
                changes.get(),
                ends.get(),
                picks.get(),
                marks.get()
            )
        }))
}

#[test]
fn an_eyedropper_disabled_while_picking_ignores_the_answer() {
    use std::{collections::HashMap, sync::mpsc, time::Instant};

    use nsh_core::{ApproxTextEngine, MountBatch, PayloadValue, ROOT_ID};
    use nsh_engine::{Engine, MountSink};

    struct ChannelSink(mpsc::Sender<MountBatch>);
    impl MountSink for ChannelSink {
        fn submit(&self, batch: MountBatch) {
            let _ = self.0.send(batch);
        }
    }

    let mut config = EngineConfig {
        viewport: Size::new(px(400.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<PendingEyeDropper>())
    };
    config.environment.screen_color = true;
    let (tx, rx) = mpsc::channel();
    let engine =
        Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).expect("the engine starts");
    let control = engine.control();

    struct Probe {
        rx: mpsc::Receiver<MountBatch>,
        ids: HashMap<String, NodeId>,
        state: String,
        pending_picks: Vec<u32>,
    }

    impl Probe {
        fn wait_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done(self) {
                let left = deadline
                    .checked_duration_since(Instant::now())
                    .unwrap_or_else(|| panic!("timed out waiting for {what}"));
                let batch = self
                    .rx
                    .recv_timeout(left)
                    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(test_id) = props.test_id {
                                self.ids.insert(test_id.to_string(), id);
                            }
                        }
                        MountItem::Text { text, .. } => {
                            if text.text.starts_with("State ") {
                                self.state = text.text.to_string();
                            }
                        }
                        MountItem::Command {
                            command: Command::PickScreenColor { id },
                            ..
                        } => self.pending_picks.push(id),
                        _ => {}
                    }
                }
            }
        }

        fn next_pick(&mut self, what: &str) -> u32 {
            self.wait_until(what, |p| !p.pending_picks.is_empty());
            self.pending_picks.remove(0)
        }
    }

    let mut probe = Probe {
        rx,
        ids: HashMap::new(),
        state: String::new(),
        pending_picks: Vec::new(),
    };
    probe.wait_until("initial mount", |p| {
        p.ids.contains_key("dropper") && p.state == "State 0 0 0 0"
    });
    let dropper = probe.ids["dropper"];
    let disable_dropper = probe.ids["disable-dropper"];
    let disable_picker = probe.ids["disable-picker"];
    let enable_all = probe.ids["enable-all"];
    let mark = probe.ids["mark"];

    let press = |id| control.dispatch_event(id, EventKind::Press, EventPayload::None);
    let answer = |id: u32, packed: u32| {
        control.dispatch_event(
            ROOT_ID,
            EventKind::ScreenColor,
            EventPayload::Map(vec![
                ("id", PayloadValue::Number(f64::from(id))),
                ("color", PayloadValue::Number(f64::from(packed))),
            ]),
        );
    };

    // 1. Disabling ColorEyeDropper itself while picking ignores the answer.
    press(dropper);
    let req1 = probe.next_pick("first PickScreenColor");
    press(disable_dropper);
    press(mark);
    probe.wait_until("dropper disabled commit", |p| p.state.ends_with(" 1"));
    answer(req1, 0x22c5_5eff);
    press(mark);
    probe.wait_until("post-answer commit 1", |p| p.state.ends_with(" 2"));
    assert_eq!(
        probe.state, "State 0 0 0 2",
        "disabled ColorEyeDropper must not change color or emit Pick"
    );

    // 2. Re-enabling works (picking was reset), then disabling the parent
    //    ColorPicker while picking also suppresses Pick and changes.
    press(enable_all);
    press(mark);
    probe.wait_until("re-enable commit", |p| p.state.ends_with(" 3"));
    press(dropper);
    let req2 = probe.next_pick("second PickScreenColor");
    press(disable_picker);
    press(mark);
    probe.wait_until("picker disabled commit", |p| p.state.ends_with(" 4"));
    answer(req2, 0xef44_44ff);
    press(mark);
    probe.wait_until("post-answer commit 2", |p| p.state.ends_with(" 5"));
    assert_eq!(
        probe.state, "State 0 0 0 5",
        "disabled parent ColorPicker must also suppress Pick"
    );

    // 3. Re-enabling again still allows a normal pick.
    press(enable_all);
    press(mark);
    probe.wait_until("re-enable commit 2", |p| p.state.ends_with(" 6"));
    press(dropper);
    let req3 = probe.next_pick("third PickScreenColor");
    answer(req3, 0x22c5_5eff);
    probe.wait_until("enabled pick commit", |p| p.state == "State 1 1 1 6");
}
