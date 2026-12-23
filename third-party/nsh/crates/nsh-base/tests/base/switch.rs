//! `Switch`: `hitSlop` widens where presses count past its bounds, as a
//! view's does: the platforms get it on the switch's pressable view, it
//! follows a binding, and a switch without one gets none.

use std::sync::{Arc, Mutex};

use nsh_base::switch;
use nsh_core::{EdgeInsets, MountBatch, MountItem, NodeId, Size, prelude::*};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// Every batch's items.
type Seen = Arc<Mutex<Vec<MountItem>>>;

fn start<C: Component<Props = ()>>() -> (Headless, Seen) {
    let config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<C>())
    };
    let mut app = Headless::start(config).unwrap();
    let seen = Seen::default();
    let log = seen.clone();
    app.observe(move |_: &str, batch: &MountBatch| {
        log.lock().unwrap().extend(batch.items.iter().cloned());
    });
    app.first_render().unwrap();
    (app, seen)
}

/// The hit slop the platforms last got for view `id` (none: zero).
fn hit_slop(seen: &Seen, id: NodeId) -> EdgeInsets {
    seen.lock()
        .unwrap()
        .iter()
        .filter_map(|item| match item {
            MountItem::ViewProps { id: of, props } if *of == id => Some(props.hit_slop),
            _ => None,
        })
        .next_back()
        .unwrap_or_default()
}

fn target(app: &Headless, selector: &str) -> NodeId {
    app.screen()
        .press_target(selector)
        .unwrap()
        .unwrap_or_else(|| panic!("no pressable {selector}"))
}

/// A small switch with a slop on every side, a switch whose slop the
/// app widens, and a switch with none.
#[component]
fn SmallSwitches() -> impl IntoElement {
    let changes = signal(0u32);
    let wide = signal(false);
    view()
        .child(
            switch()
                .hit_slop(EdgeInsets::all(px(12.0)))
                .accessibility_label("Mute")
                .on_change(move |_: &bool| changes.update(|n| *n += 1))
                // Laid out to a size, as a view with no area takes no
                // presses.
                .child(text("Mute")),
        )
        .child(
            switch()
                .hit_slop(Prop::bind(move || match wide.get() {
                    true => EdgeInsets {
                        top: px(4.0),
                        left: px(2.0),
                        ..EdgeInsets::default()
                    },
                    false => EdgeInsets::default(),
                }))
                .child(text("Grows")),
        )
        .child(
            switch()
                .on_change(move |_: &bool| wide.set(true))
                .child(text("Widen")),
        )
        .child(text(move || format!("changes:{}", changes.get())))
}

#[test]
fn hit_slop_reaches_the_pressable_view() {
    let (mut app, seen) = start::<SmallSwitches>();
    let small = target(&app, "label:Mute");
    assert_eq!(hit_slop(&seen, small), EdgeInsets::all(px(12.0)));
    // The slop changes nothing of what a press does.
    app.press("label:Mute").unwrap();
    app.wait_for("text:changes:1").unwrap();
}

#[test]
fn hit_slop_follows_a_binding_and_is_none_by_default() {
    let (mut app, seen) = start::<SmallSwitches>();
    let grows = target(&app, "text:Grows");
    let widen = target(&app, "text:Widen");
    assert_eq!(hit_slop(&seen, grows), EdgeInsets::default());
    app.press("text:Widen").unwrap();
    let expected = EdgeInsets {
        top: px(4.0),
        left: px(2.0),
        ..EdgeInsets::default()
    };
    assert_eq!(hit_slop(&seen, grows), expected);
    // A switch without `hitSlop` never gets one.
    assert_eq!(hit_slop(&seen, widen), EdgeInsets::default());
}

/// A switch the app describes by its help line.
#[component]
fn DescribedSwitch() -> impl IntoElement {
    let help = element_ref();
    view()
        .child(
            switch()
                .accessibility_label("Alerts")
                .accessibility_described_by(help)
                .child(text("Notify me")),
        )
        .child(text("Sent to your phone.").element_ref(&help))
}

#[test]
fn its_help_line_is_read_after_the_switch_name() {
    let (app, _seen) = start::<DescribedSwitch>();
    let screen = app.screen();
    assert_eq!(
        screen.accessibility_described_by("role:switch[Alerts]"),
        Ok(Some(screen.id("text:Sent to your phone.").unwrap()))
    );
    assert_eq!(
        screen.accessibility_description("role:switch[Alerts]"),
        Ok(Some("Sent to your phone.".to_owned()))
    );
}

/// A switch whose thumb turns blue on `hover:`, with a label beside the
/// track so the mouse can be over the switch and not the thumb.
#[component]
fn HoverThumb() -> impl IntoElement {
    view().child(
        switch()
            .accessibility_label("Hover")
            .track_class("w-20 h-5")
            .thumb_class("w-2 h-2 bg-[#ff0000] hover:bg-[#0000ff]")
            .child(text("Label")),
    )
}

/// #5852: the thumb's `hover:` follows the switch, as its `checked:` and
/// `active:` do, wherever on the switch the mouse is.
#[test]
fn the_thumbs_hover_follows_the_switch() {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<HoverThumb>())
    };
    config.environment.os = nsh_core::platform::Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    let seen = Seen::default();
    let log = seen.clone();
    app.observe(move |_: &str, batch: &MountBatch| {
        log.lock().unwrap().extend(batch.items.iter().cloned());
    });
    app.first_render().unwrap();
    // The last background each view was sent is blue (0xRRGGBBAA).
    let blue_now = |seen: &Seen| {
        let mut last = std::collections::HashMap::new();
        for item in seen.lock().unwrap().iter() {
            if let MountItem::ViewStyle { id, style } = item {
                last.insert(*id, style.background_color.0);
            }
        }
        last.values().any(|&c| c >> 8 == 0xff)
    };
    assert!(!blue_now(&seen));
    app.hover("text:Label").unwrap();
    app.settle();
    assert!(blue_now(&seen), "the thumb takes its hover: class");
}

/// A required switch, invalid once Submit is pressed.
#[component]
fn RequiredSwitch() -> impl IntoElement {
    let error = signal(false);
    view()
        .child(
            switch()
                .accessibility_label("Alerts")
                .invalid(Prop::bind(move || error.get()))
                .child(text("Alerts option")),
        )
        .child(
            view()
                .on_press(move |_: &()| error.set(true))
                .child(text("Submit")),
        )
}

#[test]
fn invalid_reaches_the_switch_screen_readers_focus() {
    let (mut app, _seen) = start::<RequiredSwitch>();
    assert!(
        !app.screen()
            .accessibility_state("label:Alerts")
            .unwrap()
            .invalid
    );
    app.press("text:Submit").unwrap();
    let state = app.screen().accessibility_state("label:Alerts").unwrap();
    assert!(state.invalid, "screen readers hear the switch is invalid");
    assert!(state.checked.is_some(), "and its value stays");
}
