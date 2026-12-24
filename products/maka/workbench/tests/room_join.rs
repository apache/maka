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

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct RoomJoinFixtureHost;

#[nsh_core::element::class]
impl RoomJoinFixtureHost {
    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_fixture_with_picker(
    chosen_folder: Option<&'static str>,
) -> (nsh_testing::Headless, Arc<AtomicUsize>) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RoomJoinFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/room-join.tsx")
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
    let picks = Arc::new(AtomicUsize::new(0));
    let picks_handle = Arc::clone(&picks);
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(960.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(
            nsh_engine::Bundle::source(bundle.code)
                .with_capabilities_json(Some(r#"{"host":["workspace.chooseFolder"]}"#))
                .unwrap(),
        )
    };
    config.host.handle("workspace.chooseFolder", move |call| {
        picks_handle.fetch_add(1, Ordering::SeqCst);
        call.resolve(
            chosen_folder
                .map(nsh_engine::JsonValue::from)
                .unwrap_or(nsh_engine::JsonValue::Null),
        );
    });
    (nsh_testing::Headless::start(config).unwrap(), picks)
}

fn start_fixture() -> nsh_testing::Headless {
    start_fixture_with_picker(None).0
}

#[test]
fn multi_host_room_join_switches_during_preview_recovers_on_reconnect_and_converges_on_shrink() {
    let mut app = start_fixture();
    app.wait_for("text:idle").unwrap();
    app.send_host_event("fixture-cmd", "open-multi".into())
        .unwrap();

    // Multi-host picker shows online, offline, and reconnecting statuses.
    app.wait_for("text:Join from").unwrap();
    app.wait_for("role:button[Mac Studio]").unwrap();
    app.wait_for("role:button[Windows Workstation]").unwrap();
    app.wait_for("text:Offline").unwrap();
    app.wait_for("text:Reconnecting…").unwrap();
    app.wait_for("text:resolved:r_local").unwrap();

    // Start a slow preview on Mac Studio, then switch to Windows Workstation mid-preview.
    app.type_text("label:Invite link", "maka://room-invite/test-token")
        .unwrap();
    app.press("role:button[Preview]").unwrap();
    assert!(
        app.screen()
            .enabled("role:button[Windows Workstation]")
            .unwrap(),
        "switching hosts must stay enabled while previewing"
    );
    app.press("role:button[Windows Workstation]").unwrap();
    app.wait_for("text:Design Review (r_win) · from Alice Host")
        .unwrap();

    // Releasing the stale Mac preview must not overwrite the Windows preview.
    app.send_host_event("fixture-cmd", "release-slow".into())
        .unwrap();
    assert!(
        app.screen()
            .shows("Design Review (r_win) · from Alice Host")
    );

    // Dropping Windows offline disables Join room; bringing it back online re-resolves and unlocks.
    app.send_host_event("fixture-cmd", "drop-win".into())
        .unwrap();
    app.wait_for("role:button[Join room]").unwrap();
    assert!(
        !app.screen().enabled("role:button[Join room]").unwrap(),
        "Join room must disable when selected remote host goes offline"
    );
    app.send_host_event("fixture-cmd", "bring-win".into())
        .unwrap();
    app.wait_for("text:resolved:r_win").unwrap();
    assert!(
        app.screen().enabled("role:button[Join room]").unwrap(),
        "Join room must re-enable after selected remote host reconnects"
    );

    // Removing remote hosts hides the picker and converges selection back to Mac Studio.
    app.send_host_event("fixture-cmd", "shrink-local".into())
        .unwrap();
    app.wait_for("text:resolved:r_local").unwrap();
    assert!(
        !app.screen().shows("Join from"),
        "single remaining local host must hide the Join from picker"
    );
    app.send_host_event("fixture-cmd", "release-slow".into())
        .unwrap();
    app.wait_for("text:Design Review (r_local) · from Alice Host")
        .unwrap();
}

#[test]
fn room_join_converges_when_web_roots_arrive_asynchronously() {
    let mut app = start_fixture();
    app.wait_for("text:idle").unwrap();
    app.send_host_event("fixture-cmd", "open-web-empty".into())
        .unwrap();
    app.wait_for("label:Invite link").unwrap();
    app.type_text("label:Invite link", "maka://room-invite/web-token")
        .unwrap();
    assert!(
        !app.screen().enabled("role:button[Preview]").unwrap(),
        "Preview must stay disabled while roots list is empty"
    );
    app.send_host_event("fixture-cmd", "web-roots-arrive".into())
        .unwrap();
    app.wait_for("text:resolved:r_win").unwrap();
    assert!(
        app.screen().enabled("role:button[Preview]").unwrap(),
        "Preview must unlock once an online remote host arrives"
    );
}

#[test]
fn room_join_refreshes_routes_when_preview_flags_needs_route_refresh() {
    let mut app = start_fixture();
    app.wait_for("text:idle").unwrap();

    app.send_host_event("fixture-cmd", "open-refresh-invite".into())
        .unwrap();
    app.wait_for("text:joined:r_win:none|opened:r_win:maka://root/home/session/room_switched")
        .unwrap();

    app.send_host_event("fixture-cmd", "open-fresh-invite".into())
        .unwrap();
    app.wait_for("text:resolved:r_win|opened:r_win:maka://root/home/session/room_healthy")
        .unwrap();
}

#[test]
fn room_join_uses_native_folder_picker_on_local_host_and_falls_back_on_remote() {
    let (mut app, picks) = start_fixture_with_picker(Some("/Users/dev/native-room-ws"));
    app.wait_for("text:idle").unwrap();
    app.send_host_event("fixture-cmd", "open-multi".into())
        .unwrap();
    app.wait_for("text:resolved:r_local").unwrap();

    // Preview on local host, choose "New conversation", and pick a folder via the native dialog.
    app.type_text("label:Invite link", "maka://room-invite/native-test")
        .unwrap();
    app.press("role:button[Preview]").unwrap();
    app.send_host_event("fixture-cmd", "release-slow".into())
        .unwrap();
    app.wait_for("text:Design Review (r_local) · from Alice Host")
        .unwrap();
    app.press("role:button[New conversation]").unwrap();
    app.wait_for("role:button[work]").unwrap();
    app.press("role:button[work]").unwrap();
    app.wait_for("role:button[native-room-ws]").unwrap();
    assert_eq!(picks.load(Ordering::SeqCst), 1);
    assert!(!app.screen().shows("Choose workspace on Mac Studio"));

    // Switch to the remote host: picking a folder falls back to the in-app WorkspacePicker.
    app.press("role:button[Windows Workstation]").unwrap();
    app.wait_for("text:Design Review (r_win) · from Alice Host")
        .unwrap();
    app.press("role:button[New conversation]").unwrap();
    app.wait_for("role:button[work]").unwrap();
    app.press("role:button[work]").unwrap();
    app.wait_for("text:Choose workspace on Windows Workstation")
        .unwrap();
    assert_eq!(picks.load(Ordering::SeqCst), 1);
}
