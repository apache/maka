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
struct SidebarHoverHost;

#[nsh_core::element::class]
impl SidebarHoverHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

const CLOSE_DELAY: Duration = Duration::from_millis(180);
const FLOATING: &str = "text:Floating navigation";
const TOGGLE_EXPAND: &str = "role:button[Expand session browser]";
const TOGGLE_COLLAPSE: &str = "role:button[Collapse session browser]";
const AWAY: &str = "role:button[Away from the sidebar]";

fn sidebar_hover_app(environment: Environment, width: f32) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(SidebarHoverHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/sidebar-hover-peek.tsx")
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
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
        viewport: Size::new(px(width), px(720.0)),
        environment,
        ui_sets: sets,
        clock: nsh_engine::Clock::manual(std::time::SystemTime::now()),
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap();
    app.wait_for("text:Conversation").unwrap();
    app
}

fn desktop() -> Environment {
    Environment {
        os: Os::MacOs,
        idiom: Idiom::Desktop,
        ..Environment::default()
    }
}

fn assert_never_floats(app: &mut nsh_testing::Headless) {
    app.hover(TOGGLE_EXPAND).unwrap();
    app.run_for(CLOSE_DELAY * 3).unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));
    assert_eq!(
        app.screen().matches("role:button[Navigation actions]"),
        Ok(false)
    );
}

#[test]
fn desktop_collapsed_sidebar_floats_on_hover_and_unmounts_after_the_pointer_leaves() {
    let mut app = sidebar_hover_app(desktop(), 1280.0);
    assert_eq!(app.screen().matches(FLOATING), Ok(false));

    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();

    app.hover(FLOATING).unwrap();
    app.run_for(CLOSE_DELAY * 3).unwrap();
    assert_eq!(
        app.screen().matches(FLOATING),
        Ok(true),
        "the toggle and the sidebar are one region"
    );

    app.hover(AWAY).unwrap();
    app.run_for(CLOSE_DELAY / 2).unwrap();
    assert_eq!(
        app.screen().matches(FLOATING),
        Ok(true),
        "closing waits out the delay"
    );
    app.run_for(CLOSE_DELAY).unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));
    assert_eq!(
        app.screen().matches("role:button[Navigation actions]"),
        Ok(false),
        "the closed sidebar leaves nothing focusable behind"
    );
}

#[test]
fn pressing_the_toggle_docks_and_collapsing_under_the_pointer_does_not_spring_back() {
    let mut app = sidebar_hover_app(desktop(), 1280.0);
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();

    app.press(TOGGLE_EXPAND).unwrap();
    app.wait_for("text:Docked navigation").unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));

    app.hover(TOGGLE_COLLAPSE).unwrap();
    app.press(TOGGLE_COLLAPSE).unwrap();
    app.wait_for_gone("text:Docked navigation", Duration::from_secs(1))
        .unwrap();
    app.hover(TOGGLE_EXPAND).unwrap();
    app.run_for(CLOSE_DELAY * 3).unwrap();
    assert_eq!(
        app.screen().matches(FLOATING),
        Ok(false),
        "the collapsing click stays collapsed"
    );

    app.hover(AWAY).unwrap();
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();
}

#[test]
fn an_open_menu_holds_the_floating_sidebar_until_it_closes() {
    let mut app = sidebar_hover_app(desktop(), 1280.0);
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();
    app.hover("role:button[Navigation actions]").unwrap();
    app.press("role:button[Navigation actions]").unwrap();
    app.wait_for("role:menuitem[Rename]").unwrap();

    app.hover("role:menuitem[Rename]").unwrap();
    app.run_for(CLOSE_DELAY * 3).unwrap();
    assert_eq!(
        app.screen().matches(FLOATING),
        Ok(true),
        "the menu reaching past it holds it"
    );

    app.press_key("escape").unwrap();
    app.wait_for_gone("role:menuitem[Rename]", Duration::from_secs(1))
        .unwrap();
    app.hover(AWAY).unwrap();
    app.run_for(CLOSE_DELAY * 2).unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));
}

#[test]
fn compact_desktop_window_never_floats_the_sidebar() {
    let mut app = sidebar_hover_app(desktop(), 700.0);
    assert_never_floats(&mut app);
}

#[test]
fn phone_idiom_never_floats_the_sidebar_even_with_a_mouse() {
    let mut app = sidebar_hover_app(
        Environment {
            os: Os::Web,
            idiom: Idiom::Phone,
            ..Environment::default()
        },
        1280.0,
    );
    assert_never_floats(&mut app);
}

#[test]
fn tablet_idiom_never_floats_the_sidebar_even_with_a_mouse() {
    let mut app = sidebar_hover_app(
        Environment {
            os: Os::Web,
            idiom: Idiom::Pad,
            ..Environment::default()
        },
        1280.0,
    );
    assert_never_floats(&mut app);
}
