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
const DOCKED: &str = "text:Docked navigation";
const TOGGLE_EXPAND: &str = "role:button[Expand session browser]";
const FLOATING_PIN: &str = "id:floating-navigation >> role:button[Expand session browser]";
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

fn macos_desktop() -> Environment {
    Environment {
        os: Os::MacOs,
        idiom: Idiom::Desktop,
        ..Environment::default()
    }
}

fn windows_desktop() -> Environment {
    Environment {
        os: Os::Windows,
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
fn macos_inline_title_bar_floats_on_hover_pins_and_unmounts_after_leaving() {
    let mut app = sidebar_hover_app(macos_desktop(), 1280.0);
    assert_eq!(app.screen().matches(FLOATING), Ok(false));

    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();

    app.hover(FLOATING).unwrap();
    app.run_for(CLOSE_DELAY * 3).unwrap();
    assert_eq!(
        app.screen().matches(FLOATING),
        Ok(true),
        "the toggle and the floating sidebar are one region"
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

    // Hover again and pin from the floating SidebarTitleRow toggle.
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();
    app.press(FLOATING_PIN).unwrap();
    app.wait_for(DOCKED).unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));
}

#[test]
fn macos_collapsing_docked_sidebar_suppresses_rebound_and_clears_when_moving_away() {
    let mut app = sidebar_hover_app(macos_desktop(), 1280.0);

    // Dock the sidebar via the floating pin toggle.
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();
    app.press(FLOATING_PIN).unwrap();
    app.wait_for(DOCKED).unwrap();

    // Case 1: collapse from the docked SidebarTitleRow toggle, pointer stays over Header toggle.
    app.hover(TOGGLE_COLLAPSE).unwrap();
    app.press(TOGGLE_COLLAPSE).unwrap();
    app.wait_for_gone(DOCKED, Duration::from_secs(1)).unwrap();
    app.hover(TOGGLE_EXPAND).unwrap();
    app.run_for(CLOSE_DELAY * 3).unwrap();
    assert_eq!(
        app.screen().matches(FLOATING),
        Ok(false),
        "the collapsing click stays collapsed while pointer rests on the replacement toggle"
    );

    app.hover(AWAY).unwrap();
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();

    // Case 2: dock again, collapse from SidebarTitleRow, and flick straight away without ever
    // hovering the newly-mounted Header toggle.
    app.press(FLOATING_PIN).unwrap();
    app.wait_for(DOCKED).unwrap();
    app.hover(TOGGLE_COLLAPSE).unwrap();
    app.press(TOGGLE_COLLAPSE).unwrap();
    app.wait_for_gone(DOCKED, Duration::from_secs(1)).unwrap();

    app.hover(AWAY).unwrap();
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();
}

#[test]
fn windows_top_chrome_bar_floats_docks_and_suppresses_rebound() {
    let mut app = sidebar_hover_app(windows_desktop(), 1280.0);
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();

    app.press(TOGGLE_EXPAND).unwrap();
    app.wait_for(DOCKED).unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));

    app.hover(TOGGLE_COLLAPSE).unwrap();
    app.press(TOGGLE_COLLAPSE).unwrap();
    app.wait_for_gone(DOCKED, Duration::from_secs(1)).unwrap();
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
fn unmounting_floating_sidebar_from_inside_overlay_does_not_swallow_next_hover() {
    let mut app = sidebar_hover_app(macos_desktop(), 1280.0);
    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();

    // Move inside the floating overlay and click Settings so the overlay unmounts under the pointer.
    app.hover("role:button[Open settings]").unwrap();
    app.press("role:button[Open settings]").unwrap();
    app.wait_for("text:Settings").unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));

    // Return from Settings with the pointer in the middle of the window, then hover the toggle once.
    app.hover("role:button[Back from settings]").unwrap();
    app.press("role:button[Back from settings]").unwrap();
    app.wait_for("text:Conversation").unwrap();

    app.hover(TOGGLE_EXPAND).unwrap();
    app.wait_for(FLOATING).unwrap();
}

#[test]
fn an_open_menu_holds_the_floating_sidebar_without_hidden_sibling_pollution() {
    let mut app = sidebar_hover_app(macos_desktop(), 1280.0);
    // The hidden docked sibling workbench holds holdSidebarHover(() => true); this workbench must
    // still open on hover and close once its own menu closes.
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
fn desktop_web_never_floats_and_toggle_expands_directly() {
    let mut app = sidebar_hover_app(
        Environment {
            os: Os::Web,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        1280.0,
    );
    assert_never_floats(&mut app);

    // Without a floating overlay occluding the header button, clicking it docks the sidebar directly.
    app.press(TOGGLE_EXPAND).unwrap();
    app.wait_for(DOCKED).unwrap();
    assert_eq!(app.screen().matches(FLOATING), Ok(false));
}

#[test]
fn terminal_idiom_never_floats_the_sidebar() {
    let mut app = sidebar_hover_app(
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Terminal,
            ..Environment::default()
        },
        1280.0,
    );
    assert_never_floats(&mut app);
}

#[test]
fn compact_desktop_window_never_floats_the_sidebar() {
    let mut app = sidebar_hover_app(macos_desktop(), 700.0);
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
