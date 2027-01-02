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
struct Pr5MigrationTestHost;

#[nsh_core::element::class]
impl Pr5MigrationTestHost {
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

fn start_pr5_migration_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr5MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr5-migration.tsx")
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
        viewport: Size::new(px(1160.0), px(1400.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    nsh_testing::Headless::start(config).unwrap()
}

#[test]
fn pr5_wave1_migrated_settings_and_plugin_surfaces_work_end_to_end_in_quickjs() {
    let mut app = start_pr5_migration_fixture();
    app.wait_for("id:pr5-migration-root").unwrap();

    // 1. Live theme switching under MakaUiProvider (Light -> Dark -> Paper Dark Sidebar -> High Contrast)
    app.wait_for("text:theme:light|dark:0|hc:0").unwrap();
    app.press("id:theme-dark").unwrap();
    app.wait_for("text:theme:dark|dark:1|hc:0").unwrap();
    app.press("id:theme-paper-mixed").unwrap();
    app.wait_for("text:theme:paper-mixed|dark:0|hc:0").unwrap();
    app.press("id:theme-high-contrast").unwrap();
    app.wait_for("text:theme:high-contrast|dark:0|hc:1")
        .unwrap();
    app.press("id:theme-light").unwrap();
    app.wait_for("text:theme:light|dark:0|hc:0").unwrap();

    // 2. ChannelSettingsKit: migrated IconButton + Menu + MenuItem + destructive confirm flow
    app.wait_for("text:Connected").unwrap();
    app.press("role:button[More]").unwrap();
    app.wait_for("text:Test connection").unwrap();
    app.press("text:Test connection").unwrap();
    app.wait_for("text:channel:tested|enabled:1").unwrap();
    app.wait_for("text:Connection check passed").unwrap();

    app.press("role:button[More]").unwrap();
    app.wait_for("text:Disable").unwrap();
    app.press("text:Disable").unwrap();
    app.wait_for("text:channel:toggled|enabled:0").unwrap();
    app.wait_for("text:Disabled").unwrap();

    app.press("role:button[More]").unwrap();
    app.wait_for("text:Remove").unwrap();
    app.press("text:Remove").unwrap();
    app.wait_for("text:channel:confirm-open|enabled:0").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for("text:channel:cancelled|enabled:0").unwrap();

    // 3. SettingsPreset: migrated @maka-agent/ui Button with concentric corners
    app.press("role:button[Classic]").unwrap();
    app.wait_for("text:preset:classic|swatch:#FF3B30").unwrap();

    // 4. ScreenshotSettingsPage: migrated Swatches bare Button
    app.press("role:button[#34C759]").unwrap();
    app.wait_for("text:preset:classic|swatch:#34C759").unwrap();

    // 5. RootUiSettings: migrated @maka-agent/ui Popover + search filter + selection
    app.press("role:button[Choose interface]").unwrap();
    app.wait_for("role:button[Use interface workspace / studio · studio]")
        .unwrap();
    app.press("role:button[Use interface workspace / studio · studio]")
        .unwrap();
    app.wait_for("text:rootui:community.maka-product-studio:studio|anchor:0")
        .unwrap();

    // 6. SettingsAnchor: migrated theme-token highlight overlay
    app.press("id:trigger-anchor").unwrap();
    app.wait_for("id:settings-highlight-migrated-anchor-row")
        .unwrap();
    app.wait_for("text:rootui:community.maka-product-studio:studio|anchor:1")
        .unwrap();
}
