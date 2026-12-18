//! Host attributes an app gives a component's element (`switch()`): its
//! tooltip, focus stop and the screen readers' description, value and
//! actions go on the switch's own node, as they go on a view, with no view
//! of the app's around it.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use nsh_base::switch;
use nsh_core::{
    AccessibilityActionDef, AccessibilityRole, AccessibilityValue, EventPayload, MountItem, NodeId,
    PayloadValue, Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

/// The accessibility actions each view was last sent.
type Actions = Arc<Mutex<HashMap<NodeId, Vec<AccessibilityActionDef>>>>;

/// [`Switches`] on a Mac (Tab stops at views), on a manual clock.
fn start() -> (Headless, Actions) {
    let mut config = EngineConfig {
        viewport: Size::new(px(390.0), px(844.0)),
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..EngineConfig::new(nsh_testing::windowed_root::<Switches>())
    };
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).expect("the engine starts");
    let actions = Actions::default();
    let into = actions.clone();
    app.observe(move |_, batch| {
        let mut actions = into.lock().unwrap();
        for item in &batch.items {
            if let MountItem::ViewProps { id, props } = item {
                actions.insert(*id, props.accessibility.actions.clone());
            }
        }
    });
    app.first_render().unwrap();
    (app, actions)
}

fn snooze() -> AccessibilityActionDef {
    AccessibilityActionDef {
        name: "snooze".into(),
        label: Some("Snooze".into()),
    }
}

/// A switch given a tooltip and what screen readers say of it, one that is
/// no stop of Tab, a stop after them, and what the app heard.
#[component]
fn Switches() -> impl IntoElement {
    let heard = signal(Vec::<String>::new());
    let focused = signal(false);
    view()
        .pt(px(100.0))
        .child(
            switch()
                .accessibility_label("Mute")
                .tooltip(text("Silences alerts"))
                .accessibility_description("Alerts stay silent")
                .accessibility_value(Some(AccessibilityValue {
                    text: Some("Until nine".into()),
                    ..AccessibilityValue::default()
                }))
                .accessibility_actions(vec![snooze()])
                .on_accessibility_action(move |name: &str| {
                    heard.update(|h| h.push(name.to_owned()))
                })
                .child(text("Mute")),
        )
        .child(
            switch()
                .accessibility_label("Pointer only")
                .focusable(false)
                .child(text("Pointer only")),
        )
        .child(
            view()
                .test_id("after")
                .focusable(true)
                .h(px(30.0))
                .on_focus(move || focused.set(true)),
        )
        .child(text(move || format!("Heard: {}", heard.get().join(" "))))
        .child(text(move || format!("After focused: {}", focused.get())))
}

#[test]
fn screen_readers_find_what_the_app_gives_on_the_switch_itself() {
    let (mut app, actions) = start();
    let screen = app.screen();
    let node = screen.accessibility(Some("label:Mute")).unwrap().unwrap();
    // The switch's own node: its role and label, and what the app gave it.
    assert_eq!(node.role, Some(AccessibilityRole::Switch));
    assert_eq!(node.description.as_deref(), Some("Alerts stay silent"));
    assert_eq!(node.value.as_deref(), Some("Until nine"));
    let id = screen.id("label:Mute").unwrap();
    assert_eq!(screen.press_target("label:Mute").unwrap(), Some(id));
    assert_eq!(actions.lock().unwrap()[&id], [snooze()]);
    // A screen reader performs it: the app hears it.
    app.engine().control().dispatch_event(
        id,
        EventKind::AccessibilityAction,
        EventPayload::Map(vec![("actionName", PayloadValue::Str("snooze".into()))]),
    );
    app.wait_for("text:Heard: snooze").unwrap();
}

#[test]
fn a_tooltip_given_a_switch_shows_while_the_pointer_rests_on_it() {
    let (mut app, _) = start();
    assert!(!app.shows("Silences alerts"));
    app.hover("label:Mute").unwrap();
    app.run_for(Duration::from_millis(600)).unwrap();
    assert!(app.shows("Silences alerts"));
}

#[test]
fn a_switch_that_is_no_focus_stop_is_left_out_of_the_tab_order() {
    let (mut app, _) = start();
    // Tab: onto the first switch.
    app.press_key("tab").unwrap();
    assert!(app.shows("After focused: false"));
    // On past the one that is no stop, to the view after it.
    app.press_key("tab").unwrap();
    assert!(app.shows("After focused: true"));
}
