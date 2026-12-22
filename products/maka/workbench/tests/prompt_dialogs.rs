/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use std::path::Path;

use nsh_core::{
    Command, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct PromptDialogHost;

#[nsh_core::element::class]
impl PromptDialogHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_fixture(os: Os, idiom: Idiom) -> nsh_testing::Headless {
    nsh_testing::Headless::start(fixture(os, idiom)).unwrap()
}

fn fixture(os: Os, idiom: Idiom) -> nsh_engine::EngineConfig {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(PromptDialogHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/prompt-dialogs.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(manifest_dir.join("../../..")),
        ..Default::default()
    })
    .unwrap();
    nsh_engine::EngineConfig {
        viewport: Size::new(px(900.0), px(700.0)),
        environment: Environment {
            os,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    }
}

fn selection_commands(app: &nsh_testing::Headless) -> Vec<(u32, u32)> {
    app.screen()
        .commands()
        .iter()
        .filter_map(|(_, cmd)| match cmd {
            Command::SetSelection { start, end } => Some((*start, *end)),
            _ => None,
        })
        .collect()
}

#[test]
fn controlled_dialog_keeps_its_modal_scope_through_exit() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("Modal gone").unwrap();
    for reason in ["cancel", "backdropPress", "swipe"] {
        app.press("role:button[Show modal]").unwrap();
        app.wait_for("Controlled modal").unwrap();
        app.run_for(Duration::from_millis(300)).unwrap();
        match reason {
            "cancel" => app.press_key("escape").unwrap(),
            "backdropPress" => app.press("id:scrim").unwrap(),
            _ => {
                let id = app.screen().id("id:controlled").unwrap();
                app.engine().control().dispatch_event(
                    id,
                    nsh_core::EventKind::RequestClose,
                    nsh_core::EventPayload::Map(vec![(
                        "reason",
                        nsh_core::PayloadValue::Str("swipe".into()),
                    )]),
                );
            }
        }
        app.run_for(Duration::from_millis(75)).unwrap();
        assert!(app.shows("Controlled modal"));
        assert!(app.screen().matches("id:scrim").unwrap());
        app.run_for(Duration::from_millis(100)).unwrap();
        assert!(app.shows("Modal gone"));
        assert!(app.shows(reason));
        assert!(!app.shows("Controlled modal"));
        assert!(!app.screen().matches("id:scrim").unwrap());
    }
}

#[test]
fn prompt_dialogs_emit_static_top_selection_once_and_do_not_resend_on_edits() {
    let mut app = start_fixture(Os::MacOs, Idiom::Desktop);
    app.wait_for("role:button[Open compact]").unwrap();

    for (open_btn, input_label, save_btn, result_prefix) in [
        (
            "role:button[Open compact]",
            "label:One-time compaction prompt",
            "role:button[Compact now]",
            "text:/^compact:/",
        ),
        (
            "role:button[Open compaction]",
            "label:Conversation compaction prompt",
            "role:button[Save conversation compaction prompt]",
            "text:/^compaction:/",
        ),
        (
            "role:button[Open system]",
            "label:Session prompt",
            "role:button[Save session prompt]",
            "text:/^system:/",
        ),
    ] {
        app.clear_commands();
        app.press(open_btn).unwrap();
        app.wait_for(input_label).unwrap();
        assert_eq!(
            selection_commands(&app),
            vec![(0, 0)],
            "{open_btn} must emit SetSelection(0, 0) exactly once on initial mount"
        );
        // Editing without clicking proves desktop autoFocus succeeded and that
        // controlled value updates never resend SetSelection(0, 0).
        app.clear_commands();
        app.press_keys(&["a", "b", "c"]).unwrap();
        assert!(
            selection_commands(&app).is_empty(),
            "{open_btn} must not resend SetSelection when draft changes"
        );
        let after = app
            .screen()
            .input_text(input_label)
            .unwrap()
            .unwrap()
            .to_owned();
        assert!(
            after.contains("abc"),
            "{open_btn} should auto-focus on desktop (got {after:?})"
        );

        app.press(save_btn).unwrap();
        app.wait_for(result_prefix).unwrap();
    }
}

#[test]
fn prompt_dialogs_skip_autofocus_on_touch_idioms() {
    let mut app = start_fixture(Os::Ios, Idiom::Phone);
    app.wait_for("role:button[Open compact]").unwrap();

    app.press("role:button[Open compact]").unwrap();
    app.wait_for("label:One-time compaction prompt").unwrap();
    app.press_keys(&["x", "y", "z"]).unwrap();
    let value = app
        .screen()
        .input_text("label:One-time compaction prompt")
        .unwrap()
        .unwrap()
        .to_owned();
    assert!(
        !value.contains("xyz"),
        "CompactDialog must not auto-focus on touch idioms (got {value:?})"
    );
}

#[test]
fn quick_library_snippets_keep_visible_label_and_multiline_save() {
    let mut app = start_fixture(Os::MacOs, Idiom::Desktop);

    app.wait_for("role:button[Open snippets]").unwrap();
    app.press("role:button[Open snippets]").unwrap();
    app.wait_for("role:button[Add to Snippets]").unwrap();
    app.press("role:button[Add to Snippets]").unwrap();

    // Visible label "Content" remains rendered above the multiline snippet editor.
    app.wait_for("text:Content").unwrap();
    app.type_text("label:Name", "Multi-line snippet").unwrap();
    app.type_text("label:Content", "line one\nline two")
        .unwrap();
    app.press("role:button[Save]").unwrap();

    app.wait_for(r#"text:snippet:"line one\nline two""#)
        .unwrap();
}

#[test]
fn modal_dialog_protects_backdrop_unless_enabled_and_exits_smoothly() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Open protected modal]").unwrap();

    // Protected form modal ignores backdrop presses, then exits over 150ms on Escape.
    app.press("role:button[Open protected modal]").unwrap();
    app.wait_for("Protected modal body").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    app.press_at(
        "id:protected-scrim",
        nsh_core::Point::new(px(10.0), px(10.0)),
    )
    .unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(
        app.shows("Protected modal body"),
        "backdrop click must not dismiss ModalDialog when dismissOnBackdrop is false"
    );
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(75)).unwrap();
    assert!(app.shows("Protected modal body"));
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("Protected modal body"));

    // Opt-in dismissOnBackdrop closes on backdrop press and plays the 150ms exit.
    app.press("role:button[Open dismissible modal]").unwrap();
    app.wait_for("Dismissible modal body").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    app.press_at(
        "id:dismissible-scrim",
        nsh_core::Point::new(px(10.0), px(10.0)),
    )
    .unwrap();
    app.run_for(Duration::from_millis(75)).unwrap();
    assert!(app.shows("Dismissible modal body"));
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("Dismissible modal body"));
}

fn observe_view_styles(
    app: &mut nsh_testing::Headless,
) -> std::sync::Arc<
    std::sync::Mutex<std::collections::HashMap<nsh_core::NodeId, nsh_core::ViewStyle>>,
> {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let sink = std::sync::Arc::clone(&seen);
    app.observe(move |_, batch| {
        let mut map = sink.lock().unwrap();
        for item in &batch.items {
            if let nsh_core::MountItem::ViewStyle { id, style } = item {
                map.insert(*id, (**style).clone());
            }
        }
    });
    seen
}

#[test]
fn action_button_loading_delays_spinner_and_holds_minimum_duration() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    let styles = observe_view_styles(&mut app);
    app.wait_for("Spinner hidden").unwrap();

    // Verify idle ActionButton applies press micro-scale & active fill, then releases cleanly.
    let btn_selector = "role:button[Save motion test]";
    let btn_id = app.screen().id(btn_selector).unwrap();
    app.engine()
        .control()
        .set_states(btn_id, nsh_core::tailwind::state::PRESSED);
    app.engine().control().dispatch_event(
        btn_id,
        nsh_core::EventKind::PressDown,
        nsh_core::EventPayload::None,
    );
    app.run_for(Duration::from_millis(16)).unwrap();
    let idle_pressed = styles
        .lock()
        .unwrap()
        .get(&btn_id)
        .cloned()
        .expect("idle pressed ViewStyle");
    app.engine().control().set_states(btn_id, 0);
    app.engine().control().dispatch_event(
        btn_id,
        nsh_core::EventKind::PressUp,
        nsh_core::EventPayload::None,
    );
    app.run_for(Duration::from_millis(200)).unwrap();
    let rest_style = styles
        .lock()
        .unwrap()
        .get(&btn_id)
        .cloned()
        .expect("rest ViewStyle");
    assert_ne!(
        idle_pressed.transform, rest_style.transform,
        "idle ActionButton should apply press micro-scale while pressed"
    );
    assert_ne!(
        idle_pressed.background_color, rest_style.background_color,
        "idle ActionButton should change background while pressed"
    );
    assert!(app.shows("Save clicks:0 edges:2"));

    // Fast async task (< 300ms) never flashes a spinner and suppresses all press feedback/callbacks.
    app.press("role:button[Start loading]").unwrap();
    app.run_for(Duration::from_millis(16)).unwrap();
    app.engine()
        .control()
        .set_states(btn_id, nsh_core::tailwind::state::PRESSED);
    app.engine().control().dispatch_event(
        btn_id,
        nsh_core::EventKind::PressDown,
        nsh_core::EventPayload::None,
    );
    app.run_for(Duration::from_millis(16)).unwrap();
    let loading_pressed = styles
        .lock()
        .unwrap()
        .get(&btn_id)
        .cloned()
        .expect("loading pressed ViewStyle");
    assert_eq!(
        loading_pressed.transform, rest_style.transform,
        "loading ActionButton must not apply press scale (Rule 4)"
    );
    assert_eq!(
        loading_pressed.background_color, rest_style.background_color,
        "loading ActionButton must not apply active background fill"
    );
    app.engine().control().set_states(btn_id, 0);
    app.engine().control().dispatch_event(
        btn_id,
        nsh_core::EventKind::PressUp,
        nsh_core::EventPayload::None,
    );
    app.press(btn_selector).unwrap();
    app.run_for(Duration::from_millis(150)).unwrap();
    assert!(app.shows("Spinner hidden"));
    assert!(app.shows("Save clicks:0 edges:2"));
    app.press("role:button[Stop loading]").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    assert!(app.shows("Spinner hidden"));

    // Slow task (>= 300ms) reveals spinner and holds it for at least 500ms after reveal.
    app.press("role:button[Start loading]").unwrap();
    app.run_for(Duration::from_millis(290)).unwrap();
    assert!(app.shows("Spinner hidden"));
    app.run_for(Duration::from_millis(20)).unwrap();
    assert!(app.shows("Spinner visible"));
    app.press("role:button[Stop loading]").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    assert!(
        app.shows("Spinner visible"),
        "spinner must stay visible through the 500ms min-hold window"
    );
    app.run_for(Duration::from_millis(150)).unwrap();
    assert!(app.shows("Spinner hidden"));
}

#[test]
fn toaster_keeps_dismissed_toast_mounted_through_exit() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Show toast]").unwrap();

    app.press("role:button[Show toast]").unwrap();
    app.wait_for("Saved preferences").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();

    app.press("role:button[Dismiss toast]").unwrap();
    app.run_for(Duration::from_millis(120)).unwrap();
    assert!(
        app.shows("Saved preferences"),
        "dismissed toast should remain mounted during its 250ms Presence exit"
    );
    app.run_for(Duration::from_millis(180)).unwrap();
    assert!(!app.shows("Saved preferences"));
}

#[test]
fn toaster_collapsed_exit_skips_hidden_and_keeps_stack_geometry() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    let styles = observe_view_styles(&mut app);
    app.wait_for("role:button[Push stacked toasts]").unwrap();

    // Push 4 toasts in collapsed stack: Stack D (index 0, front), Stack C (index 1, back),
    // Stack B (index 2, back), Stack A (index 3, hidden at opacity 0).
    app.press("role:button[Push stacked toasts]").unwrap();
    app.wait_for("Stack D").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();

    let back_slot_id = app.screen().id("id:toast-slot-stack-c").unwrap();
    let back_before = styles
        .lock()
        .unwrap()
        .get(&back_slot_id)
        .cloned()
        .expect("Stack C slot ViewStyle before dismiss");
    assert!(
        (back_before.opacity - 0.9).abs() < 0.02,
        "expected collapsed back toast opacity ~0.9, got {}",
        back_before.opacity
    );

    // Dismissing already-hidden Stack A (index 3) removes it immediately without an exit flash.
    app.press("role:button[Dismiss hidden toast]").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert!(
        !app.screen().matches("id:toast-slot-stack-a").unwrap(),
        "hidden collapsed toast must not enter the exiting list"
    );

    // Dismissing visible back toast Stack C (index 1) keeps its collapsed opacity & scale
    // while Presence fades it out instead of jumping to opacity 1 / scale 1.
    app.press("role:button[Dismiss back toast]").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(app.shows("Stack C"));
    let back_exiting = styles
        .lock()
        .unwrap()
        .get(&back_slot_id)
        .cloned()
        .expect("Stack C slot ViewStyle while exiting");
    assert!(
        (back_exiting.opacity - back_before.opacity).abs() < 0.02,
        "exiting collapsed back toast must preserve opacity {} (got {})",
        back_before.opacity,
        back_exiting.opacity
    );
    assert_eq!(
        back_exiting.transform, back_before.transform,
        "exiting collapsed back toast must preserve its collapsed scale/translate"
    );

    // Finishes exiting after 250ms.
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(!app.shows("Stack C"));
    assert!(!app.screen().matches("id:toast-slot-stack-c").unwrap());
}
