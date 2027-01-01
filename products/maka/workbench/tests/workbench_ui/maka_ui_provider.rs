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
    time::{Duration, SystemTime},
};

use nsh_core::{
    Size,
    platform::{ColorScheme, Environment, Idiom, Os},
    prelude::px,
};

fn start_maka_ui_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let sets = vec![
        nsh_base::registry(),
        maka_workbench::bindings::ui_registry(),
    ];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-provider.tsx")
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
        viewport: Size::new(px(900.0), px(900.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    config.clock = nsh_engine::Clock::manual(SystemTime::now());
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn nested_maka_ui_provider_overrides_outer_runtime_during_setup_and_in_browser_tool_card() {
    let mut app = start_maka_ui_fixture();
    app.wait_for("en|light|v1").unwrap();

    // Outer probe sees OUTER runtime (en | light | v1) and OUTER:globe icon.
    assert!(app.shows("en|light|v1"));
    assert!(
        app.screen().matches("id:icon-OUTER-globe").unwrap(),
        "outer probe should render OUTER icon"
    );

    // Nested MakaUiProvider evaluated lazily MUST expose INNER runtime during setup
    // and inside BrowserToolCard without falling back to the outer root provider.
    assert!(
        app.shows("zh-CN|dark|v1"),
        "nested probe setup hooks must see INNER runtime"
    );
    assert!(
        app.screen().matches("id:icon-INNER-globe").unwrap(),
        "nested provider and BrowserToolCard should render INNER icon"
    );

    // Pressing the nested toast button routes through INNER overlays.toast().
    app.press("id:inner-probe-toast-btn").unwrap();
    app.wait_for("INNER:ping").unwrap();
    assert!(app.shows("INNER:ping"));

    // Select requests registered 'down' icon instead of unregistered 'chevronDown'.
    assert!(
        app.screen().matches("id:icon-OUTER-down").unwrap(),
        "Select trigger should request the registered 'down' icon"
    );
    assert!(
        !app.screen().matches("id:icon-OUTER-chevronDown").unwrap(),
        "Select trigger must not request unregistered 'chevronDown'"
    );

    // Clicking Switch label toggles Switch state and translates the thumb +16pt (LTR).
    assert!(app.shows("off"));
    app.press("id:switch-thumb-marker").unwrap();
    let ltr_before: i32 = app
        .screen()
        .match_texts("id:ltr-thumb-x")
        .unwrap()
        .into_iter()
        .next()
        .and_then(|s| s.strip_prefix("ltrX:").and_then(|n| n.parse().ok()))
        .expect("LTR thumb pageX before toggle should be recorded");
    app.press("Toggle me").unwrap();
    app.wait_for("on").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    assert!(app.shows("on"));
    app.press("id:switch-thumb-marker").unwrap();
    let ltr_after: i32 = app
        .screen()
        .match_texts("id:ltr-thumb-x")
        .unwrap()
        .into_iter()
        .next()
        .and_then(|s| s.strip_prefix("ltrX:").and_then(|n| n.parse().ok()))
        .expect("LTR thumb pageX after toggle should be recorded");
    assert_eq!(
        ltr_after - ltr_before,
        16,
        "expected LTR Switch thumb to translate +16pt on check (before={ltr_before}, after={ltr_after})"
    );

    // RTL + reducedMotion Switch translates -16pt immediately without waiting for animation.
    app.press("id:rtl-switch-thumb-marker").unwrap();
    let rtl_before: i32 = app
        .screen()
        .match_texts("id:rtl-thumb-x")
        .unwrap()
        .into_iter()
        .next()
        .and_then(|s| s.strip_prefix("rtlX:").and_then(|n| n.parse().ok()))
        .expect("RTL thumb pageX before toggle should be recorded");
    app.press("RTL toggle").unwrap();
    app.press("id:rtl-switch-thumb-marker").unwrap();
    let rtl_after: i32 = app
        .screen()
        .match_texts("id:rtl-thumb-x")
        .unwrap()
        .into_iter()
        .next()
        .and_then(|s| s.strip_prefix("rtlX:").and_then(|n| n.parse().ok()))
        .expect("RTL thumb pageX after toggle should be recorded");
    assert_eq!(
        rtl_after - rtl_before,
        -16,
        "expected RTL reducedMotion Switch thumb to translate -16pt immediately (before={rtl_before}, after={rtl_after})"
    );

    // Clicking TextField clear button invokes both onChange and onChangeEvent.
    assert!(app.shows("hello|0"));
    app.press("role:button[Clear query]").unwrap();
    app.wait_for("|1").unwrap();
    assert!(app.shows("|1"));

    // EmptyState action opens ModalDialog, keeps it mounted during <Presence> exit, then unmounts.
    assert!(app.shows("closed:0"));
    app.press("role:button[Open modal]").unwrap();
    app.wait_for("Dialog body").unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    assert!(app.shows("Dialog body"));

    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(75)).unwrap();
    assert!(
        app.shows("Dialog body"),
        "ModalDialog should stay mounted mid-exit while <Presence> plays endingStyle"
    );
    assert!(app.shows("closed:0"));

    app.run_for(Duration::from_millis(125)).unwrap();
    assert!(
        !app.shows("Dialog body"),
        "ModalDialog should unmount after <Presence> exit completes"
    );
    assert!(
        app.shows("closed:1"),
        "ModalDialog onClose should fire once <Presence> exit finishes"
    );
}

#[test]
fn standalone_fallback_theme_stays_reactive_after_first_consumer_unmounts() {
    let mut app = start_maka_ui_fixture();
    app.wait_for("first-disposed|no").unwrap();

    // Mount the very first provider-less consumer while the host is in Light mode.
    app.press("id:standalone-mount-first").unwrap();
    app.wait_for("standalone-first|light|motion").unwrap();
    assert!(app.shows("standalone-persistent|light|motion"));

    // Transition Light -> Dark while the first consumer is still mounted.
    app.set_environment("dark", |env| env.color_scheme = ColorScheme::Dark)
        .unwrap();
    app.wait_for("standalone-first|dark|motion").unwrap();
    assert!(app.shows("standalone-persistent|dark|motion"));

    // Unmount the first consumer so its NSH owner is genuinely disposed.
    app.press("id:standalone-unmount-first").unwrap();
    app.wait_for("first-disposed|yes").unwrap();
    assert!(!app.shows("standalone-first|dark|motion"));

    // Switch back Dark -> Light after the first consumer has unmounted.
    app.set_environment("light", |env| env.color_scheme = ColorScheme::Light)
        .unwrap();
    app.wait_for("standalone-persistent|light|motion").unwrap();

    // Mounting a second consumer must read fresh Light (not stale Dark from before unmount).
    app.press("id:standalone-mount-second").unwrap();
    app.wait_for("standalone-second|light|motion").unwrap();

    // Subsequent theme + reducedMotion updates must remain reactive for all remaining consumers.
    app.set_environment("dark-reduced-motion", |env| {
        env.color_scheme = ColorScheme::Dark;
        env.reduce_motion = true;
    })
    .unwrap();
    app.wait_for("standalone-second|dark|rm").unwrap();
    assert!(app.shows("standalone-persistent|dark|rm"));
}
