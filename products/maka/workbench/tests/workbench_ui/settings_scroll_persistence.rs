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
use std::time::Duration;

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Lifecycle, Os},
    prelude::px,
};

#[nsh_core::element::class]
struct ScrollTestHost;

#[nsh_core::element::class]
impl ScrollTestHost {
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

fn settings_scroll_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ScrollTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/settings-scroll-persistence.tsx")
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
    nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(1024.0), px(460.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            lifecycle: Lifecycle::Active,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn row_y(app: &mut nsh_testing::Headless, selector: &str) -> f32 {
    app.screen()
        .layout(selector)
        .unwrap_or_else(|e| panic!("query error for {selector}: {e}"))
        .unwrap_or_else(|| panic!("missing layout for {selector}"))
        .bounds
        .origin
        .y
        .0
}

fn screen_y(screen: &nsh_testing::Screen, selector: &str) -> Option<f32> {
    screen
        .layout(selector)
        .ok()
        .flatten()
        .map(|l| l.bounds.origin.y.0)
}

#[test]
fn general_and_plugins_scroll_survive_foreground_lifecycle_refresh_with_revision_bump() {
    let mut app = settings_scroll_app();
    app.wait_for("text:Personalization").unwrap();
    app.wait_for("text:Global instructions").unwrap();
    app.wait_for("text:prefs-rev:1").unwrap();

    let initial_general_y = row_y(&mut app, "text:Global instructions");

    // 1. Scroll General downward, then switch window inactive -> active to trigger refresh().
    app.scroll("text:Personalization", px(260.0)).unwrap();
    app.wait_until("general scrolled down", Duration::from_secs(2), |screen| {
        screen_y(screen, "text:Global instructions").is_some_and(|y| y < initial_general_y - 100.0)
    })
    .unwrap();
    let scrolled_general_y = row_y(&mut app, "text:Global instructions");

    app.set_environment("inactive", |env| env.lifecycle = Lifecycle::Inactive)
        .unwrap();
    app.set_environment("active", |env| env.lifecycle = Lifecycle::Active)
        .unwrap();
    app.wait_for("text:prefs-rev:2").unwrap();
    app.wait_for("text:Ada v2").unwrap();

    let after_general_refresh_y = row_y(&mut app, "text:Global instructions");
    assert!(
        (after_general_refresh_y - scrolled_general_y).abs() < 2.0,
        "Expected General scroll position to stay at y≈{scrolled_general_y:.1} after foreground refresh, got {after_general_refresh_y:.1} (top y={initial_general_y:.1})"
    );

    // 2. Switch to Plugins, scroll downward, then switch window inactive -> active to trigger refresh().
    app.press("role:button[Settings section Plugins]").unwrap();
    app.wait_for("text:plugin-0").unwrap();
    app.wait_for("text:plugins-rev:1").unwrap();
    let initial_plugin_y = row_y(&mut app, "text:plugin-0");

    app.scroll("text:plugin-0", px(260.0)).unwrap();
    app.wait_until("plugins scrolled down", Duration::from_secs(2), |screen| {
        screen_y(screen, "text:plugin-0").is_some_and(|y| y < initial_plugin_y - 100.0)
    })
    .unwrap();
    let scrolled_plugin_y = row_y(&mut app, "text:plugin-0");

    app.set_environment("inactive", |env| env.lifecycle = Lifecycle::Inactive)
        .unwrap();
    app.set_environment("active", |env| env.lifecycle = Lifecycle::Active)
        .unwrap();
    app.wait_for("text:plugins-rev:2").unwrap();

    let after_plugin_refresh_y = row_y(&mut app, "text:plugin-0");
    assert!(
        (after_plugin_refresh_y - scrolled_plugin_y).abs() < 2.0,
        "Expected Plugins scroll position to stay at y≈{scrolled_plugin_y:.1} after foreground refresh, got {after_plugin_refresh_y:.1} (top y={initial_plugin_y:.1})"
    );

    // 3. Switching Settings tabs returns the newly opened tab to the top.
    app.press("role:button[Settings section General]").unwrap();
    app.wait_for("text:Global instructions").unwrap();
    app.wait_until(
        "general returned to top on tab switch",
        Duration::from_secs(2),
        |screen| {
            screen_y(screen, "text:Global instructions")
                .is_some_and(|y| (y - initial_general_y).abs() < 2.0)
        },
    )
    .unwrap();
}
