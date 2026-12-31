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
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use serde_json::{Value, json};

#[nsh_core::element::class]
struct BakaRealtimeSettingsHost;

#[nsh_core::element::class]
impl BakaRealtimeSettingsHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test-baka-realtime:".into()
    }

    pub fn realtime_capabilities(&self) -> Value {
        json!({
            "mini": { "vision": true, "tools": true },
            "openai": { "vision": false, "tools": true },
            "gemini": { "vision": true, "tools": true },
        })
    }
}

fn baka_realtime_settings_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(BakaRealtimeSettingsHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/baka-realtime-settings.tsx")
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
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(720.0), px(720.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn quick_typing_shortcut_records_blocks_conflicts_clears_and_resets() {
    let mut app = baka_realtime_settings_app();
    app.wait_for("text:Quick typing").unwrap();
    app.wait_for("text:typing:mod+alt+shift+b").unwrap();
    assert!(!app.shows("Reset to default"));

    // Record Hold to talk (F6) and Toggle live call (Cmd+Shift+C) first.
    app.press("role:button[Record shortcut] >> nth=2").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("text:hold:f6").unwrap();

    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+shift+c").unwrap();
    app.wait_for("text:call:cmd+shift+c").unwrap();

    // Quick typing cannot steal Quick launcher, Hold to talk, or Toggle live call.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("alt+space").unwrap();
    app.wait_for("text:Used by Quick launcher").unwrap();
    assert!(app.shows("typing:mod+alt+shift+b"));

    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("f6").unwrap();
    app.wait_for("text:Used by Hold to talk").unwrap();
    assert!(app.shows("typing:mod+alt+shift+b"));

    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("cmd+shift+c").unwrap();
    app.wait_for("text:Used by Toggle live call").unwrap();
    assert!(app.shows("typing:mod+alt+shift+b"));

    // Record a custom Quick typing shortcut: Reset to default appears immediately.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("cmd+shift+k").unwrap();
    app.wait_for("text:typing:cmd+shift+k").unwrap();
    app.wait_for("role:button[Reset to default]").unwrap();

    // Toggle live call and Quick launcher cannot steal the customized Quick typing shortcut.
    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+shift+k").unwrap();
    app.wait_for("text:Used by Quick typing").unwrap();
    assert!(app.shows("call:cmd+shift+c"));

    app.press("role:button[Record shortcut] >> nth=1").unwrap();
    app.press_key("cmd+shift+k").unwrap();
    app.wait_for("text:Used by Quick typing").unwrap();
    assert!(app.shows("launcher:alt+space"));

    // Clear Quick typing; Toggle live call can now take Cmd+Alt+Shift+B.
    app.press("role:button[Remove shortcut] >> nth=0").unwrap();
    app.wait_for("text:typing:none").unwrap();

    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+alt+shift+b").unwrap();
    app.wait_for("text:call:cmd+alt+shift+b").unwrap();

    // Resetting Quick typing back to default is blocked while Toggle live call holds it.
    app.press("role:button[Reset to default]").unwrap();
    app.wait_for("text:Used by Toggle live call").unwrap();
    assert!(app.shows("typing:none"));

    // Remove Toggle live call, then Reset to default restores mod+alt+shift+b.
    app.press("role:button[Remove shortcut] >> nth=1").unwrap();
    app.wait_for("text:call:none").unwrap();
    app.press("role:button[Reset to default]").unwrap();
    app.wait_for("text:typing:mod+alt+shift+b").unwrap();
    assert_eq!(
        app.screen().matches("role:button[Reset to default]"),
        Ok(false)
    );
}

#[test]
fn recording_intercepts_registered_global_hotkeys_and_restores_dispatch_after_exit() {
    let mut app = baka_realtime_settings_app();
    app.wait_for("text:Quick typing").unwrap();
    app.wait_for("text:fired:call=0,launcher=0,typing=0")
        .unwrap();

    // Bind Toggle live call to Cmd+Shift+C (registered in global shortcut coordinator).
    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.press_key("cmd+shift+c").unwrap();
    app.wait_for("text:call:cmd+shift+c").unwrap();

    // Start recording Quick typing, then fire the native global hotkey for Toggle live call.
    // Must not hang up / toggle the live call; must surface conflict and exit recording.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "cmd+shift+c" }))
        .unwrap();
    app.wait_for("text:Used by Toggle live call").unwrap();
    assert!(app.shows("fired:call=0,launcher=0,typing=0"));
    assert!(app.shows("typing:mod+alt+shift+b"));

    // Once recording has exited, the same global hotkey resumes normal execution.
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "cmd+shift+c" }))
        .unwrap();
    app.wait_for("text:fired:call=1,launcher=0,typing=0")
        .unwrap();

    // While recording Quick typing, firing the launcher global hotkey shows conflict without opening launcher.
    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "alt+space" }))
        .unwrap();
    app.wait_for("text:Used by Quick launcher").unwrap();
    assert!(app.shows("fired:call=1,launcher=0,typing=0"));

    // While recording Toggle live call, firing the quick typing global hotkey shows conflict without triggering quick typing.
    app.press("role:button[Record shortcut] >> nth=3").unwrap();
    app.send_host_event(
        "fixture.fireGlobal",
        json!({ "shortcut": "mod+alt+shift+b" }),
    )
    .unwrap();
    app.wait_for("text:Used by Quick typing").unwrap();
    assert!(app.shows("fired:call=1,launcher=0,typing=0"));

    // After recording exits, both launcher and quick typing global hotkeys fire normally.
    app.send_host_event("fixture.fireGlobal", json!({ "shortcut": "alt+space" }))
        .unwrap();
    app.send_host_event(
        "fixture.fireGlobal",
        json!({ "shortcut": "mod+alt+shift+b" }),
    )
    .unwrap();
    app.wait_for("text:fired:call=1,launcher=1,typing=1")
        .unwrap();
}
