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
struct Pr15MigrationTestHost;

#[nsh_core::element::class]
impl Pr15MigrationTestHost {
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

fn start_pr15_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr15MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr15/maka-ui-pr15-migration.tsx")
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
fn pr15_wave11_migrated_workbench_shell_and_chat_surfaces_work_end_to_end_in_quickjs() {
    let mut app = start_pr15_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr15-migration-root").unwrap();

    // 1. Live theme switching: Light -> Dark -> Paper Light #101010 -> High Contrast -> Light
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

    // 2. ViewSegmentGroup switches Conversation -> Transcript -> Changes
    app.press("id:seg-transcript").unwrap();
    app.wait_for("text:sel:sess-wave11|view:transcript|disc:1|more:0|tab:assets|open:none|sub:0")
        .unwrap();
    app.press("id:seg-changes").unwrap();
    app.wait_for("text:sel:sess-wave11|view:changes|disc:1|more:0|tab:assets|open:none|sub:0")
        .unwrap();

    // 3. Sidebar selection switches between session rows and Automations, and toggles '...' open state
    app.press("id:sidebar-row-more").unwrap();
    app.wait_for("text:sel:sess-wave11|view:changes|disc:1|more:1|tab:assets|open:none|sub:0")
        .unwrap();
    app.press("id:sidebar-row-audit").unwrap();
    app.wait_for("text:sel:sess-audit|view:changes|disc:1|more:1|tab:assets|open:none|sub:0")
        .unwrap();
    app.press("id:sidebar-row-automations").unwrap();
    app.wait_for("text:sel:automations|view:changes|disc:1|more:1|tab:assets|open:none|sub:0")
        .unwrap();

    // 4. Disclosure toggles expanded details cleanly
    app.wait_for("id:disclosure-details").unwrap();
    app.press("label:Inspect Wave 11 verification results")
        .unwrap();
    app.wait_for("text:sel:automations|view:changes|disc:0|more:1|tab:assets|open:none|sub:0")
        .unwrap();

    // 5. Real InteractionComposer renders question options and SessionInspector renders assets
    app.wait_for("text:Choose Wave 11 rollout verification target")
        .unwrap();
    app.wait_for("text:Full 40-theme WCAG matrix").unwrap();
    app.wait_for("text:WorkspaceBrowser.tsx").unwrap();
}

#[test]
fn pr15_wave11_paper_light_dark_sidebar_polarity_isolation() {
    let mut app = start_pr15_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr15-migration-root").unwrap();

    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0")
        .unwrap();

    let probe = app
        .screen()
        .match_texts("id:pr15-style-probe")
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

    let mut canvas_hex = "";
    let mut canvas_dark = "";
    let mut sel_uses_sheet = "";
    let mut sel_rest_dark = "";
    let mut sel_hover_dark = "";
    let mut sel_press_dark = "";
    for part in probe.split('|') {
        if let Some(v) = part.strip_prefix("canvas:") {
            canvas_hex = v;
        } else if let Some(v) = part.strip_prefix("canvasDark:") {
            canvas_dark = v;
        } else if let Some(v) = part.strip_prefix("selUsesSheet:") {
            sel_uses_sheet = v;
        } else if let Some(v) = part.strip_prefix("selRestDark:") {
            sel_rest_dark = v;
        } else if let Some(v) = part.strip_prefix("selHoverDark:") {
            sel_hover_dark = v;
        } else if let Some(v) = part.strip_prefix("selPressDark:") {
            sel_press_dark = v;
        }
    }

    assert_eq!(canvas_hex.to_lowercase(), "#101010");
    assert_eq!(canvas_dark, "1", "Paper Light #101010 canvas must be dark");
    assert_eq!(
        sel_uses_sheet, "1",
        "Paper Light #101010 selected sidebar row must resolve onto sheet surface"
    );
    assert_eq!(
        sel_rest_dark, "0",
        "Selected sidebar row rest fill must remain light on Paper Light #101010 sidebar"
    );
    assert_eq!(
        sel_hover_dark, "0",
        "Selected sidebar row hover fill must preserve light polarity"
    );
    assert_eq!(
        sel_press_dark, "0",
        "Selected sidebar row press fill must preserve light polarity"
    );
}

#[test]
fn pr15_wave11_stacked_sidebar_buttons_and_terminal_runtime_theme_switching() {
    // 1. Desktop: verify multi-child stacked sidebar Button places subtitle below title
    let mut desktop = start_pr15_migration_fixture(Idiom::Desktop);
    desktop.wait_for("id:pr15-migration-root").unwrap();
    let title_bounds = desktop
        .screen()
        .layout("text:Wave 11 Zero-Legacy Migration")
        .unwrap()
        .unwrap()
        .bounds;
    let subtitle_bounds = desktop
        .screen()
        .layout("text:10 core workbench files · 40 themes")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        subtitle_bounds.origin.y > title_bounds.origin.y,
        "Sidebar subtitle must stack below title: title={title_bounds:?}, subtitle={subtitle_bounds:?}"
    );

    // 2. Terminal: verify runtime theme switching works without top-level cached theme()
    let mut term = start_pr15_migration_fixture(Idiom::Terminal);
    term.wait_for("id:pr15-migration-root").unwrap();
    term.wait_for("text:theme:light|dark:1|hc:0|term:1")
        .unwrap();
    term.press("id:theme-dark").unwrap();
    term.wait_for("text:theme:dark|dark:1|hc:0|term:1").unwrap();
    term.press("id:theme-paper-mixed").unwrap();
    term.wait_for("text:theme:paper-mixed|dark:1|hc:0|term:1")
        .unwrap();
    term.press("id:theme-high-contrast").unwrap();
    term.wait_for("text:theme:high-contrast|dark:1|hc:0|term:1")
        .unwrap();
    // Interactive ViewSegment and Disclosure stay responsive after runtime theme switching in Terminal mode
    term.press("id:seg-transcript").unwrap();
    term.wait_for("text:sel:sess-wave11|view:transcript|disc:1|more:0|tab:assets|open:none|sub:0")
        .unwrap();
    term.press("label:Inspect Wave 11 verification results")
        .unwrap();
    term.wait_for("text:sel:sess-wave11|view:transcript|disc:0|more:0|tab:assets|open:none|sub:0")
        .unwrap();
}
