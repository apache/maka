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
struct QuickSettingsHost;

#[nsh_core::element::class]
impl QuickSettingsHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }

    #[getter]
    pub fn root_id(&self) -> String {
        "local".into()
    }

    pub fn refresh_directory(&self) {}

    pub fn notify_network_change(&self) {}

    pub fn list_roots(&self) -> Vec<maka_workbench::bindings::RootInfo> {
        vec![]
    }

    pub fn dictation_storage_prefix(&self) -> String {
        "test:".into()
    }
}

fn fixture_app(fixture: &str) -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(QuickSettingsHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir.join(fixture).canonicalize().unwrap(),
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
        viewport: Size::new(px(720.0), px(720.0)),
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

fn quick_settings_app() -> nsh_testing::Headless {
    fixture_app("tests/fixtures/quick-settings.tsx")
}

fn quick_tool_registry_app() -> nsh_testing::Headless {
    fixture_app("tests/fixtures/quick-tool-registry.tsx")
}

fn settings_journal_app() -> nsh_testing::Headless {
    fixture_app("tests/fixtures/settings-journal.tsx")
}

#[test]
fn clicking_tool_switch_keeps_arrow_and_enter_navigation_working() {
    let mut app = quick_settings_app();
    app.wait_for("text:Alpha").unwrap();
    app.wait_for("text:disabled:").unwrap();

    app.press("role:switch[Beta]").unwrap();
    app.wait_for("text:disabled:Beta").unwrap();

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Gamma One").unwrap();

    app.press_key("escape").unwrap();
    app.wait_for("text:Alpha").unwrap();
    app.press_key("up").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:disabled:").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Beta One").unwrap();
}

#[test]
fn external_deployment_toggle_closes_open_tool_settings_and_syncs_switch() {
    let mut app = quick_settings_app();
    app.wait_for("text:Alpha").unwrap();
    app.wait_for("text:disabled:").unwrap();

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Beta One").unwrap();

    app.press_key("f6").unwrap();
    app.wait_for("text:disabled:Beta").unwrap();
    app.wait_for("text:Alpha").unwrap();

    app.press_key("f6").unwrap();
    app.wait_for("text:disabled:").unwrap();
}

#[test]
fn clicking_record_and_clear_shortcut_keeps_command_arrow_and_enter_navigation() {
    let mut app = quick_settings_app();
    app.wait_for("text:Alpha").unwrap();

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Beta One").unwrap();

    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.press_key("mod+shift+k").unwrap();
    app.wait_for("role:button[Remove shortcut]").unwrap();
    app.press("role:button[Remove shortcut]").unwrap();

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.press_key("b").unwrap();
    app.press_key("2").unwrap();
    app.wait_for("text:b2").unwrap();
}

#[test]
fn sub_plugin_page_keeps_arrows_and_enter_without_command_settings_hijack() {
    let mut app = quick_settings_app();
    app.wait_for("text:Alpha").unwrap();

    app.press_key("enter").unwrap();
    app.wait_for("text:Alpha One").unwrap();
    app.wait_for("text:Alpha plugin preferences").unwrap();

    app.press("role:button[Focus Alpha plugin]").unwrap();
    app.wait_for("text:plugin:First::focused").unwrap();

    app.press_key("down").unwrap();
    app.wait_for("text:plugin:Second::focused").unwrap();

    app.press_key("enter").unwrap();
    app.wait_for("text:plugin:Second:Second:focused").unwrap();

    app.press_key("up").unwrap();
    app.wait_for("text:plugin:First:Second:focused").unwrap();

    app.press("role:button[Record shortcut] >> nth=0").unwrap();
    app.wait_for("text:plugin:First:Second:idle").unwrap();
    app.press_key("escape").unwrap();

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.press_key("a").unwrap();
    app.press_key("2").unwrap();
    app.wait_for("text:a2").unwrap();
}

#[test]
fn empty_to_populated_tool_list_claims_focus_for_arrow_navigation() {
    let mut app = quick_settings_app();
    app.wait_for("text:Alpha").unwrap();

    app.press_key("f7").unwrap();
    app.wait_for("text:No quick tools to set up.").unwrap();

    app.press_key("f7").unwrap();
    app.wait_for("text:Alpha").unwrap();

    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Beta One").unwrap();
}

#[test]
fn pure_quick_tool_disable_and_reenable_retires_in_place_without_reload() {
    let mut app = quick_tool_registry_app();
    app.wait_for("text:reloads:0 quick:1/0/0 stage:1/0 tools:1")
        .unwrap();
    app.wait_for("text:calc-tool-mounted").unwrap();

    // Disabling an active pure UI Quick Tool retires it in place without reloadUi.
    app.press("role:button[Disable quick tool]").unwrap();
    app.wait_for("text:reloads:0 quick:1/1/1 stage:1/0 tools:0")
        .unwrap();

    // Re-enabling at the same package revision activates cleanly without reloadUi.
    app.press("role:button[Enable quick tool]").unwrap();
    app.wait_for("text:reloads:0 quick:2/1/1 stage:1/0 tools:1")
        .unwrap();
    app.wait_for("text:calc-tool-mounted").unwrap();

    // Disabling v1 then enabling a new package revision v2 hot-activates in place without reloadUi.
    app.press("role:button[Disable quick tool]").unwrap();
    app.wait_for("text:reloads:0 quick:2/2/2 stage:1/0 tools:0")
        .unwrap();
    app.press("role:button[Upgrade quick tool]").unwrap();
    app.wait_for("text:reloads:0 quick:3/2/2 stage:1/0 tools:1")
        .unwrap();
}

#[test]
fn upgrading_active_quick_tool_revision_hot_swaps_in_place() {
    let mut app = quick_tool_registry_app();
    app.wait_for("text:reloads:0 quick:1/0/0 stage:1/0 tools:1")
        .unwrap();

    app.press("role:button[Upgrade quick tool]").unwrap();
    app.wait_for("text:reloads:0 quick:2/1/1 stage:1/0 tools:1")
        .unwrap();
}

#[test]
fn disabling_non_root_stage_plugin_hot_retires_in_place() {
    let mut app = quick_tool_registry_app();
    app.wait_for("text:reloads:0 quick:1/0/0 stage:1/0 tools:1")
        .unwrap();

    app.press("role:button[Disable stage plugin]").unwrap();
    app.wait_for("text:reloads:0 quick:1/0/0 stage:1/1 tools:1")
        .unwrap();
}

#[test]
fn shared_journal_broadcasts_recovery_errors_to_settings_and_quick_tools() {
    let mut app = settings_journal_app();
    app.wait_for("text:scenario:none").unwrap();
    app.press("role:button[Open broadcast scenario]").unwrap();
    app.wait_for("text:broadcast-quick:|enabled:true").unwrap();

    // 1. Connections conflict driven by QuickTools' leader recovery broadcasts to Settings UI.
    app.press("role:button[Broadcast connections conflict]")
        .unwrap();
    app.wait_for("text:broadcast-step:connections:reads-delta=0")
        .unwrap();
    app.wait_for(
        "text:broadcast-settings:These settings changed elsewhere. Reload before saving again.|events:1",
    )
    .unwrap();
    app.wait_for("text:broadcast-quick:|enabled:true").unwrap();

    // 2. Management conflict broadcasts to Settings UI AND surfaces in QuickTools failure + refreshes inventory.
    app.press("role:button[Broadcast management conflict]")
        .unwrap();
    app.wait_for("text:broadcast-step:management-conflict:reads-delta=1")
        .unwrap();
    app.wait_for(
        "text:broadcast-settings:These settings changed elsewhere. Reload before saving again.|events:2",
    )
    .unwrap();
    app.wait_for(
        "text:broadcast-quick:These settings changed elsewhere. Reload before saving again.|enabled:false",
    )
    .unwrap();

    // 3. Management rejection with diagnostic also surfaces in both Settings UI and QuickTools + refreshes.
    app.press("role:button[Broadcast management rejection]")
        .unwrap();
    app.wait_for("text:broadcast-step:management-rejected:reads-delta=1")
        .unwrap();
    app.wait_for(
        "text:broadcast-settings:Could not read or update settings. Plugin locked by policy|events:3",
    )
    .unwrap();
    app.wait_for(
        "text:broadcast-quick:Could not load or save quick tool settings. Plugin locked by policy|enabled:true",
    )
    .unwrap();

    // 4. updateWorkspaceLocations conflict broadcasts to Settings UI.
    app.press("role:button[Broadcast workspace locations conflict]")
        .unwrap();
    app.wait_for("text:broadcast-step:workspace-locations:reads-delta=0")
        .unwrap();
    app.wait_for(
        "text:broadcast-settings:These settings changed elsewhere. Reload before saving again.|events:4",
    )
    .unwrap();

    // 5. Unmounting Settings owner removes its error listener; RPC failure still surfaces in QuickTools.
    app.press("role:button[Unmount settings owner]").unwrap();
    app.press("role:button[Broadcast rpc failure]").unwrap();
    app.wait_for("text:broadcast-step:rpc-failure:reads-delta=1")
        .unwrap();
    app.wait_for(
        "text:broadcast-quick:Could not load or save quick tool settings. RPC connection reset|enabled:true",
    )
    .unwrap();
    app.wait_for(
        "text:broadcast-settings:These settings changed elsewhere. Reload before saving again.|events:4",
    )
    .unwrap();
}

#[test]
fn shared_journal_single_active_recovery_scheduler_and_leader_handoff() {
    let mut app = settings_journal_app();
    app.wait_for("text:scenario:none").unwrap();
    app.press("role:button[Open leader scenario]").unwrap();

    // Only leader A fires recovery; follower B does not race a second timer.
    app.wait_for("text:leader-state:a=1 b=0 recovered=0 cleanup=pending")
        .unwrap();

    // Unmounting leader A smoothly hands off recovery leadership to owner B.
    app.press("role:button[Handoff to B and commit]").unwrap();
    app.wait_for("text:leader-state:a=1 b=1 recovered=1 cleanup=pending")
        .unwrap();

    // Unmounting last owner B clears pending recovery timer without leaking further polls.
    app.press("role:button[Unmount B and verify no leaks]")
        .unwrap();
    app.wait_for("text:leader-state:a=1 b=1 recovered=1 cleanup=clean")
        .unwrap();
}

#[test]
fn shared_journal_initial_pending_retries_after_transient_failure_and_reuses_inflight() {
    let mut app = settings_journal_app();
    app.wait_for("text:scenario:none").unwrap();
    app.press("role:button[Open probe scenario]").unwrap();
    app.wait_for("text:probe-owner-1").unwrap();

    app.press("role:button[Run initialPending probe test]")
        .unwrap();
    app.wait_for(
        "text:probe:failKnown=false failCalls=1 inFlightCalls=2 retryKnown=true knownCalls=2",
    )
    .unwrap();
}
