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

#[nsh_core::element::class]
struct Pr14MigrationTestHost;

#[nsh_core::element::class]
impl Pr14MigrationTestHost {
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

fn start_pr14_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    start_pr14_migration_fixture_with_scenario(idiom, None)
}

fn start_pr14_migration_fixture_with_scenario(
    idiom: Idiom,
    scenario: Option<&str>,
) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr14MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr14/maka-ui-pr14-migration.tsx")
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
        viewport: Size::new(px(1360.0), px(900.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    if let Some(name) = scenario {
        let mut params = serde_json::Map::new();
        params.insert(
            "scenario".into(),
            nsh_engine::JsonValue::String(name.into()),
        );
        config.host.set_params(params);
    }
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn pr14_wave10_migrated_code_quick_and_feedback_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr14_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr14-migration-root").unwrap();

    // 1. Live theme switching across Light -> Dark -> Paper #101010 -> High Contrast -> Light
    app.wait_for("text:theme:light|dark:0|hc:0|term:0").unwrap();
    app.press("id:theme-dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0|term:0").unwrap();
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();
    app.press("id:theme-high-contrast").unwrap();
    app.wait_for("text:theme:high-contrast|dark:0|hc:1|term:0")
        .unwrap();
    app.press("id:theme-light").unwrap();
    app.wait_for("text:theme:light|dark:0|hc:0|term:0").unwrap();

    // 2. CurrentDiff SegmentedControl switches Unified -> Split and toggles Viewed
    app.press("label:Split").unwrap();
    app.press("label:Mark file as viewed").unwrap();

    // 3. Automation row selection updates state cleanly
    app.press("id:auto-row-auto-pr").unwrap();
    app.wait_for("text:auto:auto-pr|retry:0|cap:1|share:none")
        .unwrap();

    // 4. FloatingNoticeCapsule action & dismiss
    app.press("label:Reconnect").unwrap();
    app.wait_for("text:auto:auto-pr|retry:1|cap:1|share:none")
        .unwrap();
    app.press("label:Dismiss").unwrap();
    app.wait_for("text:auto:auto-pr|retry:1|cap:0|share:none")
        .unwrap();

    // 5. ModelShare SharedSourceRow renders live status & disconnect action
    app.wait_for("text:Studio Mac Mini · Shared Claude & Gemini pool")
        .unwrap();
}

#[test]
fn pr14_wave10_paper_light_dark_sidebar_polarity_isolation() {
    let mut app = start_pr14_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr14-migration-root").unwrap();

    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr14-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

    let mut canvas_hex = "";
    let mut fb_opposite = "";
    let mut fb_bg = "";
    let mut fb_dark = "";
    let mut fb_host_text = "";
    let mut top_highlight = "";
    for part in probe.split('|') {
        if let Some(v) = part.strip_prefix("canvas:") {
            canvas_hex = v;
        } else if let Some(v) = part.strip_prefix("fbChromeOpposite:") {
            fb_opposite = v;
        } else if let Some(v) = part.strip_prefix("fbChromeBg:") {
            fb_bg = v;
        } else if let Some(v) = part.strip_prefix("fbChromeDark:") {
            fb_dark = v;
        } else if let Some(v) = part.strip_prefix("fbChromeHostText:") {
            fb_host_text = v;
        } else if let Some(v) = part.strip_prefix("topHighlight:") {
            top_highlight = v;
        }
    }

    assert_eq!(canvas_hex.to_lowercase(), "#101010");
    assert_eq!(
        fb_opposite, "1",
        "Paper Light #101010 sidebar must detect opposite polarity in Feedback chrome recipe"
    );
    assert_eq!(
        fb_dark, "1",
        "Feedback chrome container ({fb_bg}) must stay dark on dark #101010 sidebar"
    );
    assert_ne!(
        fb_host_text.to_lowercase(),
        "#101010",
        "Feedback chrome host text must stay light on dark #101010 sidebar"
    );
    assert_eq!(
        top_highlight, "none",
        "Flat Paper look must omit top inset highlight shadow"
    );
}

#[test]
fn pr14_wave10_vertical_button_stacking_and_compact_heights_stay_stable() {
    let mut app = start_pr14_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr14-migration-root").unwrap();

    // 1. Automation multi-child vertical Button stacks title above schedule caption
    let title_bounds = app
        .screen()
        .layout("text:Nightly Design System Audit")
        .unwrap()
        .unwrap()
        .bounds;
    let caption_bounds = app
        .screen()
        .layout("text:Every weekday at 09:00 · 40 themes")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        caption_bounds.origin.y > title_bounds.origin.y,
        "Automation caption must stack below title: title={title_bounds:?}, caption={caption_bounds:?}"
    );

    // 2. Selected (bare) and unselected (subtle) Automation rows keep identical vertical height
    let row_sel = app
        .screen()
        .layout("id:auto-row-auto-ci")
        .unwrap()
        .unwrap()
        .bounds;
    let row_unsel = app
        .screen()
        .layout("id:auto-row-auto-pr")
        .unwrap()
        .unwrap()
        .bounds;
    // Toggle selection onto row 2 and confirm switching subtle -> bare keeps identical height
    let row2_before = row_unsel.size.height;
    app.press("id:auto-row-auto-pr").unwrap();
    app.wait_for("text:auto:auto-pr|retry:0|cap:1|share:none")
        .unwrap();
    let row2_after = app
        .screen()
        .layout("id:auto-row-auto-pr")
        .unwrap()
        .unwrap()
        .bounds
        .size
        .height;
    assert!(
        (row2_before - row2_after).abs() <= px(0.5),
        "Switching subtle -> bare on Automation row must not shift height: before={row2_before:?}, after={row2_after:?}"
    );
    assert!(
        (row_sel.size.height - row_unsel.size.height).abs() <= px(1.0),
        "Bare selected and subtle unselected Automation rows must match height within 1pt rounding: sel={row_sel:?}, unsel={row_unsel:?}"
    );

    // 3. Compact Feedback action button stays 24px tall
    let reconnect_btn = app
        .screen()
        .layout("label:Reconnect")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        (reconnect_btn.size.height - px(24.0)).abs() <= px(0.5),
        "CompactFeedbackButton must stay 24px tall: {reconnect_btn:?}"
    );
}

#[test]
fn pr14_wave10_terminal_idiom_renders_and_live_rethemes_without_shadows() {
    let mut app = start_pr14_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr14-migration-root").unwrap();

    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();
    app.press("id:theme-dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0|term:1").unwrap();
    app.press("id:theme-high-contrast").unwrap();
    app.wait_for("text:theme:high-contrast|dark:1|hc:0|term:1")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr14-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(
        probe.contains("topHighlight:none"),
        "Terminal mode must strip top highlight shadows: {probe}"
    );
}

#[test]
fn pr14_wave10_discovery_switch_restarts_disconnected_watch_and_releases_lock() {
    let mut app =
        start_pr14_migration_fixture_with_scenario(Idiom::Desktop, Some("discovery-watch"));
    app.wait_for("id:discovery-watch-root").unwrap();

    // 1. Initial watch stream delivers plan at rev 1 and disconnects
    app.wait_for("text:Nightly Discovery").unwrap();
    app.wait_for("text:Status updates disconnected. Refresh to reconnect.")
        .unwrap();
    app.wait_for("text:watches:1|controls:none").unwrap();

    // 2. Toggle switch while disconnected -> must restart watch(), receive rev 2, and release pressedSwitch
    app.press("label:Pause").unwrap();
    app.wait_for("text:watches:2|controls:pause").unwrap();
    app.wait_for("label:Resume").unwrap();

    // 3. Follow-up switch toggle, Check now, Edit, and Delete all succeed without being stuck by pressedSwitch
    app.press("label:Resume").unwrap();
    app.wait_for("text:watches:2|controls:pause,resume")
        .unwrap();
    app.wait_for("label:Pause").unwrap();

    app.press("label:Check now").unwrap();
    app.wait_for("text:watches:2|controls:pause,resume,trigger_now")
        .unwrap();

    app.press("label:Edit plan").unwrap();
    app.wait_for("text:Investigation direction").unwrap();
    app.press("label:Cancel").unwrap();
    app.wait_for("label:Edit plan").unwrap();

    app.press("label:More").unwrap();
    app.wait_for("label:Delete").unwrap();
    app.press("label:Delete").unwrap();
    app.wait_for("text:Delete this plan?").unwrap();
    app.press("label:Delete").unwrap();
    app.wait_for("text:watches:2|controls:pause,resume,trigger_now,delete")
        .unwrap();
}
