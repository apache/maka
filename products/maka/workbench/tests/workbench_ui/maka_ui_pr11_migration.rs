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
struct Pr11MigrationTestHost;

#[nsh_core::element::class]
impl Pr11MigrationTestHost {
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

fn start_pr11_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr11MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr11/maka-ui-pr11-migration.tsx")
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
fn pr11_wave7_migrated_baka_session_composer_and_stage_components_work_end_to_end_in_quickjs() {
    let mut app = start_pr11_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr11-migration-root").unwrap();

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

    // 2. CollapsedBakaNeedsYou triggers sidebar reveal
    app.press("label:Needs you").unwrap();
    app.wait_for("text:sb:1|wk:none|acc:workspace_write|role:design-reviewer|wt:cur|jmp:0|dism:0|sent:0|lp:none")
        .unwrap();

    // 3. BakaWorkerPills expand/collapse toggle with tabular count
    app.press("id:baka-worker-pills-toggle").unwrap();
    app.wait_for("text:Review notes").unwrap();
    app.press("id:baka-worker-pills-toggle").unwrap();

    // 4. BakaChoiceViewportStrip next step & 2-step confirm dismiss all
    app.press("label:Next pending choice").unwrap();
    app.wait_for("text:sb:1|wk:none|acc:workspace_write|role:design-reviewer|wt:cur|jmp:1|dism:0|sent:0|lp:none")
        .unwrap();
    app.press("label:Dismiss all pending choices").unwrap();
    app.wait_for("label:Confirm dismiss all pending choices")
        .unwrap();
    app.press("label:Confirm dismiss all pending choices")
        .unwrap();
    app.wait_for("text:sb:1|wk:none|acc:workspace_write|role:design-reviewer|wt:cur|jmp:1|dism:1|sent:0|lp:none")
        .unwrap();

    // 5. SessionPermissionsSelect popover opens and updates workspace access
    app.press("label:Sandbox and approvals").unwrap();
    app.wait_for("label:Read only").unwrap();
    app.press("label:Read only").unwrap();
    app.wait_for(
        "text:sb:1|wk:none|acc:read_only|role:design-reviewer|wt:cur|jmp:1|dism:1|sent:0|lp:none",
    )
    .unwrap();

    // 6. StageFloatingComposer expands live mini-transcript
    app.press("label:Expand conversation").unwrap();
    app.wait_for("text:Expanded live mini-transcript preview.")
        .unwrap();
}

#[test]
fn pr11_wave7_paper_light_dark_sidebar_polarity_isolation() {
    let mut app = start_pr11_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr11-migration-root").unwrap();

    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr11-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

    let mut canvas_hex = "";
    let mut sheet_hex = "";
    let mut group_hex = "";
    let mut sb_sel_hex = "";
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
        "Selected sidebar row on Paper Light #101010 must use surfaces.sheet.background"
    );
    assert_ne!(
        group_hex.to_lowercase(),
        "#101010",
        "Main panel group cards must never inherit dark sidebar #101010"
    );
}

#[test]
fn pr11_wave7_migrated_surfaces_render_cleanly_and_retheme_in_terminal_idiom() {
    let mut app = start_pr11_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr11-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();
    app.wait_for("text:PR 11 Wave 7 Migration").unwrap();
    app.wait_for("text:Verify Wave 7 visual polish").unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr11-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(
        probe.contains("usesSheet:0") && probe.ends_with("|shadow:0"),
        "Terminal mode must disable sheet sidebar selection and floating boxShadow, got {probe}"
    );

    // Terminal SidebarStatusMark (unread dot ●) must update reactively on live theme switch
    // without stale top-level theme() capture in the platform.idiom === 'terminal' branch.
    let before_dot_color = app.screen().span_style("text:●").unwrap().color;
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:1|hc:0|term:1")
        .unwrap();
    let after_dot_color = app.screen().span_style("text:●").unwrap().color;
    assert_ne!(
        before_dot_color, after_dot_color,
        "Terminal SidebarStatusMark must reactively update color on live theme switch: before={before_dot_color:?}, after={after_dot_color:?}"
    );
}
