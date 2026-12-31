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
struct Pr6MigrationTestHost;

#[nsh_core::element::class]
impl Pr6MigrationTestHost {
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

fn start_pr6_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr6MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr6-migration.tsx")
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
        viewport: Size::new(px(1440.0), px(1200.0)),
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
fn pr6_wave2_migrated_settings_and_plugin_surfaces_work_end_to_end_in_quickjs() {
    let mut app = start_pr6_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr6-migration-root").unwrap();

    // 1. Live theme switching under MakaUiProvider (Light -> Dark -> Paper Dark Sidebar -> High Contrast)
    app.wait_for("text:theme:light|dark:0|hc:0|term:0|rad:8")
        .unwrap();
    app.press("id:theme-dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0|term:0|rad:8")
        .unwrap();
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0|term:0|rad:2")
        .unwrap();
    app.press("id:theme-high-contrast").unwrap();
    app.wait_for("text:theme:high-contrast|dark:0|hc:1|term:0|rad:8")
        .unwrap();
    app.press("id:theme-light").unwrap();
    app.wait_for("text:theme:light|dark:0|hc:0|term:0|rad:8")
        .unwrap();

    // 2. SettingsTabs + SettingsSwitch (UiSwitch) + SettingsSegmented (SegmentedControl) + SettingsStepper
    app.press("role:tab[Models]").unwrap();
    app.wait_for(
        "text:tab:models|upd:1|den:balanced|ch:stable|step:4|q:|retry:0|sel:1|eff:1|confirm:idle|notes:0",
    )
    .unwrap();

    app.press("role:switch[Automatic updates]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:balanced|ch:stable|step:4|q:|retry:0|sel:1|eff:1|confirm:idle|notes:0",
    )
    .unwrap();

    app.press("role:tab[Compact]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:stable|step:4|q:|retry:0|sel:1|eff:1|confirm:idle|notes:0",
    )
    .unwrap();

    app.press("role:button[Increase workers]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:stable|step:5|q:|retry:0|sel:1|eff:1|confirm:idle|notes:0",
    )
    .unwrap();

    // 2b. Selected clickable SettingsRow (P1-1) & checkbox button (P1-2) toggle cleanly
    app.press("role:button[Active workspace profile]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:stable|step:5|q:|retry:0|sel:0|eff:1|confirm:idle|notes:0",
    )
    .unwrap();
    app.press("role:button[Support effort High]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:stable|step:5|q:|retry:0|sel:0|eff:0|confirm:idle|notes:0",
    )
    .unwrap();

    // 3. SettingsSearch type + Clear IconButton (scoped via label selector)
    app.type_text("label:Filter settings", "relay").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:stable|step:5|q:relay|retry:0|sel:0|eff:0|confirm:idle|notes:0",
    )
    .unwrap();
    app.press("role:button[Clear] >> nth=0").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:stable|step:5|q:|retry:0|sel:0|eff:0|confirm:idle|notes:0",
    )
    .unwrap();

    // 3b. SettingsSelect dropdown open + choice selection
    app.press("label:Release channel").unwrap();
    app.wait_for("text:Canary").unwrap();
    app.press("text:Beta").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:beta|step:5|q:|retry:0|sel:0|eff:0|confirm:idle|notes:0",
    )
    .unwrap();

    // 4. SettingsProblem Retry button
    app.press("role:button[Retry]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:beta|step:5|q:|retry:1|sel:0|eff:0|confirm:idle|notes:0",
    )
    .unwrap();

    // 5. SettingsConfirm alertdialog cancel AND destructive submit branches
    app.press("role:button[Reset defaults]").unwrap();
    app.wait_for("text:Reset settings to defaults?").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:beta|step:5|q:|retry:1|sel:0|eff:0|confirm:cancelled|notes:0",
    )
    .unwrap();

    app.press("role:button[Reset defaults]").unwrap();
    app.wait_for("text:Reset settings to defaults?").unwrap();
    app.press("role:button[Reset settings]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:beta|step:5|q:|retry:1|sel:0|eff:0|confirm:confirmed|notes:0",
    )
    .unwrap();

    // 6. SearchCapture plugin UI renders matches, incomplete warning, and error state cleanly
    app.wait_for("text:The tool reported an incomplete search result.")
        .unwrap();
    app.wait_for("text:Permission denied reading protected directory.")
        .unwrap();

    // 7. QuickNoteCapturePanel plugin UI saves cleanly via migrated primary Button
    app.press("role:button[Save]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:beta|step:5|q:|retry:1|sel:0|eff:0|confirm:confirmed|notes:1",
    )
    .unwrap();

    // 8. iconOnly SettingsButton retains accessible name + press interaction
    app.press("role:button[Refresh settings]").unwrap();
    app.wait_for(
        "text:tab:models|upd:0|den:compact|ch:beta|step:5|q:|retry:2|sel:0|eff:0|confirm:confirmed|notes:1",
    )
    .unwrap();

    // 9. Migrated page layouts showcase (SettingsRow below, ModelSettings sidebar, ImportSettings, CatalogModelAssociation)
    app.press("id:view-pages").unwrap();
    app.wait_for("id:pr6-migrated-pages-view").unwrap();
    app.wait_for("text:Below content stacked vertically beneath header row")
        .unwrap();
    assert!(app.shows("anthropic / claude-opus-4-6"));
    assert!(app.shows("Migrate Settings domain to @maka-agent/ui"));
    assert!(app.shows("All folders"));
}

#[test]
fn pr6_wave2_migrated_surfaces_render_and_interact_cleanly_in_terminal_idiom() {
    let mut app = start_pr6_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr6-migration-root").unwrap();
    // Real platform.idiom === 'terminal' sets theme.terminal === true (dark terminal) and flattens radii to 0.
    app.wait_for("text:theme:light|dark:1|hc:0|term:1|rad:0")
        .unwrap();
    app.wait_for("text:Core Workbench Settings").unwrap();
    app.wait_for("text:Sync probe timed out after 5s.").unwrap();
    app.wait_for("text:The tool reported an incomplete search result.")
        .unwrap();

    app.press("role:switch[Automatic updates]").unwrap();
    app.wait_for(
        "text:tab:general|upd:0|den:balanced|ch:stable|step:4|q:|retry:0|sel:1|eff:1|confirm:idle|notes:0",
    )
    .unwrap();

    app.press("role:button[Increase workers]").unwrap();
    app.wait_for(
        "text:tab:general|upd:0|den:balanced|ch:stable|step:5|q:|retry:0|sel:1|eff:1|confirm:idle|notes:0",
    )
    .unwrap();
}
