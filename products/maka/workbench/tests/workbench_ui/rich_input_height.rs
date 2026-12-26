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
struct RichInputHeightTestHost;

#[nsh_core::element::class]
impl RichInputHeightTestHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start_rich_input_height_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(RichInputHeightTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/rich-input-height.tsx")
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
        viewport: Size::new(px(720.0), px(400.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn box_height(app: &nsh_testing::Headless, selector: &str) -> f32 {
    app.screen()
        .layout(selector)
        .unwrap()
        .expect("target layout present")
        .bounds
        .size
        .height
        .0
}

#[test]
fn rich_input_height_tracks_font_scale_resize_and_external_value_updates() {
    let mut app = start_rich_input_height_app();
    app.wait_for("id:fixed-shell").unwrap();

    app.wait(Duration::from_millis(100)).unwrap();
    let initial_fixed = box_height(&app, "id:fixed-shell");
    let initial_fluid = box_height(&app, "id:fluid-shell");
    assert!(
        (20.0..=28.0).contains(&initial_fixed),
        "expected single-line fixed-shell height, got {initial_fixed}"
    );
    assert!(
        (20.0..=28.0).contains(&initial_fluid),
        "expected single-line fluid-shell height, got {initial_fluid}"
    );

    // 1. Increasing font_scale in a fixed-width shell wraps text without changing outer width.
    app.set_environment("scale 1.5", |env| env.font_scale = 1.5)
        .unwrap();
    app.wait_until(
        "fixed-shell grows when font_scale wraps text",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:fixed-shell")
                .ok()
                .flatten()
                .is_some_and(|l| l.bounds.size.height.0 > initial_fixed + 12.0)
        },
    )
    .unwrap();

    app.set_environment("scale 1.0", |env| env.font_scale = 1.0)
        .unwrap();
    app.wait_until(
        "fixed-shell shrinks when font_scale returns to 1.0",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:fixed-shell")
                .ok()
                .flatten()
                .is_some_and(|l| (l.bounds.size.height.0 - initial_fixed).abs() < 2.0)
        },
    )
    .unwrap();

    // 2. Narrowing the viewport wraps fluid-shell; widening restores single-line height.
    app.set_viewport(Size::new(px(260.0), px(400.0))).unwrap();
    app.wait_until(
        "fluid-shell grows on narrow viewport",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:fluid-shell")
                .ok()
                .flatten()
                .is_some_and(|l| l.bounds.size.height.0 >= initial_fluid * 1.8)
        },
    )
    .unwrap();

    app.set_viewport(Size::new(px(720.0), px(400.0))).unwrap();
    app.wait_until(
        "fluid-shell shrinks back on wide viewport",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:fluid-shell")
                .ok()
                .flatten()
                .is_some_and(|l| (l.bounds.size.height.0 - initial_fluid).abs() < 2.0)
        },
    )
    .unwrap();

    // 3. External value updates grow and shrink without user keystrokes.
    app.press("role:button[Set multiline]").unwrap();
    app.wait_until(
        "fixed-shell grows for 3-line external value",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:fixed-shell")
                .ok()
                .flatten()
                .is_some_and(|l| l.bounds.size.height.0 >= initial_fixed * 2.5)
        },
    )
    .unwrap();

    app.press("role:button[Set single line]").unwrap();
    app.wait_until(
        "fixed-shell shrinks back for single-line external value",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("id:fixed-shell")
                .ok()
                .flatten()
                .is_some_and(|l| (l.bounds.size.height.0 - initial_fixed).abs() < 2.0)
        },
    )
    .unwrap();
}

#[test]
fn message_references_open_the_session_in_their_own_root() {
    let mut app = start_rich_input_height_app();
    app.wait_for("text:build").unwrap();
    app.press("label:@Local").unwrap();
    app.wait_for("text:here/one").unwrap();
    app.press("label:#Remote").unwrap();
    app.wait_for(&format!("text:{}/two", "a".repeat(64)))
        .unwrap();
}
