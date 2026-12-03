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

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;

#[nsh_core::element::class]
struct AutomationsHost;
#[nsh_core::element::class]
impl AutomationsHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start(width: f32, height: f32) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(AutomationsHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/automations.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(width), px(height)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    Headless::start(config).unwrap()
}

#[test]
fn automations_workspace_renders_master_detail_triggers_run_now_clears_finished_and_creates_with_steering()
 {
    let mut app = start(1100.0, 760.0);

    // Master-detail shows list, uncapped session badge (52), and selected detail with exactly 1 get RPC (no refetch loop).
    app.wait_for("text:Daily PR digest").unwrap();
    app.wait_for("text:Delivered summary to Core Refactor")
        .unwrap();
    app.wait_for("text:52").unwrap();
    app.wait_for("text:get-calls:1").unwrap();
    app.press("role:button[Run now]").unwrap();
    app.wait_for("text:trigger_now:t-active").unwrap();
    // Same revision still must not trigger a refetch loop.
    assert!(
        app.wait_for("text:get-calls:1").is_ok(),
        "detail get must stay at 1 call for unchanged revision"
    );

    // Finished tab shows one-click Clear finished with inline confirmation.
    app.press("role:tab[Finished]").unwrap();
    app.wait_for("text:2 finished").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:Delete 2 finished automations?").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:clear_finished:2").unwrap();
    app.wait_for("text:No finished automations").unwrap();

    // Opening editor from session-main must still load catalog sessions so Release Pipeline is selectable.
    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.wait_for("role:button[Core Refactor]").unwrap();
    app.wait_for("role:button[Release Pipeline]").unwrap();
    app.press("role:button[Release Pipeline]").unwrap();

    // Script test uses dedicated mutation control('testScheduleScript') and invalidates stale output when source changes.
    app.press("role:tab[Script condition]").unwrap();
    app.type_text("label:Script condition", "console.log(true);")
        .unwrap();
    app.press("role:button[Test script]").unwrap();
    app.wait_for("text:control:testScheduleScript:session-release")
        .unwrap();
    app.wait_for("text:Matched (true) — will trigger").unwrap();
    app.wait_for("text:status=ready\ntrue").unwrap();
    app.type_text("label:Script condition", " // changed")
        .unwrap();
    assert!(
        !app.screen()
            .matches("text:Matched (true) — will trigger")
            .unwrap(),
        "editing script source must immediately invalidate stale test output"
    );

    // Dirty draft guard: external sidebar navigation prompts; Keep keeps draft; Discard closes editor AND runs continuation.
    app.press("role:button[Leave via sidebar]").unwrap();
    app.wait_for("role:button[Keep editing]").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    assert!(
        !app.screen().matches("text:navigated:sidebar").unwrap(),
        "Keep editing must not execute navigation continuation"
    );

    app.press("role:button[Leave via sidebar]").unwrap();
    app.wait_for("role:button[Discard changes]").unwrap();
    app.press("role:button[Discard changes]").unwrap();
    app.wait_for("text:navigated:sidebar").unwrap();
    assert!(
        !app.screen().matches("role:button[Save]").unwrap(),
        "Discard changes must actually close editor"
    );

    // Create fresh automation with empty title -> auto-title + steering targeting Release Pipeline.
    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.wait_for("role:button[Release Pipeline]").unwrap();
    app.press("role:button[Release Pipeline]").unwrap();
    app.type_text(
        "label:Message to send",
        "Check nightly builds and report failures",
    )
    .unwrap();
    app.press("role:button[Save]").unwrap();
    app.wait_for("text:create:Check nightly builds and report failures:steering:session-release")
        .unwrap();
}

#[test]
fn workbench_nsh_json_bundles_working_iana_timezones_for_native_nsh() {
    // Compile a minimal entry inside app/ so nsh-bundler picks up products/maka/workbench/app/nsh.json.
    let app_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("app");
    let probe_path = app_dir.join("__tz_probe_test.tsx");
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _guard = Cleanup(probe_path.clone());
    std::fs::write(
        &probe_path,
        r#"
import { mount, Text } from 'nsh';
import { msToWallClock, supportedTimeZones, wallClockToMs } from './automationsCore';

mount(() => {
  const zones = supportedTimeZones();
  const hasNy = zones.includes('America/New_York');
  const summer = wallClockToMs({ year: 2026, month: 7, day: 15, hour: 9, minute: 30 }, 'America/New_York');
  const winter = msToWallClock(Date.UTC(2027, 0, 15, 14, 30), 'America/New_York');
  const gap = wallClockToMs({ year: 2027, month: 3, day: 28, hour: 2, minute: 30 }, 'Europe/Berlin');
  const ok =
    hasNy &&
    summer === Date.UTC(2026, 6, 15, 13, 30) &&
    winter?.hour === 9 &&
    winter?.minute === 30 &&
    gap === null;
  return <Text>{ok ? 'tz-ok' : `tz-fail:${hasNy}:${summer}:${winter?.hour}:${gap}`}</Text>;
});
"#,
    )
    .unwrap();

    let sets = vec![nsh_base::registry()];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: probe_path.canonicalize().unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(400.0), px(200.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:tz-ok").unwrap();
}
