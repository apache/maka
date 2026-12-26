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
use std::time::{Duration, SystemTime};

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Lifecycle, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct PermissionTestHost;

#[nsh_core::element::class]
impl PermissionTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn permission_copy_path_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(PermissionTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/permission-settings-copy-path.tsx")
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
    let mut config = nsh_engine::EngineConfig {
        viewport: Size::new(px(1024.0), px(960.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            lifecycle: Lifecycle::Active,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn copy_app_path_button_and_opt_in_auto_copy_switch_behave_safely() {
    let mut app = permission_copy_path_app();

    app.wait_for("role:button[Copy app path · Desktop features]")
        .unwrap();
    app.wait_for("role:button[Copy app path · Agent computer control]")
        .unwrap();
    app.wait_for("label:Copy app path when opening System Settings")
        .unwrap();
    assert!(app.shows("/Applications/Maka Nightly.app"));

    // Default-off switch must not touch the clipboard when opening System Settings.
    app.press("role:button[Open Full disk access settings…]")
        .unwrap();
    app.wait_for("text:opened:desktop:disk").unwrap();
    assert_eq!(app.screen().clipboard(), None);

    // Explicit Copy app path writes the bundle path and shows transient Copied feedback.
    app.press("role:button[Copy app path · Desktop features]")
        .unwrap();
    app.wait_for("role:button[Copied · Desktop features]")
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("/Applications/Maka Nightly.app")
    );
    app.run_for(Duration::from_millis(1600)).unwrap();
    app.wait_for("role:button[Copy app path · Desktop features]")
        .unwrap();

    // Local Host section copies its own bundle path independently.
    app.press("role:button[Copy app path · Agent computer control]")
        .unwrap();
    app.wait_for("role:button[Copied · Agent computer control]")
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("/Applications/Maka Host.app")
    );

    // Opt in to auto-copy on System Settings open and confirm persistence + non-blocking copy.
    app.press("label:Copy app path when opening System Settings")
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.press("role:button[Read stored auto-copy]").unwrap();
    app.wait_for("text:stored:true").unwrap();

    app.press("role:button[Open Full disk access settings…]")
        .unwrap();
    app.wait_for("text:opened:desktop:disk").unwrap();
    app.wait_for("role:button[Copied · Desktop features]")
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("/Applications/Maka Nightly.app")
    );

    // Remounting preserves the persisted opt-in switch and auto-copies for local Host settings.
    app.press("role:button[Scenario host-only]").unwrap();
    app.wait_for("role:button[Copy app path · Agent computer control]")
        .unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Copy app path · Desktop features]")
            .unwrap()
    );
    app.run_for(Duration::from_millis(50)).unwrap();
    app.press("role:button[Open Accessibility settings…]")
        .unwrap();
    app.wait_for("text:opened:host:accessibility").unwrap();
    app.wait_for("role:button[Copied · Agent computer control]")
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("/Applications/Maka Host.app")
    );

    // When Desktop permissions fail to load, the auto-copy switch remains accessible via local Host.
    app.press("role:button[Scenario desktop-error]").unwrap();
    app.wait_for("text:Error: desktop permissions unavailable")
        .unwrap();
    app.wait_for("role:button[Copy app path · Agent computer control]")
        .unwrap();
    app.wait_for("label:Copy app path when opening System Settings")
        .unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    app.press("role:button[Open Screen & System Audio Recording settings…]")
        .unwrap();
    app.wait_for("text:opened:host:screen_recording").unwrap();
    app.wait_for("role:button[Copied · Agent computer control]")
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("/Applications/Maka Host.app")
    );

    // Remote Host hides its Copy app path action while Desktop keeps its own.
    app.press("role:button[Scenario remote]").unwrap();
    app.wait_for("text:Connected to a remote device.").unwrap();
    assert!(
        app.screen()
            .matches("role:button[Copy app path · Desktop features]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("role:button[Copy app path · Agent computer control]")
            .unwrap()
    );

    // Non-bundle runtime hides Copy app path and the auto-copy switch completely.
    app.press("role:button[Scenario unbundled]").unwrap();
    app.wait_for("text:Files and folders").unwrap();
    assert!(
        !app.screen()
            .matches("role:button[Copy app path · Desktop features]")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("label:Copy app path when opening System Settings")
            .unwrap()
    );
}
