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
struct Pr7MigrationTestHost;

#[nsh_core::element::class]
impl Pr7MigrationTestHost {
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

fn start_pr7_migration_fixture(idiom: Idiom) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(Pr7MigrationTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/maka-ui-pr7-migration.tsx")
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
        viewport: Size::new(px(1440.0), px(960.0)),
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
fn pr7_wave3_migrated_dialogs_theme_usage_and_browser_work_end_to_end_in_quickjs() {
    let mut app = start_pr7_migration_fixture(Idiom::Desktop);
    app.wait_for("id:pr7-migration-root").unwrap();

    // 1. Live theme switching across Light -> Dark -> Paper Mixed -> High Contrast -> Light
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

    // 2. Shared DisclosureChevron toggles PairingCode active & expired views
    app.wait_for("text:disc:0|mcp:idle|chan:stable|modal:0|ready:0|app:0|can:0|tabs:1")
        .unwrap();
    app.press("id:toggle-disclosure").unwrap();
    app.wait_for("text:disc:1|mcp:idle|chan:stable|modal:0|ready:0|app:0|can:0|tabs:1")
        .unwrap();
    app.wait_for("text:Code expired").unwrap();

    // 3. ProjectMcpConsent trust button fires cleanly
    app.press("role:button[Trust configuration]").unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:stable|modal:0|ready:0|app:0|can:0|tabs:1")
        .unwrap();

    // 4. FormRequest choice switches channel cleanly
    app.press("role:button[Nightly]").unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:0|ready:0|app:0|can:0|tabs:1")
        .unwrap();

    // 5. BrowserStageView opens a second tab cleanly
    app.press("role:button[New tab]").unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:0|ready:0|app:0|can:0|tabs:2")
        .unwrap();

    // 5b. SidebarUpdateButton mounts inside canvas surface preview when updater snapshot is ready
    app.wait_for("role:button[Restart to update to 0.4.1]")
        .unwrap();

    // 6. ModalDialog + real isSessionApprovalReady() gate:
    //    (a) closed child disables Approve; pressing Approve does not submit; Cancel increments can:1
    app.press("id:open-approval-modal").unwrap();
    app.wait_for("text:Review child session capability")
        .unwrap();
    app.wait_for("text:The child request is already closed. Refresh the parent request.")
        .unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:1|ready:0|app:0|can:0|tabs:2")
        .unwrap();
    let _ = app.press("id:approve-child-decision");
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:1|ready:0|app:0|can:0|tabs:2")
        .unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:0|ready:0|app:0|can:1|tabs:2")
        .unwrap();

    //    (b) re-open modal, refresh child to open pending state -> isSessionApprovalReady enables Approve -> Submit increments app:1
    app.press("id:open-approval-modal").unwrap();
    app.press("id:refresh-child-request").unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:1|ready:1|app:0|can:1|tabs:2")
        .unwrap();
    app.press("id:approve-child-decision").unwrap();
    app.wait_for("text:disc:1|mcp:trusted|chan:nightly|modal:0|ready:1|app:1|can:1|tabs:2")
        .unwrap();
}

#[test]
fn pr7_wave3_migrated_surfaces_render_cleanly_in_terminal_idiom() {
    let mut app = start_pr7_migration_fixture(Idiom::Terminal);
    app.wait_for("id:pr7-migration-root").unwrap();
    app.wait_for("text:theme:light|dark:1|hc:0|term:1").unwrap();
    app.wait_for("text:Trust project MCP configuration?")
        .unwrap();
    app.press("id:toggle-disclosure").unwrap();
    app.wait_for("text:disc:1|mcp:idle|chan:stable|modal:0|ready:0|app:0|can:0|tabs:1")
        .unwrap();
}
