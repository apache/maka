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

#[test]
fn return_to_latest_presence_exits_cleanly_and_blocks_exit_presses() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Open phase2 motion]").unwrap();
    app.press("role:button[Open phase2 motion]").unwrap();
    app.wait_for("role:button[Show latest pill]").unwrap();

    assert!(
        !app.screen()
            .matches("role:button[Return to latest]")
            .unwrap()
    );
    app.press("role:button[Show latest pill]").unwrap();
    app.wait_for("role:button[Return to latest]").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();

    app.press("role:button[Return to latest]").unwrap();
    assert!(app.shows("Latest activations:1"));

    // Hiding keeps the button mounted through its 150ms exit window, and blocks stale clicks.
    app.press("role:button[Hide latest pill]").unwrap();
    app.run_for(Duration::from_millis(60)).unwrap();
    assert!(
        app.screen()
            .matches("role:button[Return to latest]")
            .unwrap(),
        "ReturnToLatest should stay mounted during its 150ms Presence exit"
    );
    let _ = app.press("role:button[Return to latest]");
    assert!(
        app.shows("Latest activations:1"),
        "exiting ReturnToLatest must not fire activate() during exit"
    );

    // Finishes exiting cleanly after 150ms.
    app.run_for(Duration::from_millis(140)).unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Return to latest]")
            .unwrap(),
        "ReturnToLatest must unmount after exit completes"
    );
}

#[test]
fn loading_reveal_delays_300ms_and_holds_500ms_without_fast_flash() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Open phase2 motion]").unwrap();
    app.press("role:button[Open phase2 motion]").unwrap();
    app.wait_for("Loaded content").unwrap();

    // Fast load (< 300ms): skeleton never flashes.
    app.press("role:button[Start reveal load]").unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(
        !app.shows("Skeleton fallback"),
        "fast load under 300ms must not flash skeleton"
    );
    app.press("role:button[Stop reveal load]").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    assert!(!app.shows("Skeleton fallback"));
    assert!(app.shows("Loaded content"));

    // Slow load (>= 300ms): appears after 300ms and holds at least 500ms once shown.
    app.press("role:button[Start reveal load]").unwrap();
    app.run_for(Duration::from_millis(280)).unwrap();
    assert!(!app.shows("Skeleton fallback"));
    app.run_for(Duration::from_millis(40)).unwrap();
    assert!(
        app.shows("Skeleton fallback"),
        "slow load must reveal skeleton after 300ms"
    );
    app.press("role:button[Stop reveal load]").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    assert!(
        app.shows("Skeleton fallback"),
        "revealed skeleton must hold for at least 500ms"
    );
    app.run_for(Duration::from_millis(350)).unwrap();
    assert!(!app.shows("Skeleton fallback"));
    assert!(app.shows("Loaded content"));
}

#[test]
fn message_row_historical_zero_animation_and_live_entrance() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    let bindings: Arc<Mutex<HashMap<nsh_core::NodeId, Vec<nsh_core::animation::AnimationProp>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let sink = Arc::clone(&bindings);
    app.observe(move |_, batch| {
        let mut map = sink.lock().unwrap();
        for item in &batch.items {
            if let nsh_core::MountItem::AnimationBindings { id, bindings } = item {
                map.insert(*id, bindings.iter().map(|(prop, _)| *prop).collect());
            }
        }
    });
    app.wait_for("role:button[Open phase2 motion]").unwrap();
    app.press("role:button[Open phase2 motion]").unwrap();
    app.wait_for("Historical message").unwrap();

    // Historical MessageRow must mount with zero native entrance animation bindings.
    let hist_id = app.screen().id("id:historical-message-row").unwrap();
    let hist_props = bindings
        .lock()
        .unwrap()
        .get(&hist_id)
        .cloned()
        .unwrap_or_default();
    assert!(
        hist_props.is_empty(),
        "historical MessageRow must mount without entrance animations, got {:?}",
        hist_props
    );

    // Live MessageRow binds native Opacity + TranslateY entrance animations via useLiveMessageStyle.
    app.press("role:button[Append live message]").unwrap();
    app.wait_for("Live incoming message").unwrap();
    let live_id = app.screen().id("id:live-message-row").unwrap();
    let live_props = bindings
        .lock()
        .unwrap()
        .get(&live_id)
        .cloned()
        .unwrap_or_default();
    assert!(
        live_props.contains(&nsh_core::animation::AnimationProp::Opacity),
        "live MessageRow must bind Opacity entrance animation, got {:?}",
        live_props
    );
    assert!(
        live_props.contains(&nsh_core::animation::AnimationProp::Transform(0)),
        "live MessageRow must bind Transform(0) entrance animation, got {:?}",
        live_props
    );
    app.run_for(Duration::from_millis(300)).unwrap();
    assert!(app.shows("Live incoming message"));
}

#[test]
fn message_copy_and_search_clear_and_field_error_presence() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Open phase2 motion]").unwrap();
    app.press("role:button[Open phase2 motion]").unwrap();
    app.wait_for("id:phase2-copy-slot >> role:button[Copy message]")
        .unwrap();

    // Copy triggers swap to Copied state, writes Row A to clipboard, and switching target resets cleanly.
    app.press("id:phase2-copy-slot >> role:button[Copy message]")
        .unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().clipboard(), Some("Row A text"));
    app.hover("id:phase2-copy-slot >> role:button[Copy message]")
        .unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    assert!(
        app.shows("Copied"),
        "pressing Copy message must enter Copied tooltip/swap state"
    );
    app.press("role:button[Switch copy row]").unwrap();
    app.run_for(Duration::from_millis(120)).unwrap();
    assert!(
        !app.shows("Copied"),
        "switching copy target must reset Copied state immediately"
    );
    app.press("id:phase2-copy-slot >> role:button[Copy message]")
        .unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().clipboard(), Some("Row B text"));

    // SearchClearButton enters on text and exits cleanly via Presence.
    assert!(
        !app.screen()
            .matches("role:button[Clear phase2 search]")
            .unwrap()
    );
    app.press("role:button[Fill search draft]").unwrap();
    app.wait_for("role:button[Clear phase2 search]").unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    app.press("role:button[Clear phase2 search]").unwrap();
    assert!(app.shows("Search draft:"));
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Clear phase2 search]")
            .unwrap(),
        "SearchClearButton must unmount cleanly after Presence exit"
    );

    // SettingsField error reveals, retains text through its 100ms exit, and unmounts cleanly.
    assert!(!app.shows("Invalid token"));
    app.press("role:button[Trigger field error]").unwrap();
    app.wait_for("Invalid token").unwrap();
    app.run_for(Duration::from_millis(350)).unwrap();
    app.press("role:button[Clear field error]").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    assert!(
        app.shows("Invalid token"),
        "clearing error must retain text through the 100ms Presence exit"
    );
    app.run_for(Duration::from_millis(120)).unwrap();
    assert!(!app.shows("Invalid token"));
}

#[test]
fn room_schedules_modal_preserves_tasks_through_150ms_exit_and_mutex_loading_holds_exclusively() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Open room schedules]").unwrap();

    // 1. Opening RoomSchedulesDialog loads the scheduled task; closing preserves the rendered
    // task row through the 150ms exit animation without flashing "No scheduled messages".
    app.press("role:button[Open room schedules]").unwrap();
    app.wait_for("Daily standup digest").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();

    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(75)).unwrap();
    assert!(
        app.shows("Daily standup digest"),
        "RoomSchedulesDialog must retain its last rendered task row mid-exit"
    );
    assert!(
        !app.shows("No scheduled messages"),
        "RoomSchedulesDialog must not flash empty state during its 150ms closing exit"
    );
    app.run_for(Duration::from_millis(100)).unwrap();
    assert!(!app.shows("Daily standup digest"));

    // 2. Mutual exclusion during 500ms minHold: once a 320ms load shows its spinner at 300ms
    // and settles into empty/failed at 320ms, only the spinner renders until 800ms.
    app.press("role:button[Start mutex load]").unwrap();
    app.run_for(Duration::from_millis(320)).unwrap();
    assert!(
        app.screen()
            .matches("role:progressbar[Mutex loading…]")
            .unwrap()
    );
    app.press("role:button[Finish mutex empty]").unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(
        app.screen()
            .matches("role:progressbar[Mutex loading…]")
            .unwrap(),
        "spinner must stay held during 500ms minHold"
    );
    assert!(
        !app.shows("Mutex empty state"),
        "empty state must stay mutually exclusive with spinner during minHold"
    );
    app.run_for(Duration::from_millis(320)).unwrap();
    assert!(
        !app.screen()
            .matches("role:progressbar[Mutex loading…]")
            .unwrap()
    );
    assert!(app.shows("Mutex empty state"));

    // Same mutual exclusion for error state settling at 320ms.
    app.press("role:button[Start mutex load]").unwrap();
    app.run_for(Duration::from_millis(320)).unwrap();
    assert!(
        app.screen()
            .matches("role:progressbar[Mutex loading…]")
            .unwrap()
    );
    app.press("role:button[Finish mutex failed]").unwrap();
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(
        app.screen()
            .matches("role:progressbar[Mutex loading…]")
            .unwrap()
    );
    assert!(
        !app.shows("Mutex error state"),
        "error state must stay mutually exclusive with spinner during minHold"
    );
    app.run_for(Duration::from_millis(320)).unwrap();
    assert!(
        !app.screen()
            .matches("role:progressbar[Mutex loading…]")
            .unwrap()
    );
    assert!(app.shows("Mutex error state"));
}

#[test]
fn recall_search_blocks_keyboard_navigation_and_submit_during_initial_loading_hold() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("role:button[Open recall search]").unwrap();

    // Open RecallSearch: at 300ms showInitialLoading becomes true (starting 500ms minHold until
    // 800ms); at 320ms host.query('agent', 'list') resolves with Session Alpha and Session Beta.
    app.press("role:button[Open recall search]").unwrap();
    app.run_for(Duration::from_millis(350)).unwrap();

    // Results are hidden during minHold even though state() is ready and rows() is populated.
    assert!(
        !app.shows("Session Alpha"),
        "results must remain hidden while showInitialLoading holds the initial spinner"
    );

    // Pressing Down and Return during minHold must neither move selection nor open a hidden item.
    app.press_key("down").unwrap();
    app.press_key("return").unwrap();
    app.run_for(Duration::from_millis(40)).unwrap();
    assert!(
        !app.shows("Recall opened:sess-alpha") && !app.shows("Recall opened:sess-beta"),
        "keyboard navigation and submit must stay blocked while results are hidden"
    );

    // Once the 500ms minHold finishes (past 800ms), results appear with selection still at index 0.
    app.run_for(Duration::from_millis(460)).unwrap();
    assert!(app.shows("Session Alpha"));
    assert!(app.shows("Session Beta"));

    // Submitting now opens the first result (sess-alpha), proving Down did not move selection
    // while hidden.
    app.press_key("return").unwrap();
    app.wait_for("Recall opened:sess-alpha").unwrap();
}

#[test]
fn dialog_tracks_controlled_and_uncontrolled_native_escape_close() {
    use std::time::{Duration, SystemTime};
    let mut config = fixture(Os::MacOs, Idiom::Desktop);
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.wait_for("Modal gone").unwrap();

    // 1. Controlled WindowDialog registers modal tracking while open AND through its 150ms exit,
    // then releases cleanly once closed.
    app.press("role:button[Show modal]").unwrap();
    app.wait_for("Controlled modal").unwrap();
    assert!(
        app.shows("Modal mounted"),
        "controlled WindowDialog must register hasOpenModalSurface() === true"
    );
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(75)).unwrap();
    assert!(
        app.shows("Modal mounted"),
        "modal tracking must remain active while exit animation is still running"
    );
    app.run_for(Duration::from_millis(200)).unwrap();
    assert!(!app.shows("Controlled modal"));
    assert!(
        app.shows("Modal gone"),
        "controlled WindowDialog must release hasOpenModalSurface() once exit finishes"
    );

    // 2. Uncontrolled Layer 3 Dialog (no open prop, no Presence animation) closed natively via
    // Escape must release modal tracking on native onClose without unmounting its parent <If>.
    app.press("role:button[Open uncontrolled dialog]").unwrap();
    app.wait_for("Uncontrolled dialog").unwrap();
    assert!(
        app.shows("Modal mounted"),
        "uncontrolled Dialog must register hasOpenModalSurface() === true"
    );
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(400)).unwrap();
    assert!(!app.shows("Uncontrolled dialog"));
    assert!(app.shows("Uncontrolled closed:true"));
    assert!(
        app.shows("Modal gone"),
        "uncontrolled Dialog closed natively via Escape must release hasOpenModalSurface()"
    );
}
