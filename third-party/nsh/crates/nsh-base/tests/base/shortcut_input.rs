//! `ShortcutInput`: focused, the next key with its modifiers is its value
//! and the app's own shortcut for that key does not run; modifiers alone
//! change nothing, Backspace clears, Escape stops recording.

use std::sync::{
    Mutex,
    atomic::{AtomicU32, Ordering},
};

use nsh_base::shortcut_input;
use nsh_core::{
    Command, EventKind, EventPayload, Size,
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

// The engine runs the app on a thread of its own.
static CHANGES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FIRED: AtomicU32 = AtomicU32::new(0);

#[component]
fn Recorder() -> impl IntoElement {
    on_key("ctrl+k", |_| {
        FIRED.fetch_add(1, Ordering::SeqCst);
    });
    on_key("ctrl+shift+t", |_| {
        FIRED.fetch_add(1, Ordering::SeqCst);
    });
    view().child(
        shortcut_input()
            .test_id("recorder")
            .h(px(40.0))
            .placeholder("Record")
            .accessibility_label("New Tab")
            .on_change(|value: &SharedString| CHANGES.lock().unwrap().push(value.to_string())),
    )
}

fn changes() -> Vec<String> {
    CHANGES.lock().unwrap().clone()
}

#[test]
fn records_the_next_keystroke_instead_of_running_its_shortcut() {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<Recorder>())
    };
    // Keys reach focused views on the desktops.
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).unwrap();
    app.first_render().unwrap();
    assert!(app.shows("Record"));

    app.press_key("tab").unwrap();
    app.press_key("ctrl+shift+t").unwrap();
    app.press_key("f11").unwrap();
    app.press_key("ctrl+k").unwrap();
    assert_eq!(changes(), ["ctrl+shift+t", "f11", "ctrl+k"]);
    assert_eq!(
        FIRED.load(Ordering::SeqCst),
        0,
        "the app's shortcuts stay quiet"
    );
    assert!(app.shows("Ctrl+K"), "{:?}", app.screen().texts());

    app.press_key("backspace").unwrap();
    assert_eq!(changes().last().map(String::as_str), Some(""));
    assert!(app.shows("Record"));

    // Escape ends the recording: the shortcut runs again.
    app.press_key("escape").unwrap();
    app.press_key("ctrl+k").unwrap();
    assert_eq!(changes().len(), 4);
    assert_eq!(FIRED.load(Ordering::SeqCst), 1);
}

#[component]
fn DynamicDisabledRecorder() -> impl IntoElement {
    // Drive `disabled` from an ambient environment flag so toggling it does
    // not press another view and steal focus before `disabled` changes.
    let disabled = nsh_core::element::reduce_motion;
    let fired = signal(0usize);
    let changes = signal(Vec::<String>::new());
    let events = signal(Vec::<&'static str>::new());
    on_key("ctrl+k", move |_| fired.update(|n| *n += 1));
    view()
        .child(
            shortcut_input()
                .test_id("recorder")
                .h(px(40.0))
                .placeholder("Record")
                .accessibility_label("Shortcut")
                .disabled(disabled)
                .on_focus(move || events.update(|e| e.push("focus")))
                .on_blur(move || events.update(|e| e.push("blur")))
                .on_change(move |v: &SharedString| changes.update(|c| c.push(v.to_string()))),
        )
        .child(text(move || format!("Disabled {}", disabled())))
        .child(text(move || format!("Fired {}", fired.get())))
        .child(text(move || {
            format!("Events [{}]", events.get().join(", "))
        }))
        .child(text(move || {
            format!("Changes [{}]", changes.get().join(", "))
        }))
}

#[test]
fn disabling_while_focused_blurs_emits_blur_and_restores_shortcuts_after_reenable() {
    let mut config = EngineConfig {
        viewport: Size::new(px(800.0), px(600.0)),
        ..EngineConfig::new(nsh_testing::windowed_root::<DynamicDisabledRecorder>())
    };
    config.environment.os = Os::Linux;
    config.environment.idiom = Idiom::Desktop;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:Disabled false").unwrap();
    let recorder = app.screen().id("id:recorder").unwrap();

    // Focus via Tab: records keys and suspends app shortcuts.
    app.press_key("tab").unwrap();
    app.wait_for("text:Events [focus]").unwrap();
    app.press_key("ctrl+k").unwrap();
    app.wait_for("text:Changes [ctrl+k]").unwrap();
    assert!(app.shows("Fired 0"));

    // Disable while focused: must blur immediately, emit Blur once, and
    // release app shortcut suspension.
    app.clear_commands();
    app.set_environment("disable", |env| env.reduce_motion = true)
        .unwrap();
    app.wait_for("text:Disabled true").unwrap();
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == recorder && *cmd == Command::Blur),
        "disabling focused ShortcutInput must issue Command::Blur"
    );
    assert!(app.shows("Events [focus, blur]"));

    // A follow-up native Blur event must not emit a duplicate Blur.
    app.engine()
        .control()
        .dispatch_event(recorder, EventKind::Blur, EventPayload::None);
    app.settle();
    assert!(app.shows("Events [focus, blur]"));

    // App shortcuts work while disabled.
    app.press_key("ctrl+k").unwrap();
    app.wait_for("text:Fired 1").unwrap();
    assert!(app.shows("Changes [ctrl+k]"));

    // Stray native Focus while disabled must blur immediately without emitting
    // Focus or suspending shortcuts.
    app.clear_commands();
    app.engine()
        .control()
        .dispatch_event(recorder, EventKind::Focus, EventPayload::None);
    app.settle();
    assert!(
        app.screen()
            .commands()
            .iter()
            .any(|(id, cmd)| *id == recorder && *cmd == Command::Blur),
        "stray Focus on disabled ShortcutInput must issue Command::Blur"
    );
    assert!(app.shows("Events [focus, blur]"));
    app.press_key("ctrl+k").unwrap();
    app.wait_for("text:Fired 2").unwrap();

    // Re-enable without refocusing: app shortcuts must keep working (not be
    // silently re-suspended by stale focused state).
    app.set_environment("enable", |env| env.reduce_motion = false)
        .unwrap();
    app.wait_for("text:Disabled false").unwrap();
    app.settle();
    app.press_key("ctrl+k").unwrap();
    app.wait_for("text:Fired 3").unwrap();
    assert!(app.shows("Changes [ctrl+k]"));
    assert!(app.shows("Events [focus, blur]"));

    // Focusing again after re-enable resumes recording normally.
    app.press_key("tab").unwrap();
    app.wait_for("text:Events [focus, blur, focus]").unwrap();
    app.press_key("ctrl+shift+t").unwrap();
    app.wait_for("text:Changes [ctrl+k, ctrl+shift+t]").unwrap();
    app.press_key("ctrl+k").unwrap();
    app.wait_for("text:Changes [ctrl+k, ctrl+shift+t, ctrl+k]")
        .unwrap();
    assert!(app.shows("Fired 3"));
}
