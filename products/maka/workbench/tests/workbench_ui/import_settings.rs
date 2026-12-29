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
struct ImportSettingsFixtureHost;

#[nsh_core::element::class]
impl ImportSettingsFixtureHost {
    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn start_fixture() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ImportSettingsFixtureHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/import-settings.tsx")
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
        viewport: Size::new(px(1100.0), px(760.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

#[test]
fn import_settings_filters_sources_subpage_back_and_import_open_work_end_to_end() {
    let mut app = start_fixture();
    app.wait_for("text:Refactor popover trigger").unwrap();
    app.wait_for("text:Antigravity design session").unwrap();
    app.wait_for("text:Settings view ready.").unwrap();
    app.wait_for("text:closed:0").unwrap();
    let archive_notice = "text:/DeepSeek Harness archive status is unknown/";
    app.wait_for(archive_notice).unwrap();

    // Open Filters popover, toggle Include archived, and filter by project folder.
    app.press("id:import-filters-button").unwrap();
    app.wait_for("text:Project folder").unwrap();
    app.press("role:switch[Include archived]").unwrap();
    app.wait_for("text:Old archived chat").unwrap();
    app.wait_for_gone(archive_notice, Duration::from_secs(3))
        .unwrap();

    app.press("role:button[Maka Repo]").unwrap();
    app.wait_for_gone("text:Old archived chat", Duration::from_secs(3))
        .unwrap();

    // Close Filters popover and verify active filter chips allow 1-click clearing.
    app.press("id:import-filters-button").unwrap();
    app.wait_for_gone("text:Project folder", Duration::from_secs(3))
        .unwrap();
    app.press("role:button[Clear folder filter]").unwrap();
    app.wait_for("text:Old archived chat").unwrap();
    app.press("id:import-entry-sess_archived").unwrap();
    app.wait_for("text:An attachment is missing or damaged. Restore it in the source folder and reopen this preview to import.").unwrap();
    app.wait_for("text:copy:blocked").unwrap();
    app.press("role:button[Load more messages]").unwrap();
    app.wait_for("text:Settings view ready.").unwrap();
    app.wait_for("text:copy:blocked").unwrap();
    app.press("id:import-entry-sess_active").unwrap();
    app.wait_for("text:copy:ready").unwrap();

    // Deep-link targeting sets cwd + workspacePath; clearing the folder filter releases
    // manualWorkspacePath so selecting another conversation follows its own preview cwd.
    app.press("role:button[TargetMaka]").unwrap();
    app.wait_for_gone("text:Old archived chat", Duration::from_secs(3))
        .unwrap();
    app.wait_for("text:ws:/workspace/maka").unwrap();
    app.press("role:button[Clear folder filter]").unwrap();
    app.wait_for("text:Antigravity design session").unwrap();
    app.press("id:import-entry-sess_anti").unwrap();
    app.wait_for("text:ws:/workspace/other").unwrap();

    // Entering Sources and cycling deactivate() -> activate() resets managingSources so reopen
    // lands on the root Import browser instead of remaining stuck in Conversation sources.
    app.press("role:button[TargetSources]").unwrap();
    app.wait_for("text:Conversation sources").unwrap();
    app.press("role:button[ReopenCycle]").unwrap();
    app.wait_for("text:Refactor popover trigger").unwrap();

    // Enter nested Sources subpage, verify default hints & OpenCode DB field, remove Antigravity
    // source, and step back without closing Settings (`back()` returns false).
    app.press("role:button[TargetSources]").unwrap();
    app.wait_for("text:Conversation sources").unwrap();
    app.wait_for("text:Default folder: ~/.gemini/antigravity")
        .unwrap();
    app.wait_for("text:DeepSeek Harness").unwrap();
    app.wait_for("text:Default folder: ~/.dsh").unwrap();
    app.wait_for("text:Default folder: ~/…/Maka/workspaces/default")
        .unwrap();
    app.wait_for("text:OpenCode database").unwrap();
    app.press("role:button[Remove source DeepSeek Harness]")
        .unwrap();
    app.wait_for_gone(
        "role:button[Remove source DeepSeek Harness]",
        Duration::from_secs(3),
    )
    .unwrap();
    app.press("role:button[Remove source Antigravity]").unwrap();
    app.wait_for_gone(
        "role:button[Remove source Antigravity]",
        Duration::from_secs(3),
    )
    .unwrap();
    app.press("role:button[Back]").unwrap();
    app.wait_for("text:closed:0").unwrap();
    app.wait_for("text:Refactor popover trigger").unwrap();
    app.wait_for_gone("text:Antigravity design session", Duration::from_secs(3))
        .unwrap();

    // Calling `back()` at root returns true, signaling ModelSettings to close Settings.
    app.press("role:button[EscapeBack]").unwrap();
    app.wait_for("text:closed:1").unwrap();

    // Retry idempotency:
    // 1. Unsettled RPC timeout keeps pendingCopyOp so attempt 2 reuses the exact same operationId.
    // 2. Settled `unavailable` clears pendingCopyOp so attempt 3 rotates to a fresh operationId.
    // 3. When openSession() returns false, the UI surfaces an error and refreshes to "Open imported".
    app.press("role:button[Import & Open]").unwrap();
    app.wait_for("text:Could not import conversation. RPC timeout")
        .unwrap();
    app.press("role:button[Import & Open]").unwrap();
    app.wait_for("text:copyOps:2:same").unwrap();
    app.wait_for(
        "text:Import is temporarily unavailable. Check the target workspace and try again.",
    )
    .unwrap();
    app.press("role:button[Import & Open]").unwrap();
    app.wait_for("text:copyOps:3:reset").unwrap();
    app.wait_for("text:Could not open the conversation.")
        .unwrap();
    app.wait_for("role:button[Open imported]").unwrap();

    // Once openSession() succeeds, "Open imported" opens the imported session id.
    app.press("role:button[AllowOpen]").unwrap();
    app.press("role:button[Open imported]").unwrap();
    app.wait_for("text:opened:sess_imported_1").unwrap();

    // Leaving an empty Sources subpage via applyPageTarget({}) clears stale items & preview.
    app.press("role:button[TargetSources]").unwrap();
    app.wait_for("text:Conversation sources").unwrap();
    app.press("role:button[Remove source Claude Code]").unwrap();
    app.wait_for_gone(
        "role:button[Remove source Claude Code]",
        Duration::from_secs(3),
    )
    .unwrap();
    app.press("role:button[TargetRoot]").unwrap();
    app.wait_for("text:No conversation sources found").unwrap();
}
