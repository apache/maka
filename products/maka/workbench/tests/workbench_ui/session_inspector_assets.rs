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
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
    Size,
};

#[nsh_core::element::class]
struct SessionInspectorAssetsFixtureHost;

#[nsh_core::element::class]
impl SessionInspectorAssetsFixtureHost {
    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_fixture_with_os(os: Os) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(SessionInspectorAssetsFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/session-inspector-assets.tsx")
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
        viewport: Size::new(px(900.0), px(640.0)),
        environment: Environment {
            os,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn start_fixture() -> nsh_testing::Headless {
    start_fixture_with_os(Os::MacOs)
}

fn action_visible(app: &nsh_testing::Headless, key: &str) -> bool {
    app.screen()
        .view_style(&format!("id:session-asset-actions-{key}"))
        .ok()
        .flatten()
        .is_some_and(|style| style.opacity > 0.5)
}

fn focus_filter(app: &mut nsh_testing::Headless) {
    app.type_text("label:Filter assets…", "").unwrap();
}

fn wait_for_action_visible(app: &mut nsh_testing::Headless, key: &str) {
    for _ in 0..40 {
        if action_visible(app, key) {
            return;
        }
        app.wait(Duration::from_millis(25)).unwrap();
    }
    assert!(
        action_visible(app, key),
        "expected action bar for `{key}` to become visible"
    );
}

fn scroll_until_shown(app: &mut nsh_testing::Headless, text: &str, delta: f32) {
    for _ in 0..30 {
        if app.screen().shows(text) {
            return;
        }
        app.scroll("label:Session details", px(delta)).unwrap();
    }
    assert!(app.screen().shows(text), "scrolling did not reach {text}");
}

fn enter_outcomes(app: &nsh_testing::Headless) -> Vec<String> {
    app.screen()
        .texts()
        .into_iter()
        .filter(|text| text.starts_with("opened:") || text.starts_with("jumped:"))
        .map(ToOwned::to_owned)
        .collect()
}

#[test]
fn virtualizes_long_asset_list_and_lazy_mounts_row_actions() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    assert!(!app.screen().shows("Asset 119"));
    let link000 = "role:link[Asset 000, Web page, Assistant]";
    let jump000 = "role:button[Jump to message · Asset 000]";
    assert!(!action_visible(&app, "asset-000"));

    app.hover(link000).unwrap();
    wait_for_action_visible(&mut app, "asset-000");

    app.press(jump000).unwrap();
    app.wait_for("text:jumped:asset-000").unwrap();

    let mut rest_app = start_fixture();
    rest_app.wait_for("text:Asset 000").unwrap();
    assert!(!action_visible(&rest_app, "asset-000"));
    rest_app.press(jump000).unwrap();
    rest_app.wait_for("text:opened:asset-000").unwrap();
    assert!(!rest_app.screen().shows("jumped:asset-000"));
}

#[test]
fn scroll_reaches_tail_without_show_more_or_stale_hover_leak() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    let link000 = "role:link[Asset 000, Web page, Assistant]";
    let link119 = "role:link[Asset 119, Web page, Assistant]";
    let jump119 = "role:button[Jump to message · Asset 119]";

    app.hover(link000).unwrap();
    wait_for_action_visible(&mut app, "asset-000");

    scroll_until_shown(&mut app, "Asset 119", 600.0);
    assert!(!app.screen().shows("Show more"));
    assert!(!action_visible(&app, "asset-000"));
    assert!(!action_visible(&app, "asset-119"));

    app.hover(link119).unwrap();
    wait_for_action_visible(&mut app, "asset-119");
    app.press(jump119).unwrap();
    app.wait_for("text:jumped:asset-119").unwrap();
}

#[test]
fn filter_and_scroll_recycle_do_not_leak_stale_hover() {
    let link000 = "role:link[Asset 000, Web page, Assistant]";

    let mut app_press_char = start_fixture();
    app_press_char.wait_for("text:Asset 000").unwrap();
    focus_filter(&mut app_press_char);
    app_press_char.hover(link000).unwrap();
    wait_for_action_visible(&mut app_press_char, "asset-000");
    for ch in "Asset 119".chars() {
        app_press_char.press_char(&ch.to_string()).unwrap();
    }
    app_press_char.wait_for("text:Asset 119").unwrap();
    app_press_char
        .wait_for_gone("text:Asset 000", Duration::from_secs(2))
        .unwrap();
    assert!(!action_visible(&app_press_char, "asset-000"));
    assert!(!action_visible(&app_press_char, "asset-119"));

    app_press_char
        .hover("role:link[Asset 119, Web page, Assistant]")
        .unwrap();
    wait_for_action_visible(&mut app_press_char, "asset-119");

    app_press_char.hover("label:Clear search").unwrap();
    app_press_char.press("label:Clear search").unwrap();
    app_press_char.wait_for("text:Asset 000").unwrap();
    app_press_char.wait(Duration::from_millis(100)).unwrap();
    assert!(!action_visible(&app_press_char, "asset-000"));

    let mut app_type_text = start_fixture();
    app_type_text.wait_for("text:Asset 000").unwrap();
    app_type_text.hover(link000).unwrap();
    wait_for_action_visible(&mut app_type_text, "asset-000");
    app_type_text
        .type_text("label:Filter assets…", "Asset 119")
        .unwrap();
    app_type_text.wait_for("text:Asset 119").unwrap();
    app_type_text
        .wait_for_gone("text:Asset 000", Duration::from_secs(2))
        .unwrap();
    app_type_text.hover("label:Clear search").unwrap();
    app_type_text.press("label:Clear search").unwrap();
    app_type_text.wait_for("text:Asset 000").unwrap();
    app_type_text.wait(Duration::from_millis(100)).unwrap();
    assert!(!action_visible(&app_type_text, "asset-000"));

    let mut app_scroll = start_fixture();
    app_scroll.wait_for("text:Asset 000").unwrap();
    app_scroll.hover(link000).unwrap();
    wait_for_action_visible(&mut app_scroll, "asset-000");
    scroll_until_shown(&mut app_scroll, "Asset 119", 600.0);
    assert!(!action_visible(&app_scroll, "asset-000"));
    assert!(!action_visible(&app_scroll, "asset-119"));
    app_scroll.hover("label:Filter assets…").unwrap();
    app_scroll.wait(Duration::from_millis(100)).unwrap();
    scroll_until_shown(&mut app_scroll, "Asset 000", -600.0);
    app_scroll.wait(Duration::from_millis(100)).unwrap();
    assert!(!action_visible(&app_scroll, "asset-000"));

    let mut app_inplace = start_fixture();
    app_inplace.wait_for("text:Asset 000").unwrap();
    app_inplace.press("label:Arm replace head").unwrap();
    app_inplace.hover(link000).unwrap();
    wait_for_action_visible(&mut app_inplace, "asset-000");
    app_inplace
        .wait_for_within("text:Asset 999", Duration::from_secs(2))
        .unwrap();
    wait_for_action_visible(&mut app_inplace, "asset-999");
    app_inplace.hover("label:Filter assets…").unwrap();
    app_inplace.wait(Duration::from_millis(100)).unwrap();
    assert!(!action_visible(&app_inplace, "asset-999"));
}

#[test]
fn context_menu_and_restore_focus_guard_against_rebinding() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    app.press("label:Arm replace head").unwrap();
    app.right_click("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:menuitem[Open link]").unwrap();

    app.wait_for_within("text:Asset 999", Duration::from_secs(2))
        .unwrap();
    app.wait_for("text:replaced:true").unwrap();
    app.wait_for_gone("role:menuitem[Open link]", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().shows("opened:"));
    assert!(!app.screen().shows("opened:asset-000"));
    assert!(!app.screen().shows("opened:asset-999"));

    app.right_click("role:link[Asset 999, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:menuitem[Open link]").unwrap();
    app.press("role:menuitem[Open link]").unwrap();
    app.wait_for("text:opened:asset-999").unwrap();

    let mut restore_app = start_fixture();
    restore_app.wait_for("text:Asset 000").unwrap();
    restore_app
        .press("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    restore_app.wait_for("text:opened:asset-000").unwrap();
    restore_app.press("label:Restore last focus").unwrap();
    restore_app.wait_for("text:restored:true").unwrap();

    restore_app
        .press("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    restore_app.wait_for("text:opened:asset-000").unwrap();
    restore_app.press("label:Replace head now").unwrap();
    restore_app.wait_for("text:Asset 999").unwrap();
    restore_app.press("label:Restore last focus").unwrap();
    restore_app.wait_for("text:restored:false").unwrap();
    assert!(!action_visible(&restore_app, "asset-999"));
}

#[test]
fn keyboard_tab_and_shift_tab_visit_row_actions_symmetrically() {
    let mut probe = start_fixture();
    probe.wait_for("text:Asset 000").unwrap();
    focus_filter(&mut probe);
    let mut tabs_to_link000 = None;
    for step in 1..=10 {
        probe.press_key("tab").unwrap();
        if action_visible(&probe, "asset-000") {
            tabs_to_link000 = Some(step);
            break;
        }
    }
    let tabs_to_link000 = tabs_to_link000.expect("Tab never reached Asset 000");

    for (offset, expected_outcome, expected_clip) in [
        (0, Some("opened:asset-000"), None),
        (1, None, Some("https://example.org/asset-000")),
        (2, Some("jumped:asset-000"), None),
        (3, Some("opened:asset-001"), None),
    ] {
        let mut clone = start_fixture();
        clone.wait_for("text:Asset 000").unwrap();
        focus_filter(&mut clone);
        for _ in 0..(tabs_to_link000 + offset) {
            clone.press_key("tab").unwrap();
        }
        clone.press_key("enter").unwrap();
        clone.wait(Duration::from_millis(100)).unwrap();
        if let Some(expected) = expected_outcome {
            assert!(
                enter_outcomes(&clone).iter().any(|text| text == expected),
                "forward offset {offset}: expected {expected}, got {:?}",
                enter_outcomes(&clone)
            );
        }
        if let Some(expected) = expected_clip {
            assert_eq!(clone.screen().clipboard(), Some(expected));
        }
    }

    for (back_steps, expected_outcome, expected_clip) in [
        (1, Some("jumped:asset-000"), None),
        (2, None, Some("https://example.org/asset-000")),
        (3, Some("opened:asset-000"), None),
    ] {
        let mut clone = start_fixture();
        clone.wait_for("text:Asset 000").unwrap();
        focus_filter(&mut clone);
        for _ in 0..(tabs_to_link000 + 3) {
            clone.press_key("tab").unwrap();
        }
        for _ in 0..back_steps {
            clone.press_key("shift+tab").unwrap();
        }
        clone.press_key("enter").unwrap();
        clone.wait(Duration::from_millis(100)).unwrap();
        if let Some(expected) = expected_outcome {
            assert!(
                enter_outcomes(&clone).iter().any(|text| text == expected),
                "reverse back {back_steps}: expected {expected}, got {:?}",
                enter_outcomes(&clone)
            );
        }
        if let Some(expected) = expected_clip {
            assert_eq!(clone.screen().clipboard(), Some(expected));
        }
    }
}

#[test]
fn lazy_context_menu_opens_and_filters_reach_virtualized_tail() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 000").unwrap();

    assert!(!app.screen().matches("role:menuitem[Open link]").unwrap());

    app.right_click("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:menuitem[Open link]").unwrap();
    app.wait_for("role:menuitem[Jump to message]").unwrap();

    app.press("role:menuitem[Open link]").unwrap();
    app.wait_for("text:opened:asset-000").unwrap();
    app.wait_for_gone("role:menuitem[Open link]", Duration::from_secs(2))
        .unwrap();

    app.type_text("label:Filter assets…", "Asset 119").unwrap();
    app.wait_for("text:Asset 119").unwrap();
    app.wait_for_gone("text:Asset 000", Duration::from_secs(2))
        .unwrap();

    app.press("label:Clear search").unwrap();
    app.wait_for("text:Asset 000").unwrap();
}

#[test]
fn tooltips_appear_on_first_hover_and_keyboard_focus() {
    let mut mac_app = start_fixture_with_os(Os::MacOs);
    mac_app.wait_for("text:Asset 000").unwrap();
    mac_app
        .hover("role:link[Asset 000, Web page, Assistant]")
        .unwrap();
    mac_app.wait(Duration::from_millis(700)).unwrap();
    assert!(
        mac_app.screen().shows("https://example.org/asset-000"),
        "expected URL tooltip on first hover, got {:?}",
        mac_app.screen().texts()
    );
    mac_app.hover("role:button[Copy link · Asset 000]").unwrap();
    mac_app.wait(Duration::from_millis(700)).unwrap();
    assert!(
        mac_app.screen().shows("Copy link"),
        "expected Copy link tooltip on first hover, got {:?}",
        mac_app.screen().texts()
    );

    let mut linux_app = start_fixture_with_os(Os::Linux);
    linux_app.wait_for("text:Asset 000").unwrap();
    focus_filter(&mut linux_app);
    let mut reached_asset = false;
    for _ in 0..15 {
        linux_app.press_key("tab").unwrap();
        if action_visible(&linux_app, "asset-000") {
            reached_asset = true;
            break;
        }
    }
    assert!(reached_asset, "Tab never reached Asset 000");
    linux_app.wait(Duration::from_millis(200)).unwrap();
    assert!(
        linux_app.screen().shows("https://example.org/asset-000"),
        "expected URL tooltip on first keyboard focus, got {:?}",
        linux_app.screen().texts()
    );
    for _ in 0..3 {
        linux_app.press_key("tab").unwrap();
    }
    linux_app.press_key("shift+tab").unwrap();
    linux_app.wait(Duration::from_millis(200)).unwrap();
    assert!(
        linux_app.screen().shows("Jump to message"),
        "expected Jump to message tooltip on Shift+Tab focus, got {:?}",
        linux_app.screen().texts()
    );
}

#[test]
fn context_menu_closes_when_list_shrinks_cell_into_spare_pool() {
    let mut app = start_fixture();
    app.wait_for("text:Asset 005").unwrap();

    app.press("label:Arm shrink to 2").unwrap();
    app.right_click("role:link[Asset 005, Web page, Assistant]")
        .unwrap();
    app.wait_for("role:menuitem[Open link]").unwrap();

    app.wait_for_gone("text:Asset 005", Duration::from_secs(2))
        .unwrap();
    app.wait_for_gone("role:menuitem[Open link]", Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().shows("opened:asset-005"));
    assert!(!app.screen().shows("opened:https://example.org/asset-005"));
}
