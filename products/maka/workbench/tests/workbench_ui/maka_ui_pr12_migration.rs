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
struct Pr12MigrationTestHost;

#[nsh_core::element::class]
impl Pr12MigrationTestHost {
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

fn start_pr12_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr12MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr12/maka-ui-pr12-migration.tsx")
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
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn pr12_wave8_migrated_baka_computer_room_and_quick_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr12_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr12-migration-root").unwrap();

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

    // 2. SidebarNavRow switches active nav tab
    app.press("label:Rooms").unwrap();
    app.wait_for("text:nav:rooms|mode:delegated|mem:worker-1|ch:0|q:q1|qran:0|rst:0|snew:0|wsl:0")
        .unwrap();

    // 3. BakaTaskActions toggles handoff mode and BakaMemberStrip selects worker
    app.press("label:Take over").unwrap();
    app.wait_for("text:nav:rooms|mode:direct|mem:worker-1|ch:0|q:q1|qran:0|rst:0|snew:0|wsl:0")
        .unwrap();

    // 4. BakaChoiceCard option selection and Confirm submit
    app.press("label:Canary desktop channel").unwrap();
    app.press("label:Submit decision").unwrap();
    app.wait_for("text:nav:rooms|mode:direct|mem:worker-1|ch:1|q:q1|qran:0|rst:0|snew:0|wsl:0")
        .unwrap();
    app.wait_for("text:Selected: Canary desktop channel")
        .unwrap();

    // 5. QuickRow selection & QuickFooter action
    app.press("label:Switch Workspace Branch").unwrap();
    app.press("label:Run command").unwrap();
    app.wait_for("text:nav:rooms|mode:direct|mem:worker-1|ch:1|q:q2|qran:1|rst:0|snew:0|wsl:0")
        .unwrap();

    // 6. RoomScheduledPanel New button & WslActivationPanel Retry button
    app.press("label:New").unwrap();
    app.press("label:Retry").unwrap();
    app.wait_for("text:nav:rooms|mode:direct|mem:worker-1|ch:1|q:q2|qran:1|rst:0|snew:1|wsl:1")
        .unwrap();

    // 7. ComputerSwitcher popover distinguishes Reconnecting, No route, Unreachable, Access denied, and Offline
    app.press("id:pr12-computer-switcher").unwrap();
    app.wait_for("text:Reconnecting…").unwrap();
    app.wait_for("text:No route").unwrap();
    app.wait_for("text:Unreachable").unwrap();
    app.wait_for("text:Access denied").unwrap();
    app.wait_for("text:Offline").unwrap();
    app.press("id:pr12-computer-switcher").unwrap();

    // 8. BakaRestart opens confirmation dialog and cancels cleanly
    app.press("label:Start Baka over").unwrap();
    app.wait_for("text:Start Baka over?").unwrap();
    app.press("label:Cancel").unwrap();
}

#[test]
fn pr12_wave8_paper_light_dark_sidebar_polarity_isolation() {
    let mut app = start_pr12_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr12-migration-root").unwrap();

    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr12-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

    let mut canvas_hex = "";
    let mut sheet_hex = "";
    let mut group_hex = "";
    let mut sb_sel_hex = "";
    let mut sel_nav_fg = "";
    let mut unsel_nav_fg = "";
    let mut uses_sheet = "";
    for part in probe.split('|') {
        if let Some(v) = part.strip_prefix("canvas:") {
            canvas_hex = v;
        } else if let Some(v) = part.strip_prefix("sheet:") {
            sheet_hex = v;
        } else if let Some(v) = part.strip_prefix("group:") {
            group_hex = v;
        } else if let Some(v) = part.strip_prefix("sbSelBg:") {
            sb_sel_hex = v;
        } else if let Some(v) = part.strip_prefix("selNavFg:") {
            sel_nav_fg = v;
        } else if let Some(v) = part.strip_prefix("unselNavFg:") {
            unsel_nav_fg = v;
        } else if let Some(v) = part.strip_prefix("usesSheet:") {
            uses_sheet = v;
        }
    }

    assert_eq!(canvas_hex.to_lowercase(), "#101010");
    assert_eq!(
        uses_sheet, "1",
        "Paper Light #101010 sidebar must resolve sidebarSelectedUsesSheet=true"
    );
    assert_eq!(
        sb_sel_hex.to_lowercase(),
        sheet_hex.to_lowercase(),
        "Selected SidebarNavRow on Paper Light #101010 must use surfaces.sheet.background"
    );
    assert_ne!(
        sel_nav_fg.to_lowercase(),
        unsel_nav_fg.to_lowercase(),
        "Selected SidebarNavRow foreground ({sel_nav_fg}) must isolate polarity from dark-canvas unselected foreground ({unsel_nav_fg})"
    );
    assert_ne!(
        group_hex.to_lowercase(),
        "#101010",
        "Main panel RoomScheduledPanel group cards must never inherit dark sidebar #101010"
    );
}

#[test]
fn pr12_wave8_button_row_and_card_layouts_stay_within_bounds() {
    let mut app = start_pr12_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr12-migration-root").unwrap();

    // 1. BakaChoiceCard option button keeps title above description inside button right edge
    let opt_btn = app
        .screen()
        .layout("label:Canary desktop channel")
        .unwrap()
        .unwrap()
        .bounds;
    let opt_title = app
        .screen()
        .layout("text:Canary desktop channel")
        .unwrap()
        .unwrap()
        .bounds;
    let opt_desc = app
        .screen()
        .layout("text:Ship to internal macOS and Linux testers first")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        opt_desc.origin.y > opt_title.origin.y,
        "BakaChoiceCard option description must stack below option label: title={opt_title:?}, desc={opt_desc:?}"
    );
    assert!(
        opt_desc.origin.x + opt_desc.size.width <= opt_btn.origin.x + opt_btn.size.width + px(0.5),
        "BakaChoiceCard option description must stay within button right edge: btn={opt_btn:?}, desc={opt_desc:?}"
    );

    // 2. RoomInviteCard stacks title above Join room subtitle inside card bounds
    let invite_btn = app
        .screen()
        .layout("label:Join room")
        .unwrap()
        .unwrap()
        .bounds;
    let invite_title = app
        .screen()
        .layout("text:Room invitation")
        .unwrap()
        .unwrap()
        .bounds;
    let invite_sub = app
        .screen()
        .layout("label:Join room >> text:Join room")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        invite_sub.origin.y > invite_title.origin.y,
        "RoomInviteCard subtitle must stack below Room invitation title: title={invite_title:?}, sub={invite_sub:?}"
    );
    assert!(
        invite_title.origin.x + invite_title.size.width
            <= invite_btn.origin.x + invite_btn.size.width + px(0.5),
        "RoomInviteCard title must stay within card bounds: btn={invite_btn:?}, title={invite_title:?}"
    );

    // 3. QuickRow stays single-row height and within card bounds
    let q_row = app
        .screen()
        .layout("label:Open Design System Checklist")
        .unwrap()
        .unwrap()
        .bounds;
    let q_card = app
        .screen()
        .layout("id:pr12-quick-card")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        q_row.size.height <= px(40.0),
        "QuickRow must stay compact 36pt single-row height: row={q_row:?}"
    );
    assert!(
        q_row.origin.x + q_row.size.width <= q_card.origin.x + q_card.size.width + px(0.5),
        "QuickRow must stay within Quick card right edge: card={q_card:?}, row={q_row:?}"
    );

    // 4. BakaMemberStrip selected ('bare') and unselected ('quiet') pills keep identical 24px height
    //    both before and after switching selection (zero height jump regression)
    let m1_sel = "label:UI Reviewer · Working";
    let m2_sel = "label:Rust Verifier on Linux Build Box · Waiting";
    let m1_before = app.screen().layout(m1_sel).unwrap().unwrap().bounds;
    let m2_before = app.screen().layout(m2_sel).unwrap().unwrap().bounds;
    assert!(
        (m1_before.size.height - px(24.0)).abs() <= px(0.5),
        "Selected BakaMemberStrip pill must stay 24px tall: {m1_before:?}"
    );
    assert!(
        (m2_before.size.height - px(24.0)).abs() <= px(0.5),
        "Unselected BakaMemberStrip pill must stay 24px tall (no quiet minHeight inflation): {m2_before:?}"
    );
    app.press(m2_sel).unwrap();
    app.wait_for(
        "text:nav:conversations|mode:delegated|mem:worker-2|ch:0|q:q1|qran:0|rst:0|snew:0|wsl:0",
    )
    .unwrap();
    let m1_after = app.screen().layout(m1_sel).unwrap().unwrap().bounds;
    let m2_after = app.screen().layout(m2_sel).unwrap().unwrap().bounds;
    assert!(
        (m1_after.size.height - px(24.0)).abs() <= px(0.5),
        "Deselected BakaMemberStrip pill must stay 24px tall after toggle: {m1_after:?}"
    );
    assert!(
        (m2_after.size.height - px(24.0)).abs() <= px(0.5),
        "Newly selected BakaMemberStrip pill must stay 24px tall after toggle: {m2_after:?}"
    );
}

#[test]
fn pr12_wave8_terminal_live_retheme_keeps_zero_shadows_and_flat_radii() {
    let mut app = start_pr12_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr12-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();

    for (button_id, expected_theme) in [
        ("id:theme-dark", "text:theme:dark|dark:1|hc:0|term:1"),
        (
            "id:theme-paper-mixed",
            "text:theme:paper-mixed|dark:1|hc:0|term:1",
        ),
        (
            "id:theme-high-contrast",
            "text:theme:high-contrast|dark:1|hc:0|term:1",
        ),
    ] {
        app.press(button_id).unwrap();
        app.wait_for(expected_theme).unwrap();
        let probe = app
            .screen()
            .match_texts("id:pr12-style-probe")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert!(
            probe.contains("floatShadow:none"),
            "Terminal mode must omit floating shadows after live retheme ({button_id}): {probe}"
        );
        assert!(
            probe.contains("inputRadius:0"),
            "Terminal mode must flatten input border radius to 0 ({button_id}): {probe}"
        );
        assert!(
            probe.contains("usesSheet:0"),
            "Terminal mode must keep sidebarSelectedUsesSheet=false ({button_id}): {probe}"
        );
    }
}
