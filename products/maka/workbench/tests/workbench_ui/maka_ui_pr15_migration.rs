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

fn start_fixture(entry_rel: &str, width: f32, height: f32, idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr15MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join(entry_rel).canonicalize().unwrap(),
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
        viewport: Size::new(px(width), px(height)),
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

fn start_pr15_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    start_fixture(
        "tests/fixtures/maka-ui-pr15/maka-ui-pr15-migration.tsx",
        1360.0,
        900.0,
        idiom,
    )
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

    // 2. Real ViewSegmentGroup switches Conversation -> Transcript -> Changes
    app.press("id:seg-transcript").unwrap();
    app.wait_for("text:view:transcript|disc:1|tab:assets|open:none|sub:0")
        .unwrap();
    app.press("id:seg-changes").unwrap();
    app.wait_for("text:view:changes|disc:1|tab:assets|open:none|sub:0")
        .unwrap();

    // 3. Real Disclosure toggles expanded details cleanly
    app.wait_for("id:disclosure-details").unwrap();
    app.press("label:Inspect Wave 11 verification results")
        .unwrap();
    app.wait_for("text:view:changes|disc:0|tab:assets|open:none|sub:0")
        .unwrap();

    // 4. Real InteractionComposer renders question options and real SessionInspector renders assets
    app.wait_for("text:Choose Wave 11 rollout verification target")
        .unwrap();
    app.wait_for("text:Full 40-theme WCAG matrix").unwrap();
    app.wait_for("text:WorkspaceBrowser.tsx").unwrap();
}

#[test]
fn pr15_wave11_terminal_runtime_theme_switching() {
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
    // Real ViewSegment and Disclosure stay responsive after runtime theme switching in Terminal mode
    term.press("id:seg-transcript").unwrap();
    term.wait_for("text:view:transcript|disc:1|tab:assets|open:none|sub:0")
        .unwrap();
    term.press("label:Inspect Wave 11 verification results")
        .unwrap();
    term.wait_for("text:view:transcript|disc:0|tab:assets|open:none|sub:0")
        .unwrap();
}

#[test]
fn sidebar_row_stability_real_workspace_browser_themes_stacking_and_actions_menu() {
    let mut app = start_fixture(
        "tests/fixtures/sidebar-row-stability.tsx",
        360.0,
        640.0,
        Idiom::Desktop,
    );
    app.wait_for("text:Selected conversation").unwrap();

    // Enable real two-line conversation rows inside WorkspaceBrowser (homeRoomTitle -> isTwoLine() === true)
    app.send_host_event("enable-two-line-rows", serde_json::Value::Null)
        .unwrap();
    app.wait_for("text:From Release room").unwrap();
    app.wait_for("text:From Design system room").unwrap();

    let assert_real_sidebar_layout_and_menu = |app: &mut nsh_testing::Headless, mode: &str| {
        // 1. Multi-child real WorkspaceBrowser conversation rows stack subtitle below title
        let sel_title = app
            .screen()
            .layout("text:Selected conversation")
            .unwrap()
            .unwrap()
            .bounds;
        let sel_sub = app
            .screen()
            .layout("text:From Release room")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            sel_sub.origin.y > sel_title.origin.y,
            "{mode}: real selected WorkspaceBrowser row subtitle must stack below title: title={sel_title:?}, sub={sel_sub:?}"
        );

        let unsel_title = app
            .screen()
            .layout("text:Alpha review")
            .unwrap()
            .unwrap()
            .bounds;
        let unsel_sub = app
            .screen()
            .layout("text:From Design system room")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            unsel_sub.origin.y > unsel_title.origin.y,
            "{mode}: real unselected WorkspaceBrowser row subtitle must stack below title: title={unsel_title:?}, sub={unsel_sub:?}"
        );

        // 2. Real '...' actions menu button appears on hover and opens real Menu items
        let row = "role:button[Open conversation Selected conversation]";
        let actions_btn = "role:button[Actions for Selected conversation]";
        app.hover(row).unwrap();
        app.wait_until(
            "real session actions button visible",
            Duration::from_secs(2),
            |screen| {
                screen
                    .view_style(actions_btn)
                    .ok()
                    .flatten()
                    .is_some_and(|style| style.opacity > 0.5)
            },
        )
        .unwrap();
        app.press(actions_btn).unwrap();
        app.wait_for("text:Pin").unwrap();
        app.wait_for("text:Archive").unwrap();
        app.press(actions_btn).unwrap();
        app.wait_for_gone("text:Archive", Duration::from_secs(2))
            .unwrap();
    };

    // Light mode
    app.wait_for("text:mode:light|canvas:#f0f2f5|canvasDark:0|selUsesSheet:1|selRestDark:0|selHoverDark:0|selPressDark:0")
        .unwrap();
    assert_real_sidebar_layout_and_menu(&mut app, "light");

    // Dark mode
    app.send_host_event("theme-mode", serde_json::json!("dark"))
        .unwrap();
    app.wait_for("text:mode:dark|canvas:#0b0e14|canvasDark:1|selUsesSheet:1|selRestDark:1|selHoverDark:1|selPressDark:1")
        .unwrap();
    assert_real_sidebar_layout_and_menu(&mut app, "dark");

    // Paper Light with #101010 dark sidebar: real selected row stays light sheet across rest/hover/press
    app.send_host_event("theme-mode", serde_json::json!("paper-mixed"))
        .unwrap();
    app.wait_for("text:mode:paper-mixed|canvas:#101010|canvasDark:1|selUsesSheet:1|selRestDark:0|selHoverDark:0|selPressDark:0")
        .unwrap();
    assert_real_sidebar_layout_and_menu(&mut app, "paper-mixed");

    // Verify real session selection transition in Paper Light dark sidebar
    app.press("role:button[Open conversation Alpha review]")
        .unwrap();
    app.wait_for("text:selected:s-alpha").unwrap();
}
