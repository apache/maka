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
            os: Os::MacOs,
            idiom: Idiom::Desktop,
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

fn shells(app: &mut nsh_testing::Headless, n: usize) {
    app.press("id:open-shells").unwrap();
    app.wait_for(&button("Shell 1")).unwrap();
    for index in 2..=n {
        press(app, "New terminal");
        app.wait_for(&button(&format!("Shell {index}"))).unwrap();
    }
    app.wait_for("id:terminal-body").unwrap();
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

#[test]
fn an_existing_host_shell_wins_even_when_the_first_list_is_delayed() {
    let mut app = start(1.0);
    app.press("id:existing").unwrap();
    app.press("id:hold-list").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Starting shell…").unwrap();
    absent(&app, &button("New terminal"));
    assert!(!app.screen().texts().contains(&"/work/maka"));
    app.wait_for("text:Starts: 0").unwrap();
    app.press("id:resume").unwrap();
    app.wait_for(&button("Shell 1")).unwrap();
    app.wait_for("text:ok").unwrap();
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached existing").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Starts: 0").unwrap();
    absent(&app, &button("Shell 2"));
}

#[test]
fn opening_waits_for_admission_and_for_recovery_without_a_duplicate_start() {
    for phase in ["pending", "recovery", "start"] {
        let mut app = start(1.0);
        app.press(&format!("id:hold-{phase}")).unwrap();
        app.press("id:open-shells").unwrap();
        if phase == "recovery" {
            app.wait_for("text:Checking terminal command status…")
                .unwrap();
        } else {
            app.wait_for("text:Starting shell…").unwrap();
            absent(&app, &button("New terminal"));
        }
        app.press("id:open-shells").unwrap();
        app.wait_for(if phase == "start" {
            "text:Starts: 1"
        } else {
            "text:Starts: 0"
        })
        .unwrap();
        absent(&app, &button("Shell 1"));
        app.press("id:resume").unwrap();
        app.wait_for(&button("Shell 1")).unwrap();
        app.wait_for("text:Starts: 1").unwrap();
    }
}

#[test]
fn leaving_or_closing_before_the_snapshot_cancels_the_launch() {
    for action in ["commands", "close", "switch-session"] {
        let mut app = start(1.0);
        app.press("id:hold-list").unwrap();
        app.press("id:open-shells").unwrap();
        app.wait_for("text:Starting shell…").unwrap();
        if action == "close" {
            press(&mut app, "Close Terminal");
        } else {
            app.press(&format!("id:{action}")).unwrap();
        }
        gone(&mut app, "id:shell-strip");
        app.press("id:resume").unwrap();
        if action == "commands" {
            app.wait_for("text:cargo test").unwrap();
        } else {
            gone(&mut app, "id:terminal-page");
        }
        if action == "switch-session" {
            app.press("id:switch-session").unwrap();
        }
        app.wait_for("text:Starts: 0").unwrap();
        shells(&mut app, 1);
        app.wait_for("text:Starts: 1").unwrap();
    }
}

#[test]
fn closing_a_shell_listed_before_its_start_receipt_does_not_reopen_it() {
    let mut app = start(1.0);
    app.press("id:hold-receipt").unwrap();
    shells(&mut app, 1);
    press(&mut app, "Close Shell 1");
    app.press("id:resume").unwrap();
    app.wait_for("text:Stopped: shell-1").unwrap();
    gone(&mut app, "id:terminal-page");
    app.wait_for("text:Starts: 1").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for(&button("Shell 2")).unwrap();
    app.wait_for("text:Starts: 2").unwrap();
}

#[test]
fn a_failed_auto_start_waits_for_manual_retry() {
    let mut app = start(1.0);
    app.press("id:fail-start").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for("text:Could not complete the terminal command. Start failed")
        .unwrap();
    app.wait_for(&button("New terminal")).unwrap();
    press(&mut app, "Refresh");
    app.wait_for("text:Starts: 1").unwrap();
    absent(&app, &button("Shell 1"));
    press(&mut app, "New terminal");
    app.wait_for(&button("Shell 1")).unwrap();
    app.wait_for("text:Starts: 2").unwrap();
}

#[test]
fn shell_numbers_and_selection_survive_arbitrary_close_order() {
    let mut app = start(1.0);
    shells(&mut app, 4);
    press(&mut app, "Close Shell 2");
    gone(&mut app, &button("Shell 2"));
    assert!(app.screen().selected(&button("Shell 4")).unwrap());
    press(&mut app, "Close Shell 4");
    gone(&mut app, &button("Shell 4"));
    assert!(app.screen().selected(&button("Shell 3")).unwrap());
    press(&mut app, "Close Shell 3");
    gone(&mut app, &button("Shell 3"));
    assert!(app.screen().selected(&button("Shell 1")).unwrap());
    press(&mut app, "Close Shell 1");
    app.wait_for("text:Stopped: shell-2,shell-4,shell-3,shell-1")
        .unwrap();
    gone(&mut app, "id:terminal-page");
    app.wait_for("text:View output").unwrap();
    app.wait_for("text:Starts: 4").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for(&button("Shell 5")).unwrap();
    app.wait_for("text:Starts: 5").unwrap();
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
    assert!(app.screen().selected(&button("Agent commands")).unwrap());
    press(&mut app, "Close Agent commands");
    gone(&mut app, "id:terminal-page");
}

#[test]
fn scaled_terminal_takes_the_body_and_routes_shortcuts_only_when_focused() {
    let mut app = start(1.5);
    shells(&mut app, 1);
    app.wait_for("text:Terminal").unwrap();
    app.wait_for("text:ok").unwrap();
    app.wait_for("text:界").unwrap();
    let rect = |id: &str| app.screen().layout(id).unwrap().unwrap().bounds;
    let wide = rect("text:界");
    let accent = rect("text:e\u{301}");
    let after = rect("text:ok");
    assert!(
        (wide.origin.y.0 - after.origin.y.0).abs() < 1.,
        "{wide:?} {after:?}"
    );
    let prefix = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == "Terminal "))
        .unwrap()
        .bounds;
    let cell = prefix.size.width.0 / 9.;
    assert!(cell > 8.);
    let foreground = app.screen().span_style("text:ok").unwrap().color;
    app.wait_until("focused cursor block", Duration::from_secs(3), |screen| {
        screen
            .view_style("id:terminal-cursor")
            .unwrap()
            .is_some_and(|style| {
                style.effective_opacity == 1.0
                    && style.background_color == Some((foreground.0 & !255) | 153)
            })
            && screen
                .layout("id:terminal-cursor")
                .unwrap()
                .is_some_and(|cursor| !cursor.hidden)
    })
    .unwrap();
    let cursor = app
        .screen()
        .layout("id:terminal-cursor")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        (cursor.size.width.0 - cell).abs() < 1.0
            && (cursor.origin.x.0 - prefix.origin.x.0 - 14.0 * cell).abs() < 1.5
            && cursor.origin.y.0 <= after.origin.y.0 + 1.0
            && cursor.origin.y.0 + cursor.size.height.0 > after.origin.y.0,
        "focused cursor must cover the next cell: {cursor:?} {after:?}"
    );
    for (center, column) in [
        (wide.origin.x.0 + wide.size.width.0 / 2., 10.),
        (accent.origin.x.0 + accent.size.width.0 / 2., 11.5),
        (after.origin.x.0, 12.),
    ] {
        assert!(
            (center - prefix.origin.x.0 - column * cell).abs() < 1.5,
            "{prefix:?} {wide:?} {accent:?} {after:?}"
        );
    }
    let height = |id: &str| {
        app.screen()
            .layout(id)
            .unwrap()
            .unwrap()
            .bounds
            .size
            .height
            .0
    };
    let page = height("id:terminal-page");
    let body = height("id:terminal-body");
    let strip = height("id:shell-strip");
    assert!(
        body > page * 0.8 && (page - body - strip - 20.).abs() < 2.,
        "page={page}, body={body}, strip={strip}"
    );
    for name in [
        "Focus terminal input",
        "Release input",
        "Copy visible terminal",
        "Stop terminal process",
        "Agent terminals",
        "Agent commands",
    ] {
        absent(&app, &button(name));
    }
    for text in ["Release input", "exec \"$SHELL\" -l", "Agent", "Copy"] {
        absent(&app, &format!("text:{text}"));
    }
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached shell-1").unwrap();
    app.press_key("ctrl+shift+space").unwrap();
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Workbench interrupt").unwrap();
}

#[test]
fn naturally_exited_output_survives_until_dismissal_without_a_stop() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.press("id:natural").unwrap();
    app.wait_for("text:failed · Exit 7").unwrap();
    app.wait_for("text:ok").unwrap();
    press(&mut app, "Close Shell 1");
    gone(&mut app, "id:terminal-page");
    absent(&app, "text:Stopped: shell-1");
    app.wait_for("text:Starts: 1").unwrap();
    app.press("id:open-shells").unwrap();
    app.wait_for(&button("Shell 2")).unwrap();
    app.wait_for("text:Starts: 2").unwrap();
    absent(&app, &button("Shell 1"));
}

#[test]
fn a_failed_stop_keeps_the_shell_for_retry() {
    let mut app = start(1.0);
    shells(&mut app, 2);
    app.press("id:fail").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for("text:Stopped: shell-2").unwrap();
    app.wait_for("text:Could not complete the terminal command. Stop failed")
        .unwrap();
    assert!(app.screen().selected(&button("Shell 1")).unwrap());
    press(&mut app, "Close Shell 1");
    app.wait_for("text:Stopped: shell-2,shell-1").unwrap();
    gone(&mut app, "id:terminal-page");
}

#[test]
fn tool_card_opens_read_only_output_and_commands_stop_only_on_request() {
    let mut app = start(1.0);
    app.wait_for("text:View output").unwrap();
    app.press("text:View output").unwrap();
    app.wait_for("text:ok").unwrap();
    absent(&app, &button("Stop command…"));
    absent(&app, "id:shell-strip");
    absent(&app, "id:terminal-cursor");
    assert!(
        !app.screen()
            .layout_nodes()
            .iter()
            .any(|n| n.kind == nsh_core::ViewKind::Input)
    );
    press(&mut app, "Back to Agent commands");
    press(&mut app, "Open terminal print log");
    app.wait_for("text:pipeline output").unwrap();
    assert_eq!(
        app.screen().in_selectable_view("text:pipeline output"),
        Ok(true)
    );
    press(&mut app, "Stop command…");
    press(&mut app, "Confirm stop terminal process");
    app.wait_for("text:Stopped: print log").unwrap();
    gone(&mut app, &button("Stop command…"));
    press(&mut app, "Back to Agent commands");
    press(&mut app, "Open terminal cargo test");
    app.wait_for(&button("Stop command…")).unwrap();
    press(&mut app, "Close Agent commands");
    gone(&mut app, "id:terminal-page");
    absent(&app, "text:Stopped: print log,cargo test");
}

#[test]
fn closing_an_active_middle_shell_selects_its_right_neighbor_and_never_recycles_numbers() {
    let mut app = start(1.0);
    shells(&mut app, 3);
    press(&mut app, "Shell 2");
    press(&mut app, "Close Shell 2");
    gone(&mut app, &button("Shell 2"));
    assert!(app.screen().selected(&button("Shell 3")).unwrap());
    press(&mut app, "New terminal");
    app.wait_for(&button("Shell 4")).unwrap();
    press(&mut app, "Close workspace preview");
    gone(&mut app, "id:terminal-page");
    app.press("id:open-shells").unwrap();
    app.wait_for(&button("Shell 4")).unwrap();
    absent(&app, &button("Shell 2"));
    app.wait_for("text:Stopped: shell-2").unwrap();
}

#[test]
fn hidden_shell_cleanup_does_not_unmount_the_command_inspector() {
    let mut app = start(1.0);
    shells(&mut app, 2);
    app.press("id:commands").unwrap();
    press(&mut app, "Open terminal cargo test");
    app.wait_for("text:ok").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for("text:Stopped: shell-1,shell-2").unwrap();
    gone(&mut app, &button("Close Terminal"));
    app.wait_for("text:ok").unwrap();
    app.wait_for(&button("Stop command…")).unwrap();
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
    let live = View::Live(&screen);
    let settled = View::Settled(&display);
    assert_eq!(live.line_count(), 3);
    assert_eq!(live.line_count(), settled.line_count());
    assert_eq!(live.size(), settled.size());
    assert_eq!(live.cursor(), settled.cursor());
    assert!(!live.cursor().visible);
    assert_eq!(live.mouse_tracking(), MouseTracking::Drag);
    assert_eq!(live.mouse_tracking(), settled.mouse_tracking());
    for (index, expected) in ["history", "A界e\u{301}B", "end", ""]
        .into_iter()
        .enumerate()
    {
        let read = |view: View<'_>| {
            let mut cells = Vec::new();
            view.visit_line(index, &mut String::new(), |text, style| {
                cells.extend(text.chars().map(|ch| (ch, style.clone())))
            });
            cells
        };
        let cells = read(live);
        assert_eq!(cells, read(settled));
        assert_eq!(
            cells.iter().map(|(c, _)| c).collect::<String>().trim_end(),
            expected
        );
    }
}

#[test]
fn a_section_close_joins_an_in_flight_shell_close_and_hides_the_last_page() {
    let mut app = start(1.0);
    shells(&mut app, 2);
    app.press("id:pause").unwrap();
    press(&mut app, "Close Shell 1");
    app.wait_for("text:Stopped: shell-1").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for(&button("Shell 1")).unwrap();
    app.press("id:resume").unwrap();
    gone(&mut app, "id:terminal-page");
    app.wait_for("text:Stopped: shell-1,shell-2").unwrap();
    app.wait_for("text:View output").unwrap();
}

#[test]
fn a_returned_stop_with_unconfirmed_cleanup_preserves_the_exit_and_error() {
    let mut app = start(1.0);
    shells(&mut app, 1);
    app.press("id:cleanup").unwrap();
    press(&mut app, "Close Terminal");
    app.wait_for("text:Could not complete the terminal command. Cleanup unconfirmed")
        .unwrap();
    app.wait_for("text:cancelled · Exit 0").unwrap();
    press(&mut app, "Close Shell 1");
    gone(&mut app, "id:terminal-page");
    app.wait_for("text:Stopped: shell-1").unwrap();
}

#[test]
fn terminal_pointer_tracks_the_rendered_grid_only_while_writable_and_reporting() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use nsh_core::geometry::point;
    use serde_json::json;

    let mut app = start(1.5);
    let (tx, controls) = std::sync::mpsc::channel();
    app.host().handle("control", move |mut call| {
        tx.send(call.take_data()).unwrap();
    });
    shells(&mut app, 1);
    app.wait_for("text:ok").unwrap();
    let output = |app: &mut nsh_testing::Headless, data: &str| {
        app.send_host_event("output", json!(STANDARD.encode(data)))
            .unwrap();
    };
    const POINTER: &str = "id:terminal-pointer";
    absent(&app, POINTER);
    output(&mut app, "\x1b[?1003;1006h");
    app.wait_for(POINTER).unwrap();
    app.wait_for("id:terminal-cursor").unwrap();
    let overlay = app.screen().layout(POINTER).unwrap().unwrap();
    let cursor = app
        .screen()
        .layout("id:terminal-cursor")
        .unwrap()
        .unwrap()
        .bounds;
    let center = overlay.bounds.center();
    let offset = center - cursor.origin;
    let x = 14 + (offset.x.0 / cursor.size.width.0).floor() as i32;
    let y = 23 + (offset.y.0 / cursor.size.height.0).floor() as i32;
    let actions = || {
        let mut actions = Vec::new();
        for mut control in controls.try_iter() {
            assert!(control.get("input").is_none(), "{control}");
            assert_eq!(control["controller"]["target"]["ref"], "shell-1");
            actions.append(control["actions"].as_array_mut().unwrap());
        }
        actions
    };
    app.hold_keys("alt+shift", true).unwrap();
    app.drag_and_hold(
        POINTER,
        point(px(0.), -cursor.size.height * 2.),
        Default::default(),
    )
    .unwrap();
    let drag = actions();
    assert_eq!(
        drag.first(),
        Some(
            &json!({"type":"mouse","event":"press","x":x,"y":y,"button":"left","modifiers":["alt","shift"]})
        ),
        "{drag:?}"
    );
    assert_eq!(
        drag.last(),
        Some(
            &json!({"type":"mouse","event":"move","x":x,"y":y-2,"button":"left","modifiers":["alt","shift"]})
        ),
        "{drag:?}"
    );
    assert!(drag[1..].iter().all(|event| event["event"] == "move"));
    app.drop_held().unwrap();
    app.hold_keys("alt+shift", false).unwrap();
    app.hover(POINTER).unwrap();
    app.hover(POINTER).unwrap();
    app.right_click(POINTER).unwrap();
    app.hold_keys("ctrl", true).unwrap();
    for dy in [-0.5, -0.5, 1.0] {
        app.wheel("id:terminal-body", point(px(0.), cursor.size.height * dy))
            .unwrap();
    }
    app.hold_keys("ctrl", false).unwrap();
    assert_eq!(
        json!(actions()),
        json!([
            {"type":"mouse","event":"release","x":x,"y":y-2,"button":"left","modifiers":["alt","shift"]},
            {"type":"mouse","event":"move","x":x,"y":y,"modifiers":[]},
            {"type":"mouse","event":"press","x":x,"y":y,"button":"right","modifiers":[]},
            {"type":"mouse","event":"release","x":x,"y":y,"button":"right","modifiers":[]},
            {"type":"mouse","event":"scroll","x":x,"y":y,"direction":"up","modifiers":["ctrl"]},
            {"type":"mouse","event":"scroll","x":x,"y":y,"direction":"down","modifiers":["ctrl"]},
        ])
    );
    let inactive = |app: &mut nsh_testing::Headless| {
        gone(app, POINTER);
        app.press("text:ok").unwrap();
        app.hover("text:ok").unwrap();
        app.wheel("text:ok", point(px(0.), px(54.))).unwrap();
        assert_eq!(controls.try_iter().next(), None);
    };
    output(&mut app, "\x1b[?1003l");
    inactive(&mut app);
    output(&mut app, "\x1b[?1002h");
    app.wait_for(POINTER).unwrap();
    app.hover(POINTER).unwrap();
    assert!(actions().is_empty());
    output(&mut app, "\x1b[?1006l");
    inactive(&mut app);
    output(&mut app, "\x1b[?1006h");
    app.wait_for(POINTER).unwrap();
    app.press("id:natural").unwrap();
    app.wait_for("text:failed · Exit 7").unwrap();
    inactive(&mut app);
}

#[test]
fn sidebar_prewarms_terminal_list_and_starts_at_measured_size() {
    let mut app = start(1.0);
    let (wl_tx, watch_lists) = std::sync::mpsc::channel();
    app.host().handle("watchList", move |mut call| {
        wl_tx.send(call.take_data()).unwrap();
    });
    let (start_tx, starts) = std::sync::mpsc::channel();
    app.host().handle("start", move |mut call| {
        start_tx.send(call.take_data()).unwrap();
    });
    app.press("id:open-launchpad").unwrap();
    app.wait_for("text:Terminal").unwrap();
    assert_eq!(watch_lists.try_iter().count(), 1);
    assert_eq!(starts.try_iter().count(), 0);
    app.press("text:Terminal").unwrap();
    app.wait_for(&button("Shell 1")).unwrap();
    app.wait_for("text:ok").unwrap();
    assert_eq!(watch_lists.try_iter().count(), 0);
    let start_event = starts.try_iter().next().expect("start request");
    let cols = start_event["size"]["cols"].as_u64().expect("start cols");
    let rows = start_event["size"]["rows"].as_u64().expect("start rows");
    assert!(
        cols >= 2 && rows >= 1 && (cols != 80 || rows != 24),
        "expected sidebar-measured start size, got {cols}x{rows}"
    );
    app.press_key("ctrl+c").unwrap();
    app.wait_for("text:Interrupt reached shell-1").unwrap();
}
