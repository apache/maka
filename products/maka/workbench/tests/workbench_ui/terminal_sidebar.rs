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

use std::{path::Path, time::Duration};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct SidebarHost;

#[nsh_core::element::class]
impl SidebarHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start(font_scale: f32) -> nsh_testing::Headless {
    start_on(Os::MacOs, font_scale)
}

fn start_on(os: Os, font_scale: f32) -> nsh_testing::Headless {
    start_in(os, Idiom::Desktop, font_scale)
}

fn start_in(os: Os, idiom: Idiom, font_scale: f32) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(SidebarHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/terminal-sidebar.tsx")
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
    let viewport = Size::new(px(720.0), px(540.0));
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport,
        environment: Environment {
            os,
            idiom,
            font_scale,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(
            nsh_engine::Bundle::source(bundle.code)
                .with_capabilities_json(Some(r#"{"host":true}"#))
                .unwrap(),
        )
    })
    .unwrap();
    app.wait_for("id:open-shells").unwrap();
    app
}

fn button(name: &str) -> String {
    format!("role:button[{name}]")
}

fn press(app: &mut nsh_testing::Headless, name: &str) {
    let selector = button(name);
    app.wait_for(&selector).unwrap();
    app.press(&selector).unwrap();
}

fn click_canvas(app: &mut nsh_testing::Headless) {
    use nsh_core::prelude::point;
    app.drag_and_hold(
        "id:terminal-canvas",
        point(px(0.0), px(0.0)),
        Default::default(),
    )
    .unwrap();
    app.drop_held().unwrap();
}

fn shells(app: &mut nsh_testing::Headless, n: usize) {
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Starts: 1").unwrap();
    for index in 2..=n {
        press(app, "New terminal");
        app.wait_for(&format!("text:Starts: {index}")).unwrap();
    }
    app.wait_for("id:terminal-canvas").unwrap();
}

fn absent(app: &nsh_testing::Headless, selector: &str) {
    assert!(
        !app.screen().matches(selector).unwrap(),
        "{selector}: {:?}",
        app.screen().texts()
    );
}

fn gone(app: &mut nsh_testing::Headless, selector: &str) {
    app.wait_for_gone(selector, Duration::from_secs(3)).unwrap();
}

fn calls(
    app: &mut nsh_testing::Headless,
    method: &str,
) -> std::sync::mpsc::Receiver<serde_json::Value> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.host().handle(method, move |mut call| {
        tx.send(call.take_data()).unwrap();
    });
    rx
}

#[test]
fn a_starting_shell_waits_for_running_before_taking_keyboard_control() {
    let mut app = start(1.0);
    let leases = calls(&mut app, "acquire");
    app.press("id:hold-ready").unwrap();
    shells(&mut app, 1);
    app.wait_for("text:zsh · maka").unwrap();
    assert_eq!(leases.try_iter().count(), 0);
    app.press("id:resume").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached shell-1").unwrap();
    assert_eq!(leases.try_iter().count(), 1);
}

#[test]
fn switching_stage_tabs_keeps_terminal_alive_without_unmounting() {
    let mut app = start(1.0);
    let closed = calls(&mut app, "unwatchList");
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    // Switching to Files keeps the terminal mounted and its watchList active.
    app.press("id:files").unwrap();
    app.wait_for("text:Loading files…").unwrap();
    assert_eq!(closed.try_iter().count(), 0);
    // Switching back restores Terminal immediately with zero second start.
    app.press("role:tab[Terminal]").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    app.wait_for("text:Starts: 1").unwrap();
}

#[test]
fn either_terminal_exit_or_output_end_clears_a_live_control_refusal() {
    for output_first in [false, true] {
        let mut app = start(1.0);
        app.send_host_event("occupied", true.into()).unwrap();
        shells(&mut app, 1);
        app.wait_for("text:/already has a connected controller/")
            .unwrap();
        if output_first {
            app.send_host_event("end-output", serde_json::Value::Null)
                .unwrap();
        } else {
            app.press("id:natural").unwrap();
            app.wait_for("text:Exit 7").unwrap();
        }
        gone(&mut app, "text:/already has a connected controller/");
        absent(&app, "id:terminal-cursor");
    }
}

#[test]
fn a_terminal_exit_does_not_discard_an_output_read_failure() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.send_host_event("output", "invalid-encoding".into())
        .unwrap();
    let failure = "text:Could not read terminal output. Try reconnecting.";
    app.wait_for(failure).unwrap();
    app.press("id:natural").unwrap();
    app.wait_for("text:Exit 7").unwrap();
    assert!(app.screen().matches(failure).unwrap());
    assert!(app.screen().matches(&button("Retry")).unwrap());
}

#[test]
fn closing_the_terminal_section_stops_only_personal_ptys_and_falls_back() {
    let mut app = start(1.0);
    app.press("id:commands").unwrap();
    app.wait_for("text:cargo test").unwrap();
    shells(&mut app, 3);
    press(&mut app, "Close Terminal");
    app.wait_for("text:Stopped: shell-1,shell-2,shell-3")
        .unwrap();
    app.wait_for("text:cargo test").unwrap();
    absent(&app, &button("Close Terminal"));
    app.wait_for("text:Starts: 3").unwrap();
    assert!(app.screen().selected("role:tab[Agent commands]").unwrap());
    press(&mut app, "Close Agent commands");
    gone(&mut app, "id:agent-terminal-page");
}

#[test]
fn cmd_d_splits_pane_and_cmd_w_closes_only_active_pane_on_macos() {
    let mut app = start_on(Os::MacOs, 1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();

    // Split right via Cmd+D spawns a second pane inside the same tab.
    app.press_key("cmd+d").unwrap();
    app.wait_for("text:Starts: 2").unwrap();
    app.wait_for("id:terminal-toggle-zoom").unwrap();

    // Cmd+W must close ONLY the focused pane (shell-2), leaving shell-1 alive!
    app.press_key("cmd+w").unwrap();
    app.wait_for("text:Stopped: shell-2").unwrap();
    gone(&mut app, "id:terminal-toggle-zoom");
    app.wait_for("id:terminal-canvas").unwrap();
    absent(&app, "text:Stopped: shell-1,shell-2");
}

#[test]
fn cmd_f_opens_floating_find_bar_and_escape_closes_it() {
    let mut app = start_on(Os::MacOs, 1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();

    app.press_key("cmd+f").unwrap();
    app.wait_for("id:terminal-find-bar").unwrap();
    app.wait_for("id:terminal-find-input").unwrap();

    app.press_key("escape").unwrap();
    gone(&mut app, "id:terminal-find-bar");
}

#[test]
fn naturally_exited_non_zero_output_survives_with_restart_and_close_bar() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press("id:natural").unwrap();
    app.wait_for("id:terminal-exit-bar").unwrap();
    app.wait_for("text:Exit 7").unwrap();
    app.wait_for(&button("Restart")).unwrap();
    app.wait_for(&button("Close")).unwrap();
    press(&mut app, "Close");
    gone(&mut app, "id:terminal-page");
    absent(&app, "text:Stopped: shell-1");
}

#[test]
fn mod_w_closes_active_stage_tab_then_collapses_pane_on_macos() {
    let mut app = start_on(Os::MacOs, 1.0);
    app.press("id:commands").unwrap();
    app.wait_for("text:cargo test").unwrap();
    app.send_host_event("open-image", "data:image/png;base64,AA==".into())
        .unwrap();
    app.wait_for(&button("Close Original image")).unwrap();

    app.send_host_event("blocked", true.into()).unwrap();
    app.press_key("cmd+w").unwrap();
    app.wait_for(&button("Close Original image")).unwrap();
    app.send_host_event("blocked", false.into()).unwrap();

    app.press_key("cmd+w").unwrap();
    gone(&mut app, &button("Close Original image"));
    app.wait_for("text:cargo test").unwrap();

    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press_key("cmd+w").unwrap();
    app.wait_for("text:Stopped: shell-1").unwrap();
    gone(&mut app, &button("Close Terminal"));
    app.wait_for("text:cargo test").unwrap();

    app.press_key("cmd+w").unwrap();
    gone(&mut app, &button("Close workspace preview"));
}

#[test]
fn ctrl_w_keeps_terminal_word_delete_on_linux_and_windows_and_closes_when_unfocused() {
    for os in [Os::Linux, Os::Windows] {
        let mut app = start_on(os, 1.0);
        app.press("id:commands").unwrap();
        app.wait_for("text:cargo test").unwrap();
        shells(&mut app, 1);
        app.wait_for("id:terminal-cursor").unwrap();

        // While Terminal has focus, Ctrl+W stays with the shell instead of closing the tab.
        app.press_key("ctrl+w").unwrap();
        app.wait_for("text:Word delete reached shell-1").unwrap();
        app.wait_for(&button("Close Terminal")).unwrap();
        absent(&app, "text:Stopped: shell-1");

        // Once focus leaves Terminal, Ctrl+W closes the active tab and then collapses the pane.
        app.press_key("ctrl+shift+space").unwrap();
        app.press_key("ctrl+w").unwrap();
        app.wait_for("text:Stopped: shell-1").unwrap();
        gone(&mut app, &button("Close Terminal"));
        app.wait_for("text:cargo test").unwrap();

        app.press_key("ctrl+w").unwrap();
        gone(&mut app, &button("Close workspace preview"));
    }
}

#[test]
fn ctrl_w_does_not_close_stage_tab_in_terminal_idiom() {
    for os in [Os::Linux, Os::Windows] {
        let mut app = start_in(os, Idiom::Terminal, 1.0);
        app.press("id:commands").unwrap();
        app.wait_for("text:cargo test").unwrap();
        app.press_key("ctrl+w").unwrap();
        app.wait_for("text:cargo test").unwrap();
        app.wait_for(&button("Close Agent commands")).unwrap();
    }
}

#[test]
fn tool_card_opens_read_only_output_and_commands_stop_only_on_request() {
    let mut app = start(1.0);
    app.press("id:commands").unwrap();
    app.wait_for("id:agent-terminal-open-shell").unwrap();
    press(&mut app, "Open terminal print log");
    app.wait_for("text:pipeline output").unwrap();
    absent(&app, "id:terminal-cursor");
    press(&mut app, "Stop command…");
    press(&mut app, "Confirm stop terminal process");
    app.wait_for("text:Stopped: print log").unwrap();
    gone(&mut app, &button("Stop command…"));
    gone(&mut app, &button("Confirm stop terminal process"));
    press(&mut app, "Back to Agent commands");
    press(&mut app, "Open terminal cargo test");
    app.wait_for("id:terminal-canvas").unwrap();
    absent(&app, "id:terminal-cursor");
    app.wait_for(&button("Stop command…")).unwrap();
    press(&mut app, "Close Agent commands");
    gone(&mut app, "id:agent-terminal-page");
    absent(&app, "text:Stopped: print log,cargo test");
}

#[test]
fn hidden_shell_cleanup_does_not_unmount_the_command_inspector() {
    let mut app = start(1.0);
    shells(&mut app, 2);
    app.press("id:commands").unwrap();
    press(&mut app, "Open terminal cargo test");
    app.wait_for("id:terminal-canvas").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for("text:Stopped: shell-1,shell-2").unwrap();
    gone(&mut app, &button("Close Terminal"));
    app.wait_for(&button("Stop command…")).unwrap();
}

#[test]
fn dragging_in_a_focused_terminal_keeps_keyboard_control() {
    use nsh_core::prelude::point;

    let mut app = start(1.0);
    let controls = calls(&mut app, "control");
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.type_text("id:composer-input", "draft").unwrap();
    click_canvas(&mut app);
    app.press_key("enter").unwrap();
    app.wait_for("text:1: Enter reached shell-1").unwrap();
    let first = controls.try_recv().unwrap();

    app.drag(
        "id:terminal-canvas",
        point(px(48.), px(0.)),
        Default::default(),
    )
    .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:2: Enter reached shell-1").unwrap();
    let second = controls.try_recv().unwrap();
    assert_eq!(first["controller"], second["controller"]);
}

#[test]
fn refocusing_waits_for_the_previous_controller_and_preserves_new_input() {
    for phase in ["release", "close", "acquire", "failed-release"] {
        let mut app = start(1.0);
        app.send_host_event("controller-delay", phase.into())
            .unwrap();
        shells(&mut app, 1);
        app.wait_for("id:terminal-cursor").unwrap();
        for _ in 0..2 {
            app.type_text("id:composer-input", "draft").unwrap();
            click_canvas(&mut app);
        }
        app.press_key("enter").unwrap();
        absent(&app, "text:/already has a connected controller/");
        absent(&app, "text:1: Enter reached shell-1");
        app.send_host_event("controller-delay", serde_json::Value::Null)
            .unwrap();
        app.wait_for("text:1: Enter reached shell-1").unwrap();
    }
}

#[test]
fn a_refused_shell_recovers_control_via_retry_once_unoccupied() {
    let mut app = start(1.0);
    let leases = calls(&mut app, "acquire");
    let controls = calls(&mut app, "control");
    app.send_host_event("occupied", true.into()).unwrap();
    shells(&mut app, 1);
    app.wait_for("text:/already has a connected controller/")
        .unwrap();
    app.wait_for(&button("Retry")).unwrap();
    absent(&app, "id:terminal-cursor");
    assert_eq!(leases.try_iter().count(), 1);

    app.send_host_event("occupied", false.into()).unwrap();
    press(&mut app, "Retry");
    app.wait_for("id:terminal-cursor").unwrap();
    gone(&mut app, "text:/already has a connected controller/");
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached shell-1").unwrap();
    assert_eq!(leases.try_iter().count(), 1);
    assert_eq!(controls.try_recv().unwrap()["input"], "\x03");
}

#[test]
fn a_shell_that_exited_while_browsing_files_never_requests_a_stale_lease() {
    let mut app = start(1.0);
    let leases = calls(&mut app, "acquire");
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    assert_eq!(leases.try_iter().count(), 1);
    app.press("id:files").unwrap();
    app.wait_for("text:Loading files…").unwrap();
    app.press("id:natural").unwrap();
    app.press("role:tab[Terminal]").unwrap();
    app.wait_for("id:terminal-exit-bar").unwrap();
    app.wait_for("text:Exit 7").unwrap();
    assert_eq!(leases.try_iter().count(), 0);
    absent(&app, "text:/Active PTY is not available/");
    absent(&app, "id:terminal-cursor");
}

#[test]
fn a_new_lease_restores_the_view_size_only_if_the_remote_pty_changed() {
    let mut app = start(1.0);
    let resizes = calls(&mut app, "resize");
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    let local = resizes.try_iter().last().expect("measured size");
    let other = serde_json::json!({"cols": 120, "rows": 40});
    assert_ne!(local, other);
    for remote in [&other, &local] {
        app.press("id:commands").unwrap();
        app.wait_for("text:cargo test").unwrap();
        app.send_host_event("resize", remote.clone()).unwrap();
        app.press("role:tab[Terminal]").unwrap();
        app.wait_for("id:terminal-cursor").unwrap();
        let sizes: Vec<_> = resizes.try_iter().collect();
        if remote == &other {
            assert_eq!(sizes, std::slice::from_ref(&local));
        } else {
            assert!(sizes.is_empty(), "{sizes:?}");
        }
    }
}

#[test]
fn paste_is_filtered_and_an_interrupted_transfer_never_replays_on_a_new_lease() {
    use maka_plugin_core::terminal::{
        TerminalScreen, TerminalSize,
        input::{InputAction, encode_controller_actions},
    };
    use nsh_core::PasteEvent;
    use serde_json::json;

    let mut app = start(1.0);
    let controls = calls(&mut app, "control");
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.compose("id:terminal-canvas", "zhong").unwrap();
    assert_eq!(controls.try_iter().count(), 0);
    app.type_text("id:terminal-canvas", "中").unwrap();
    assert_eq!(controls.try_recv().unwrap()["input"], "中");
    app.press_key("left").unwrap();
    assert_eq!(controls.try_recv().unwrap()["input"], "\x1b[D");
    for text in ["\x03\x7f\u{9f}", "a\x03b\x1b[201~\t界\r\nz"] {
        app.paste("id:terminal-canvas", &PasteEvent::new(text))
            .unwrap();
    }
    assert_eq!(
        controls.try_recv().unwrap()["actions"],
        json!([{"type": "paste", "text": "ab\t界\rz"}])
    );
    app.press("id:pause").unwrap();
    app.paste("id:terminal-canvas", &PasteEvent::new("界".repeat(32000)))
        .unwrap();
    let mut first = controls.try_recv().unwrap();
    assert!(first.get("input").is_none());
    let actions: Vec<InputAction> = serde_json::from_value(first["actions"].take()).unwrap();
    let screen = TerminalScreen::new(TerminalSize::new(80, 24).unwrap());
    let encode = |bracketed| {
        encode_controller_actions(&actions, screen.input, screen.size, bracketed).unwrap()
    };
    let plain = encode(false);
    let framed = encode(true);
    assert!(plain.starts_with('界') && framed.len() <= 32768);
    assert_eq!(
        framed.replace("\x1b[201~\x1b[200~", ""),
        format!("\x1b[200~{plain}\x1b[201~")
    );
    app.press("id:commands").unwrap();
    app.wait_for("text:cargo test").unwrap();
    app.press("id:resume").unwrap();
    app.press("role:tab[Terminal]").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    click_canvas(&mut app);
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached shell-1").unwrap();
    let next = controls.try_recv().unwrap();
    assert_ne!(first["controller"], next["controller"]);
    assert_eq!(next["input"], "\x03");
    assert_eq!(controls.try_iter().count(), 0);
}

#[test]
fn an_existing_host_shell_wins_even_when_the_first_list_is_delayed() {
    let mut app = start(1.0);
    app.press("id:existing").unwrap();
    app.press("id:hold-list").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Starts: 0").unwrap();
    app.press("id:resume").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    app.wait_for("text:Starts: 0").unwrap();
}

#[test]
fn opening_waits_for_admission_and_for_recovery_without_a_duplicate_start() {
    for phase in ["id:hold-pending", "id:hold-recovery"] {
        let mut app = start(1.0);
        app.press(phase).unwrap();
        app.press("id:open-shells").unwrap();
        app.wait_for("text:Starts: 0").unwrap();
        app.press("id:resume").unwrap();
        app.wait_for("text:Starts: 1").unwrap();
        app.wait_for("id:terminal-cursor").unwrap();
    }
}

#[test]
fn closing_a_shell_listed_before_its_start_receipt_does_not_reopen_it() {
    let mut app = start(1.0);
    app.press("id:hold-receipt").unwrap();
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    press(&mut app, "Close Terminal");
    app.press("id:resume").unwrap();
    app.wait_for("text:Stopped: shell-1").unwrap();
    gone(&mut app, &button("Close Terminal"));
}

#[test]
fn a_manual_start_after_a_list_failure_restores_observation_and_keyboard_control() {
    let mut app = start(1.0);
    app.send_host_event("list-offline", true.into()).unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Could not load terminals. Refresh to try again.")
        .unwrap();
    app.send_host_event("list-offline", false.into()).unwrap();
    press(&mut app, "New terminal");
    app.wait_for("text:Starts: 1").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached shell-1").unwrap();
}

#[test]
fn agent_pty_accepts_input_only_while_awaiting_handover() {
    use serde_json::json;

    let mut app = start(1.0);
    let leases = calls(&mut app, "acquire");
    let controls = calls(&mut app, "control");

    // 1. Opening a normal running Agent PTY stays read-only with no acquire.
    app.send_host_event("open-agent-terminal", json!("cargo test"))
        .unwrap();
    app.wait_for("id:terminal-canvas").unwrap();
    assert_eq!(leases.try_iter().count(), 0);
    absent(&app, "id:terminal-cursor");

    // 2. When live watch reports awaitingInput (e.g., SecretPrompt), the Agent PTY acquires
    // a controller lease, becomes writable, and forwards user keystrokes.
    app.send_host_event(
        "agent-awaiting",
        json!({ "ref": "cargo test", "awaitingInput": { "kind": "secret_prompt" } }),
    )
    .unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    assert_eq!(leases.try_iter().count(), 1);
    app.type_text("id:terminal-canvas", "s3cr3t").unwrap();
    app.press_key("enter").unwrap();
    let mut forwarded = String::new();
    while let Ok(ctrl) = controls.try_recv() {
        if let Some(text) = ctrl["input"].as_str() {
            forwarded.push_str(text);
        }
    }
    assert!(
        forwarded.contains("s3cr3t"),
        "expected handover keystrokes to reach terminal control, got {forwarded:?}"
    );
    app.wait_for("text:1: Enter reached cargo test").unwrap();

    // 3. Clearing awaitingInput (!ECHO -> ECHO recovery) releases control back to read-only.
    app.send_host_event("agent-awaiting", json!({ "ref": "cargo test" }))
        .unwrap();
    gone(&mut app, "id:terminal-cursor");
    assert_eq!(leases.try_iter().count(), 0);
}

#[test]
fn a_failed_auto_start_waits_for_manual_retry() {
    let mut app = start(1.0);
    app.press("id:fail-start").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:/Start failed/").unwrap();
    app.wait_for("text:Starts: 1").unwrap();
    press(&mut app, "New terminal");
    app.wait_for("text:Starts: 2").unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
}

#[test]
fn a_failed_stop_keeps_the_shell_for_retry() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press("id:fail").unwrap();
    press(&mut app, "Close zsh · maka");
    app.wait_for("text:/Stop failed/").unwrap();
    app.wait_for("id:terminal-canvas").unwrap();
    press(&mut app, "Close zsh · maka");
    app.wait_for("text:Stopped: shell-1").unwrap();
    gone(&mut app, &button("Close Terminal"));
}

#[test]
fn a_section_close_joins_an_in_flight_shell_close_and_hides_the_last_page() {
    let mut app = start(1.0);
    shells(&mut app, 2);
    app.press("id:pause").unwrap();
    app.press_key("cmd+w").unwrap();
    app.wait_for("text:Stopped: shell-2").unwrap();
    press(&mut app, "Close Terminal");
    app.press("id:resume").unwrap();
    gone(&mut app, &button("Close Terminal"));
    app.wait_for("text:Stopped: shell-2,shell-1").unwrap();
}

#[test]
fn a_returned_stop_with_unconfirmed_cleanup_preserves_the_exit_and_error() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press("id:cleanup").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for("text:Could not complete the terminal command. Cleanup unconfirmed")
        .unwrap();
    app.wait_for("text:Stopped: shell-1").unwrap();
}

#[test]
fn hidden_find_bar_closes_on_tab_switch_and_never_hijacks_escape() {
    let mut app = start_on(Os::MacOs, 1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press_key("cmd+f").unwrap();
    app.wait_for("id:terminal-find-bar").unwrap();

    // Switching away while FindBar has focus (canvas blurred) must close FindBar immediately
    // so hidden FindBar keybindings never hijack Escape/Shift+Enter on other tabs.
    app.press("id:files").unwrap();
    app.wait_for("text:Loading files…").unwrap();
    gone(&mut app, "id:terminal-find-bar");
}

#[test]
fn failed_restart_preserves_exited_pane_and_successful_restart_replaces_in_place() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press("id:natural").unwrap();
    app.wait_for("id:terminal-exit-bar").unwrap();
    app.wait_for("text:Exit 7").unwrap();

    // If replacement start fails, the exited pane and its error bar must survive.
    app.press("id:fail-start").unwrap();
    press(&mut app, "Restart");
    app.wait_for("text:/Start failed/").unwrap();
    app.wait_for("id:terminal-exit-bar").unwrap();
    app.wait_for("text:Exit 7").unwrap();

    // Retrying Restart replaces the exited pane in-place with one clean live shell (no duplicate tab).
    press(&mut app, "Restart");
    app.wait_for("id:terminal-cursor").unwrap();
    gone(&mut app, "id:terminal-exit-bar");
    assert!(app.screen().matches("id:terminal-canvas").unwrap());
}

#[test]
fn closing_during_in_flight_start_stops_launched_pty_without_orphan() {
    let mut app = start_on(Os::MacOs, 1.0);
    app.press("id:hold-start").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Starts: 1").unwrap();

    // Cmd+W while the initial start is still in flight must wait and stop the launched PTY.
    app.press_key("cmd+w").unwrap();
    app.press("id:resume").unwrap();
    app.wait_for("text:Stopped: shell-1").unwrap();
    gone(&mut app, &button("Close Terminal"));
}

#[test]
fn running_foreground_command_requires_confirmation_across_cmd_w_and_tab_close() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let mut app = start_on(Os::MacOs, 1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();

    // Emit OSC 133;C to mark a running foreground command.
    app.send_host_event(
        "output",
        serde_json::json!(STANDARD.encode("\x1b]133;C\x07")),
    )
    .unwrap();

    // Cmd+W must ask for confirmation instead of silently killing the command.
    app.press_key("cmd+w").unwrap();
    app.wait_for("text:Close running terminal?").unwrap();
    press(&mut app, "Cancel");
    gone(&mut app, "text:Close running terminal?");
    absent(&app, "text:Stopped: shell-1");

    // Closing via the secondary shell tab × must hit the exact same unified confirmation.
    press(&mut app, "Close zsh · maka");
    app.wait_for("text:Close running terminal?").unwrap();
    press(&mut app, "Cancel");
    gone(&mut app, "text:Close running terminal?");
    absent(&app, "text:Stopped: shell-1");

    // Closing via the Stage top-bar Close Terminal button (even after switching to Files)
    // must also hit the exact same unified confirmation before stopping the running shell.
    app.press("id:files").unwrap();
    app.wait_for("text:Loading files…").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for("text:Close running terminal?").unwrap();
    press(&mut app, "Close");
    app.wait_for("text:Stopped: shell-1").unwrap();
    gone(&mut app, &button("Close Terminal"));
}

#[test]
fn open_find_bar_does_not_hijack_escape_when_focus_is_outside_terminal() {
    let mut app = start_on(Os::MacOs, 1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();

    app.press_key("cmd+f").unwrap();
    app.wait_for("id:terminal-find-bar").unwrap();

    // Move focus to an external composer input while FindBar remains visibly open on the right.
    app.type_text("id:composer-input", "draft").unwrap();
    // Pressing Escape and Shift+Enter while focus is in the external composer must NOT be hijacked
    // by the open FindBar.
    app.press_key("escape").unwrap();
    app.press_key("shift+enter").unwrap();
    app.wait_for("id:terminal-find-bar").unwrap();

    // Closing via the FindBar's own close button still works cleanly.
    app.press("id:terminal-find-close").unwrap();
    gone(&mut app, "id:terminal-find-bar");
}

#[test]
fn restart_with_failed_start_receipt_preserves_original_exited_pane() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    app.press("id:natural").unwrap();
    app.wait_for("id:terminal-exit-bar").unwrap();
    app.wait_for("text:Exit 7").unwrap();

    // Real Host pty::spawn failure returns a normal ResourceUpdate with status === 'failed'.
    app.send_host_event("failed-start-receipt", true.into())
        .unwrap();
    press(&mut app, "Restart");
    app.wait_for("text:Starts: 2").unwrap();
    // Original exited pane (Exit 7) must remain intact instead of being replaced by the failed shell.
    app.wait_for("id:terminal-exit-bar").unwrap();
    app.wait_for("text:Exit 7").unwrap();
}

#[test]
fn terminal_pointer_tracks_the_rendered_grid_and_shift_bypasses_for_selection() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use nsh_core::prelude::point;
    use serde_json::json;

    let mut app = start(1.0);
    let controls = calls(&mut app, "control");
    shells(&mut app, 1);
    app.wait_for("id:terminal-cursor").unwrap();
    let output = |app: &mut nsh_testing::Headless, data: &str| {
        app.send_host_event("output", json!(STANDARD.encode(data)))
            .unwrap();
    };
    let actions = || {
        let mut out = Vec::new();
        for mut control in controls.try_iter() {
            if let Some(arr) = control["actions"].as_array_mut() {
                out.append(arr);
            }
        }
        out
    };

    // Enable SGR any-motion mouse tracking (?1003;1006h).
    output(&mut app, "\x1b[?1003;1006h");
    click_canvas(&mut app);
    let pressed = actions();
    assert!(
        pressed
            .iter()
            .any(|a| a["type"] == "mouse" && a["event"] == "press"),
        "expected SGR mouse press event: {pressed:?}"
    );
    assert!(
        pressed
            .iter()
            .any(|a| a["type"] == "mouse" && a["event"] == "release"),
        "expected SGR mouse release event: {pressed:?}"
    );

    // Shift+drag must bypass TUI mouse tracking so the user can always select text in TUI apps.
    app.hold_keys("shift", true).unwrap();
    app.drag_and_hold(
        "id:terminal-canvas",
        point(px(40.), px(0.)),
        Default::default(),
    )
    .unwrap();
    app.drop_held().unwrap();
    app.hold_keys("shift", false).unwrap();
    assert!(
        actions().is_empty(),
        "Shift+drag must bypass TUI mouse reporting"
    );

    // Disabling SGR mouse tracking stops reporting immediately.
    output(&mut app, "\x1b[?1003l");
    click_canvas(&mut app);
    assert!(actions().is_empty());
}

#[test]
fn live_and_retained_views_have_the_same_cells_geometry_and_cursor() {
    use maka_plugin_core::terminal::{MouseTracking, TerminalSize};
    use maka_process::terminal::{Screen, display::View};

    let mut screen = Screen::new(TerminalSize::new(12, 2).unwrap());
    screen
        .write("history\r\n\x1b[31mA界e\u{301}B\r\n\x1b[0mend\x1b[?1002h\x1b[?25l")
        .unwrap();
    let display = screen.display();
    let capture = |view: View<'_>| {
        let mut scratch = String::new();
        let mut lines = Vec::new();
        let mut cell_lines = Vec::new();
        for index in 0..view.line_count() {
            let mut runs = Vec::new();
            view.visit_line(index, &mut scratch, |text, style| {
                runs.push((text.to_owned(), style.clone()))
            });
            lines.push(runs);
            let mut cells = Vec::new();
            view.visit_line_cells(index, &mut scratch, |col, width, grapheme, style| {
                cells.push((col, width, grapheme.to_owned(), style.clone()))
            });
            cell_lines.push(cells);
        }
        (
            view.size(),
            view.cursor(),
            view.input_modes(),
            view.mouse_tracking(),
            lines,
            cell_lines,
        )
    };
    let live = capture(View::Live(&screen));
    assert_eq!(live, capture(View::Settled(&display)));
    assert_eq!(live.3, MouseTracking::Drag);
    assert!(!live.1.visible);
}

#[test]
fn pr8_wave4_selected_shell_tab_single_layer_and_terminal_scroll_pill_radius() {
    use nsh_core::prelude::point;

    // 1. Selected shell tab paints its selection fill once on the outer container,
    //    with the inner tab <Button> staying transparent (no double states.selected tint).
    let mut single = start(1.0);
    shells(&mut single, 1);
    single.wait_for("id:shell-tab-term-1").unwrap();
    let single_outer = single
        .screen()
        .view_style("id:shell-tab-term-1")
        .unwrap()
        .expect("single selected shell tab outer style");
    assert!(
        single_outer.background_color.is_some(),
        "selected shell tab outer View must have selection background"
    );
    let single_inner = single
        .screen()
        .view_style("role:button[zsh · maka]")
        .unwrap()
        .expect("single selected shell tab inner button style");
    assert_eq!(
        single_inner.background_color, None,
        "selected shell tab inner Button must keep transparent background so states.selected is not double-layered"
    );

    // 2. Terminal idiom Scroll-to-bottom floating pill must square its borderRadius to 0.
    let mut term = start_in(Os::Linux, Idiom::Terminal, 1.0);
    shells(&mut term, 1);
    term.wait_for("id:terminal-cursor").unwrap();
    // Emit 60 lines of output so the terminal accumulates scrollback history.
    let lines_b64 = "bGluZSB0ZXN0IHNjcm9sbGJhY2shIQ0K".repeat(60);
    term.send_host_event("output", serde_json::json!(lines_b64))
        .unwrap();
    // Scroll up into history via wheel so scrollOffset() > 0 mounts id:terminal-scroll-bottom.
    for _ in 0..5 {
        let _ = term.wheel("id:terminal-canvas", point(px(0.0), px(120.0)));
        if term
            .screen()
            .matches("id:terminal-scroll-bottom")
            .unwrap_or(false)
        {
            break;
        }
        let _ = term.wheel("id:terminal-canvas", point(px(0.0), px(-120.0)));
        if term
            .screen()
            .matches("id:terminal-scroll-bottom")
            .unwrap_or(false)
        {
            break;
        }
    }
    term.wait_for("id:terminal-scroll-bottom").unwrap();
    let pill_style = term
        .screen()
        .view_style("id:terminal-scroll-bottom")
        .unwrap()
        .expect("terminal-scroll-bottom view style");
    assert_eq!(
        pill_style.corner_radii,
        [px(0.0); 4],
        "Terminal Scroll-to-bottom floating pill must use 0 corner radii in Terminal idiom, got {:?}",
        pill_style.corner_radii
    );
}
