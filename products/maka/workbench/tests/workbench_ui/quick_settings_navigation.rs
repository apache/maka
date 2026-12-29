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
    EventKind, EventPayload, PayloadValue, ROOT_ID, Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::{point, px},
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

pub(super) fn fixture_app_with(
    fixture: &str,
    viewport: Size<nsh_core::Points>,
    environment: Environment,
    manual_clock: bool,
) -> nsh_testing::Headless {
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
    let mut config = nsh_engine::EngineConfig {
        viewport,
        environment,
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    if manual_clock {
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::now());
    }
    nsh_testing::Headless::start(config).unwrap()
}

pub(super) fn fixture_app(fixture: &str) -> nsh_testing::Headless {
    fixture_app_with(
        fixture,
        Size::new(px(720.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    )
}

#[test]
fn model_picker_keeps_ready_effort_while_refreshing_on_open() {
    let mut app = fixture_app("tests/fixtures/model-select.tsx");
    let trigger = "role:button[Choose model and effort]";
    let backend = serde_json::json!({
        "kind": "model", "connectionId": "openai", "modelId": "o4-mini"
    });
    app.wait_for(trigger).unwrap();
    app.send_host_event("fixture.backend", backend.clone())
        .unwrap();
    app.wait_for("text:Reasoning model · Medium").unwrap();
    app.send_host_event(
        "fixture.publish",
        serde_json::json!({
            "holdRefresh": true,
            "choices": [{
                "label": "Updated", "sourceName": "OpenAI", "selection": backend,
                "thinkingLevels": ["low", "high"], "defaultThinkingLevel": "high"
            }]
        }),
    )
    .unwrap();
    app.press(trigger).unwrap();
    app.wait_for("role:button[Use Updated · OpenAI]").unwrap();
    assert!(app.shows("Reasoning model · Medium"));
    assert!(!app.shows("Unsupported"));
    app.press("role:button[Reasoning effort]").unwrap();
    app.wait_for("role:button[Use effort Medium]").unwrap();

    app.send_host_event("fixture.resolveRefresh", serde_json::json!({}))
        .unwrap();
    app.wait_for("text:Updated · High").unwrap();
    assert_eq!(
        app.screen().matches("role:button[Use effort High]"),
        Ok(true)
    );
    assert_eq!(
        app.screen().matches("role:button[Use effort Medium]"),
        Ok(false)
    );
}

#[test]
fn model_picker_keeps_rows_during_exit_and_reopens_with_a_fresh_search() {
    let mut app = fixture_app_with(
        "tests/fixtures/model-select.tsx",
        Size::new(px(720.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );
    let trigger = "role:button[Choose model and effort]";
    let row = "role:button[Use Plain model · DeepSeek]";
    app.wait_for(trigger).unwrap();
    app.press(trigger).unwrap();
    app.wait_for(row).unwrap();
    app.type_text("label:Search models and sources", "k")
        .unwrap();
    app.wait_for(r#"text:Searches:["k"]"#).unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    let bounds = app.screen().layout(row).unwrap().unwrap().bounds;
    app.press_key("escape").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert_eq!(
        app.screen().accessibility_state(trigger).unwrap().expanded,
        Some(false)
    );
    assert_eq!(app.screen().layout(row).unwrap().unwrap().bounds, bounds);

    app.press(trigger).unwrap();
    app.wait_for("role:button[Use Reasoning model · OpenAI]")
        .unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    assert_eq!(app.screen().matches(row), Ok(true));
    app.press(trigger).unwrap();
    app.run_for(Duration::from_millis(300)).unwrap();
    assert_eq!(app.screen().matches(row), Ok(false));
}

#[test]
fn model_picker_uses_watch_page_until_search() {
    let mut app = fixture_app("tests/fixtures/model-select.tsx");
    app.wait_for("role:button[Choose model and effort]")
        .unwrap();
    app.press("role:button[Choose model and effort]").unwrap();
    app.wait_for("role:button[Use Reasoning model · OpenAI]")
        .unwrap();
    app.wait_for("text:Searches:[]").unwrap();
    app.type_text("label:Search models and sources", "k")
        .unwrap();
    app.wait_for(r#"text:Searches:["k"]"#).unwrap();
    app.wait_for("role:button[Use Plain model · DeepSeek]")
        .unwrap();
    assert!(!app.shows("Reasoning model"));
    app.send_host_event("fixture.publish", serde_json::json!({}))
        .unwrap();
    app.wait_for(r#"text:Searches:["k","k"]"#).unwrap();
    app.press_key("backspace").unwrap();
    app.wait_for("role:button[Use Reasoning model · OpenAI]")
        .unwrap();
    app.wait_for(r#"text:Searches:["k","k"]"#).unwrap();
}

#[test]
fn model_picker_retry_queries_after_watch_failure() {
    let mut app = fixture_app("tests/fixtures/model-select.tsx");
    app.wait_for("role:button[Choose model and effort]")
        .unwrap();
    app.press("role:button[Choose model and effort]").unwrap();
    app.wait_for("role:button[Use Reasoning model · OpenAI]")
        .unwrap();
    app.send_host_event(
        "fixture.publish",
        serde_json::json!({
            "watchFailed": true,
            "choices": [{
                "label": "New model", "sourceName": "Cloud", "thinkingLevels": [],
                "selection": {"kind": "model", "connectionId": "cloud", "modelId": "new"}
            }]
        }),
    )
    .unwrap();
    app.wait_for("role:button[Retry model catalog]").unwrap();
    app.press("role:button[Retry model catalog]").unwrap();
    app.wait_for(r#"text:Searches:[""]"#).unwrap();
    app.wait_for("role:button[Use New model · Cloud]").unwrap();
}

#[test]
fn model_picker_cascading_submenu_keyboard_and_search_caret() {
    let mut app = fixture_app("tests/fixtures/model-select.tsx");
    app.wait_for("role:button[Choose model and effort]")
        .unwrap();
    app.send_host_event(
        "fixture.publish",
        serde_json::json!({
            "choices": [
                {
                    "label": "Alpha One", "sourceName": "Provider A", "thinkingLevels": [],
                    "selection": {"kind": "model", "connectionId": "pa", "modelId": "alpha-1"}
                },
                {
                    "label": "Alpha Two", "sourceName": "Provider A", "thinkingLevels": [],
                    "selection": {"kind": "model", "connectionId": "pa", "modelId": "alpha-2"}
                },
                {
                    "label": "Beta Solo", "sourceName": "Provider B", "thinkingLevels": [],
                    "selection": {"kind": "model", "connectionId": "pb", "modelId": "beta-1"}
                }
            ]
        }),
    )
    .unwrap();
    app.press("role:button[Choose model and effort]").unwrap();
    app.wait_for("role:button[Provider A]").unwrap();
    // Open Provider A cascading submenu with Right arrow, move down inside it, and select Alpha Two.
    app.press_key("right").unwrap();
    app.wait_for("role:button[Use Alpha One · Provider A]")
        .unwrap();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Selected:alpha-2").unwrap();

    // Left arrow closes an open cascading submenu without falling through.
    app.press_key("left").unwrap();
    app.wait_for("role:button[Provider A]").unwrap();
    app.wait_for("text:Keys:[]").unwrap();

    // Typing a query unbinds Left/Right from ModelSelect so arrow keys pass through
    // to the search input instead of being consumed by keymap bindings.
    app.type_text("label:Search models and sources", "ab")
        .unwrap();
    app.wait_for(r#"text:Searches:["a","ab"]"#).unwrap();
    app.press_key("left").unwrap();
    app.press_key("right").unwrap();
    app.wait_for(r#"text:Keys:["left","right"]"#).unwrap();
}

#[test]
fn model_picker_narrow_drill_view_keyboard_navigation() {
    let mut app = fixture_app_with(
        "tests/fixtures/model-select.tsx",
        Size::new(px(480.0), px(640.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );
    app.wait_for("role:button[Choose model and effort]")
        .unwrap();
    app.send_host_event(
        "fixture.publish",
        serde_json::json!({
            "choices": [
                {
                    "label": "Alpha One", "sourceName": "Provider A", "thinkingLevels": [],
                    "selection": {"kind": "model", "connectionId": "pa", "modelId": "alpha-1"}
                },
                {
                    "label": "Alpha Two", "sourceName": "Provider A", "thinkingLevels": [],
                    "selection": {"kind": "model", "connectionId": "pa", "modelId": "alpha-2"}
                },
                {
                    "label": "Beta Solo", "sourceName": "Provider B", "thinkingLevels": [],
                    "selection": {"kind": "model", "connectionId": "pb", "modelId": "beta-1"}
                }
            ]
        }),
    )
    .unwrap();
    app.press("role:button[Choose model and effort]").unwrap();
    app.wait_for("role:button[Provider A]").unwrap();
    // In narrow viewport (<540px), Enter drills into Provider A; arrow keys & Enter keep working.
    app.press_key("enter").unwrap();
    app.wait_for("role:button[Back]").unwrap();
    app.wait_for("role:button[Use Alpha Two · Provider A]")
        .unwrap();
    app.press_key("down").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:Selected:alpha-2").unwrap();
    // Left arrow returns from drillView back to the provider root list.
    app.press_key("left").unwrap();
    app.wait_for("role:button[Provider A]").unwrap();
}

fn sidebar_hover_app(os: Os) -> nsh_testing::Headless {
    let mut app = fixture_app_with(
        "tests/fixtures/sidebar-hover-peek.tsx",
        Size::new(px(1280.0), px(720.0)),
        Environment {
            os,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );
    app.wait_for("text:Conversation").unwrap();
    app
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
fn quick_links_and_text_snippets_have_their_own_rows_and_share_one_switch() {
    let mut app = fixture_app("tests/fixtures/quick-tool-rows.tsx");
    for own in ["Quick Links", "Text Snippets"] {
        app.wait_for(&format!("role:switch[{own}]")).unwrap();
    }
    app.wait_for(r"text:/Quick Links · Text Snippets share one switch\./")
        .unwrap();
    assert!(!app.shows("Shares one switch with Text Snippets"));
    assert!(!app.shows("Shares one switch with Quick Links"));
    assert!(!app.shows("Quick Library"));
    // Tools without pages of their own stay under their plugin.
    app.wait_for("role:switch[Quick Notes]").unwrap();

    app.press("text:Quick Links").unwrap();
    app.wait_for("text:page:linksSettings").unwrap();
    app.wait_for("text:Shares one switch with Text Snippets")
        .unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("text:Text Snippets").unwrap();
    app.press("text:Text Snippets").unwrap();
    app.wait_for("text:page:snippetsSettings").unwrap();
    app.wait_for("text:Shares one switch with Quick Links")
        .unwrap();
    app.press_key("escape").unwrap();

    app.wait_for("role:switch[Quick Links]").unwrap();
    app.press("role:switch[Quick Links]").unwrap();
    app.wait_for("text:disabled:quick-library-ui").unwrap();
    for row in ["role:switch[Quick Links]", "role:switch[Text Snippets]"] {
        app.wait_for(row).unwrap();
        assert_eq!(
            app.screen().accessibility_state(row).unwrap().checked,
            Some(nsh_core::Checked::False)
        );
    }
    app.press("role:switch[Text Snippets]").unwrap();
    app.wait_for("text:disabled:").unwrap();
    app.press("text:Quick Links").unwrap();
    app.wait_for("text:page:linksSettings").unwrap();
}

#[test]
fn external_deployment_toggle_closes_open_tool_settings_and_syncs_switch() {
    let mut app = quick_settings_app();
    app.wait_for("text:Alpha").unwrap();
    app.wait_for("text:disabled:").unwrap();

    app.press_key("down").unwrap();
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
    assert!(!app.shows("Alpha One"));
    app.press_key("down").unwrap();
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

    // 4. Unmounting Settings owner removes its error listener; RPC failure still surfaces in QuickTools.
    app.press("role:button[Unmount settings owner]").unwrap();
    app.press("role:button[Broadcast rpc failure]").unwrap();
    app.wait_for("text:broadcast-step:rpc-failure:reads-delta=1")
        .unwrap();
    app.wait_for(
        "text:broadcast-quick:Could not load or save quick tool settings. RPC connection reset|enabled:true",
    )
    .unwrap();
    app.wait_for(
        "text:broadcast-settings:Could not read or update settings. Plugin locked by policy|events:3",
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

#[test]
fn shared_journal_recovers_voice_asset_install_and_remove_receipts() {
    let mut app = settings_journal_app();
    app.wait_for("text:scenario:none").unwrap();
    app.press("role:button[Open voice scenario]").unwrap();
    app.press("role:button[Run voice asset recovery test]")
        .unwrap();
    app.wait_for(
        "text:voice-recovery:recovered=voiceAssetInstall:va-1,voiceAssetInstall:va-2,voiceAssetRemove:va-3,voiceAssetInstall:va-4 errors=voiceAssetInstall:Proxy refused",
    )
    .unwrap();
}

#[test]
fn shared_journal_voice_asset_download_survives_navigation_cancels_and_unblocks_writes() {
    let mut app = settings_journal_app();
    app.wait_for("text:scenario:none").unwrap();
    app.press("role:button[Open voice-bg scenario]").unwrap();
    app.wait_for("text:dictation-page-mounted").unwrap();

    // 1. Start download: busy=true (blocks conflicting writes) while navBusy=false (navigation stays open).
    app.press("role:button[Start whisper download]").unwrap();
    app.wait_for(
        "text:bg-state:mounted=true busy=true navBusy=false installing=whisper-base-int8 canCancel=true polling=true cancels=0 blockedWrite=0 removes=0 policyWrites=0 step=downloading",
    )
    .unwrap();

    // 2. Leave Settings mid-download: download stays alive (cancels=0), polling pauses, conflicting write is fenced.
    app.press("role:button[Leave settings mid-download]")
        .unwrap();
    app.wait_for(
        "text:bg-state:mounted=false busy=true navBusy=false installing=whisper-base-int8 canCancel=true polling=false cancels=0 blockedWrite=0 removes=0 policyWrites=0 step=downloading",
    )
    .unwrap();

    // 3. Return to Dictation Settings: re-attaches with active download, polling resumed, and live Cancel.
    app.press("role:button[Return to dictation settings]")
        .unwrap();
    app.wait_for("text:dictation-page-mounted").unwrap();
    app.wait_for(
        "text:bg-state:mounted=true busy=true navBusy=false installing=whisper-base-int8 canCancel=true polling=true cancels=0 blockedWrite=0 removes=0 policyWrites=0 step=downloading",
    )
    .unwrap();

    // 4. Cancel the original Call: settles download and releases busy fence.
    app.press("role:button[Cancel whisper download]").unwrap();
    app.wait_for(
        "text:bg-state:mounted=true busy=false navBusy=false installing=none canCancel=false polling=false cancels=1 blockedWrite=0 removes=0 policyWrites=0 step=downloading",
    )
    .unwrap();

    // 5. Subsequent asset remove + policy write succeed cleanly on the newly attached operations owner.
    app.press("role:button[Run subsequent writes]").unwrap();
    app.wait_for(
        "text:bg-state:mounted=true busy=false navBusy=false installing=none canCancel=false polling=false cancels=1 blockedWrite=0 removes=1 policyWrites=1 step=done",
    )
    .unwrap();
}

const SIDEBAR_HOVER_CLOSE_DELAY: Duration = Duration::from_millis(180);
const SIDEBAR_FLOATING: &str = "text:Floating navigation";
const SIDEBAR_DOCKED: &str = "text:Docked navigation";
const SIDEBAR_TOGGLE_EXPAND: &str = "role:button[Expand session browser]";
const SIDEBAR_TOGGLE_COLLAPSE: &str = "role:button[Collapse session browser]";
const SIDEBAR_FLOATING_PIN: &str = "id:floating-navigation >> role:button[Expand session browser]";
const SIDEBAR_AWAY: &str = "role:button[Away from the sidebar]";

#[test]
fn sidebar_width_survives_workspace_switches_and_hover_peek() {
    let mut app = sidebar_hover_app(Os::Windows);
    let handle = "role:adjustable[Resize workspace panels]";
    let divider_x = |app: &nsh_testing::Headless| {
        app.screen()
            .layout(handle)
            .unwrap()
            .expect("visible sidebar divider")
            .bounds
            .origin
            .x
    };

    app.press(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_DOCKED).unwrap();
    let initial = divider_x(&app);
    let navigation = app.screen().id("id:docked-navigation").unwrap();
    app.drag(handle, point(px(48.0), px(0.0)), Default::default())
        .unwrap();
    let wider = divider_x(&app);
    assert!(wider > initial);

    app.press_key("f7").unwrap();
    app.wait_for("text:mode:rooms").unwrap();
    app.wait_for("text:Rooms pane").unwrap();
    assert_eq!(app.screen().id("id:docked-navigation").unwrap(), navigation);
    assert_eq!(divider_x(&app), wider);

    app.drag(handle, point(px(-80.0), px(0.0)), Default::default())
        .unwrap();
    let narrower = divider_x(&app);
    assert!(narrower < initial);

    app.press_key("f7").unwrap();
    app.wait_for("text:mode:conversations").unwrap();
    assert_eq!(app.screen().id("id:docked-navigation").unwrap(), navigation);
    assert_eq!(divider_x(&app), narrower);

    let navigation_width = |app: &nsh_testing::Headless, selector: &str| {
        app.screen()
            .layout(selector)
            .unwrap()
            .expect("visible navigation")
            .bounds
            .size
            .width
    };
    let docked = navigation_width(&app, "id:docked-navigation");
    app.press(SIDEBAR_TOGGLE_COLLAPSE).unwrap();
    app.hover(SIDEBAR_AWAY).unwrap();
    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();
    let floating = navigation_width(&app, "id:floating-navigation");
    assert!(
        (floating.0 - docked.0).abs() <= 1.0,
        "hovered navigation width {floating:?} should match docked navigation width {docked:?}",
    );
}

#[test]
fn sidebar_hover_peek_macos_handoff_pin_scroll_and_clean_unmount() {
    let mut app = sidebar_hover_app(Os::MacOs);
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));

    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();

    let sidebar = app.screen().id("id:sidebar-scroll").unwrap();
    app.scroll("id:sidebar-scroll", px(160.0)).unwrap();
    app.wait_for("text:scroll:160").unwrap();
    app.press(SIDEBAR_FLOATING_PIN).unwrap();
    app.wait_for(SIDEBAR_DOCKED).unwrap();
    assert_eq!(app.screen().id("id:sidebar-scroll").unwrap(), sidebar);
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));
    assert_eq!(app.screen().matches("text:scroll:160"), Ok(true));

    // Collapsing while hovering the docked inline toggle unmounts it without onMouseLeave;
    // the floating sidebar must not spring back until the pointer moves away first.
    app.hover(SIDEBAR_TOGGLE_COLLAPSE).unwrap();
    app.press(SIDEBAR_TOGGLE_COLLAPSE).unwrap();
    app.run_for(SIDEBAR_HOVER_CLOSE_DELAY * 3).unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_DOCKED), Ok(false));
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));

    app.hover(SIDEBAR_AWAY).unwrap();
    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();

    // Leaving closes after the hover delay + 150ms Presence exit and leaves no focusable controls behind.
    app.hover(SIDEBAR_AWAY).unwrap();
    app.run_for(SIDEBAR_HOVER_CLOSE_DELAY / 2).unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(true));
    app.run_for(SIDEBAR_HOVER_CLOSE_DELAY + std::time::Duration::from_millis(200))
        .unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));
    assert_eq!(
        app.screen().matches("role:button[Navigation actions]"),
        Ok(false)
    );
}

#[test]
fn sidebar_hover_peek_auto_holds_menu_portal_and_search_input() {
    for os in [Os::MacOs, Os::Windows] {
        let mut app = sidebar_hover_app(os);
        app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
        app.wait_for(SIDEBAR_FLOATING).unwrap();

        // Opening a Menu portal inside the floating sidebar holds it open past pointer exit.
        app.press("role:button[Navigation actions]").unwrap();
        app.wait_for("role:menuitem[Rename]").unwrap();
        app.hover(SIDEBAR_AWAY).unwrap();
        app.run_for(SIDEBAR_HOVER_CLOSE_DELAY * 3).unwrap();
        assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(true), "{os:?}");

        // Closing the menu releases the hold (including on Windows where focus returns to trigger).
        app.press_key("escape").unwrap();
        app.run_for(SIDEBAR_HOVER_CLOSE_DELAY * 2).unwrap();
        assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false), "{os:?}");

        // Typing into an Input inside the floating sidebar holds it open even when pointer drifts away.
        app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
        app.wait_for(SIDEBAR_FLOATING).unwrap();
        app.type_text("text:Search rooms…", "ops").unwrap();
        app.hover(SIDEBAR_AWAY).unwrap();
        app.run_for(SIDEBAR_HOVER_CLOSE_DELAY * 3).unwrap();
        assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(true), "{os:?}");
        app.press_key("backspace").unwrap();
        app.wait_for("text:query:op").unwrap();

        // Blurring the input by clicking away releases the hold and closes after the delay.
        app.press(SIDEBAR_AWAY).unwrap();
        app.run_for(SIDEBAR_HOVER_CLOSE_DELAY * 2).unwrap();
        assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false), "{os:?}");
    }
}

#[test]
fn sidebar_hover_peek_windows_top_chrome_mode_switch_releases_hover() {
    let mut app = sidebar_hover_app(Os::Windows);
    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();

    app.press_key("f7").unwrap();
    app.wait_for("text:mode:rooms").unwrap();
    app.wait_for_gone(SIDEBAR_FLOATING, Duration::from_secs(2))
        .unwrap();

    app.hover(SIDEBAR_AWAY).unwrap();
    app.press_key("f7").unwrap();
    app.wait_for("text:mode:conversations").unwrap();

    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();

    app.press(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_DOCKED).unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));
}

fn quick_fallbacks_app() -> nsh_testing::Headless {
    fixture_app("tests/fixtures/quick-fallbacks.tsx")
}

#[test]
fn launcher_scopes_wire_library_calculator_alias_only_scopes_and_ime_guard() {
    let mut app = fixture_app("tests/fixtures/quick-scopes.tsx");
    app.wait_for("text:ready:yes").unwrap();
    app.wait_for("text:Quick Links").unwrap();
    app.wait_for("text:Calculator").unwrap();

    let clear_input = |app: &mut nsh_testing::Headless| {
        app.press_key("mod+a").unwrap();
        app.press_key("backspace").unwrap();
    };

    // 1. IME composition containing a space must NOT enter a Quicklink scope pill.
    app.compose("text:Search tools or ask Maka", "g ong")
        .unwrap();
    app.wait_for("text:scoped:none").unwrap();
    assert!(!app.shows("Google: ong"));
    clear_input(&mut app);

    // 2. Explicit alias ("gopkg") on "Go" prevents "go to settings" from hijacking home results.
    app.type_text("text:Search tools or ask Maka", "go to settings")
        .unwrap();
    app.wait_for("text:Use \"go to settings\" with…").unwrap();
    assert!(app.shows("scoped:none"));
    assert!(!app.shows("Go: to settings"));
    assert!(app.shows("Go"));

    // 3. Typing the explicit alias enters [Go x] and expands via LibraryTool.
    clear_input(&mut app);
    app.type_text("text:Search tools or ask Maka", "gopkg ")
        .unwrap();
    app.wait_for("text:scoped:link-search:tpl-go").unwrap();
    app.type_text("text:Search Go", "fmt").unwrap();
    app.wait_for("text:Go: fmt").unwrap();
    assert!(app.shows("pkg.go.dev/search?q=fmt"));
    app.press_key("escape").unwrap();
    app.wait_for("text:scoped:none").unwrap();

    // 4. Alias-only QuickInlineScope ({ alias: "j" }, no triggers) enters scope and passes "j ..." to input.query().
    clear_input(&mut app);
    app.type_text("text:Search tools or ask Maka", "j ")
        .unwrap();
    app.wait_for("text:scoped:jira-search").unwrap();
    app.type_text("text:Search Jira", "MAKA-42").unwrap();
    app.wait_for("text:Jira: MAKA-42").unwrap();
    app.wait_for("text:jira_query:j MAKA-42").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("text:scoped:none").unwrap();

    // 5. Clicking a search engine row enters its inline scope pill via enterToolEntry.
    clear_input(&mut app);
    app.type_text("text:Search tools or ask Maka", "Google")
        .unwrap();
    app.wait_for("text:Google").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:scoped:link-search:tpl-google").unwrap();
    app.wait_for("text:Type a query to search Google").unwrap();
    app.press_key("backspace").unwrap();
    app.wait_for("text:scoped:none").unwrap();

    // 6. Calculator scope shows empty hint on blank input, "No matches." on invalid input, and evaluates valid input.
    clear_input(&mut app);
    app.type_text("text:Search tools or ask Maka", "calc ")
        .unwrap();
    app.wait_for("text:scoped:calc").unwrap();
    app.wait_for("text:Type an expression, e.g. 24 * 7 or 10 km to mi")
        .unwrap();
    app.type_text("text:24 * 7, 10 km to mi", "10 km to kg")
        .unwrap();
    app.wait_for("text:No matches.").unwrap();
    assert!(!app.shows("Type an expression, e.g. 24 * 7 or 10 km to mi"));
    clear_input(&mut app);
    app.type_text("text:24 * 7, 10 km to mi", "24 * 7").unwrap();
    app.wait_for("text:168").unwrap();
    app.press("role:button[Calculator · Back]").unwrap();
    app.wait_for("text:scoped:none").unwrap();
    app.wait_for(r#"text:Use "calc" with…"#).unwrap();
}

#[test]
fn calculator_keeps_the_expression_for_retry_when_copy_fails() {
    let mut app = fixture_app_with(
        "tests/fixtures/quick-scopes.tsx",
        Size::new(px(720.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            clipboard_write_result: true,
            ..Environment::default()
        },
        false,
    );
    app.wait_for("text:ready:yes").unwrap();
    app.type_text("text:Search tools or ask Maka", "calc ")
        .unwrap();
    app.type_text("text:24 * 7, 10 km to mi", "24 * 7").unwrap();
    app.wait_for("text:168").unwrap();

    for written in [false, true] {
        app.press_key("enter").unwrap();
        assert_eq!(app.screen().clipboard(), Some("168"));
        app.engine().control().dispatch_event(
            ROOT_ID,
            EventKind::ClipboardWrite,
            EventPayload::Map(vec![("written", PayloadValue::Bool(written))]),
        );
        if !written {
            app.wait_until("clipboard response", Duration::from_secs(3), |screen| {
                screen.shows("scoped:none") || screen.shows("Could not copy to the clipboard.")
            })
            .unwrap();
            assert!(app.shows("scoped:calc"));
            assert!(app.shows("24 * 7"));
            assert!(app.shows("168"));
        }
    }
    app.wait_for("text:scoped:none").unwrap();
}

#[test]
fn launcher_renders_multiple_row_fallbacks_without_empty_state_and_runs_on_enter() {
    let mut app = quick_fallbacks_app();
    app.wait_for("text:Maka Baka").unwrap();

    app.type_text("text:Search tools or ask Maka", "zzzz-unmatched")
        .unwrap();
    app.wait_for("text:Use \"zzzz-unmatched\" with…").unwrap();
    assert!(app.shows("Ask Maka"));
    assert!(app.shows("Search Google"));
    assert!(app.shows("Search Docs"));
    assert!(app.shows("docs.example.com/search?q=zzzz-unmatched"));
    assert!(app.shows("Quick question"));
    assert!(!app.shows("Duplicate Google"));
    assert!(!app.shows("No matches."));

    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:ask-maka:zzzz-unmatched")
        .unwrap();

    app.press_key("down").unwrap();
    app.wait_for("text:selected:web-search-ui/tool/fallback/google")
        .unwrap();
    assert!(!app.shows("ui-2/"));
    assert_eq!(
        app.screen()
            .texts()
            .iter()
            .filter(|&&t| t == "Search Google")
            .count(),
        2
    );
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:google:zzzz-unmatched")
        .unwrap();

    app.press_key("up").unwrap();
    app.wait_for("text:selected:quick-chat-ui/tool/fallback/ask-maka")
        .unwrap();
    assert!(!app.shows("ui-1/"));

    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:selected:web-search-ui/tool/fallback/docs")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:docs:zzzz-unmatched").unwrap();

    app.press_key("mod+enter").unwrap();
    app.wait_for("text:triggered:quick-qa:zzzz-unmatched")
        .unwrap();
}

#[test]
fn launcher_places_fallbacks_after_regular_matches_and_clears_on_scope_or_empty_input() {
    let mut app = quick_fallbacks_app();
    app.wait_for("text:Maka Baka").unwrap();

    app.type_text("text:Search tools or ask Maka", "alpha")
        .unwrap();
    app.wait_for("text:Alpha Note").unwrap();
    app.wait_for("text:Use \"alpha\" with…").unwrap();
    assert!(app.shows("Search Google"));
    assert!(app.shows("Search Docs"));

    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:item:alpha").unwrap();

    app.press_key("down").unwrap();
    app.wait_for("text:selected:quick-chat-ui/tool/fallback/ask-maka")
        .unwrap();
    app.press_key("down").unwrap();
    app.wait_for("text:selected:web-search-ui/tool/fallback/google")
        .unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:google:alpha").unwrap();

    app.press_key("mod+a").unwrap();
    app.press_key("backspace").unwrap();
    app.wait_for("text:Tools").unwrap();
    assert!(!app.shows("Use \"alpha\" with…"));
    assert!(!app.shows("Ask Maka"));
    assert!(!app.shows("Search Google"));
    assert!(!app.shows("Quick question"));

    app.type_text("text:Search tools or ask Maka", "notes zzzz")
        .unwrap();
    app.wait_for("text:scoped:notes").unwrap();
    app.wait_for("text:No matches.").unwrap();
    assert!(!app.shows("Search Google"));
    assert!(!app.shows("Ask Maka"));
    assert!(!app.shows("Quick question"));
}

#[test]
fn composer_hero_keeps_position_when_missing_connection_arrives() {
    for (viewport, os, with_chrome, expected_compact) in [
        // Exact 640x480 minimum Windows/Linux window: compact() is false (height >= 480)
        // while 74pt top chrome + header leaves 406pt for Composer.
        (Size::new(px(640.0), px(480.0)), Os::Windows, true, "no"),
        (Size::new(px(640.0), px(420.0)), Os::Windows, true, "yes"),
        (Size::new(px(1200.0), px(800.0)), Os::MacOs, false, "no"),
    ] {
        let mut app = fixture_app_with(
            "tests/fixtures/composer-hero.tsx",
            viewport,
            Environment {
                os,
                idiom: Idiom::Desktop,
                ..Environment::default()
            },
            false,
        );
        app.wait_for(&format!("text:compact:{expected_compact}:chrome:off"))
            .unwrap();
        if with_chrome {
            app.press_key("f3").unwrap();
            app.wait_for(&format!("text:compact:{expected_compact}:chrome:on"))
                .unwrap();
        }
        app.wait_for("id:composer-hero").unwrap();
        let hero_before = app
            .screen()
            .layout("id:composer-hero")
            .unwrap()
            .expect("hero layout");
        let composer_before = app
            .screen()
            .layout("label:Conversation composer")
            .unwrap()
            .expect("composer layout");

        app.press_key("f2").unwrap();
        app.wait_for("role:button[Add a model connection]").unwrap();

        let hero_after = app
            .screen()
            .layout("id:composer-hero")
            .unwrap()
            .expect("hero layout after missing connection");
        let composer_after = app
            .screen()
            .layout("label:Conversation composer")
            .unwrap()
            .expect("composer layout after missing connection");
        let cta = app
            .screen()
            .layout("role:button[Add a model connection]")
            .unwrap()
            .expect("CTA layout");

        assert_eq!(
            hero_after.bounds, hero_before.bounds,
            "hero moved at {viewport:?} ({os:?})"
        );
        assert_eq!(
            composer_after.bounds, composer_before.bounds,
            "composer moved at {viewport:?} ({os:?})"
        );
        assert!(!cta.hidden && !cta.clipped, "CTA clipped at {viewport:?}");
        assert!(
            cta.bounds.origin.y + cta.bounds.size.height <= viewport.height,
            "CTA overflowed viewport {viewport:?}: {:?}",
            cta.bounds
        );

        app.press("role:button[Add a model connection]").unwrap();
        app.wait_for("text:settings:1").unwrap();
    }
}

#[test]
fn delayed_signal_does_not_starve_under_high_frequency_object_churn() {
    let mut app = fixture_app_with(
        "tests/fixtures/delayed-signal.tsx",
        Size::new(px(720.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );
    app.wait_for("text:delayed-shown:false").unwrap();

    // A short active burst that settles before 200ms must not flash after settling.
    app.press("role:button[Churn Working Frame]").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().matches("text:delayed-shown:false"), Ok(true));
    app.press("role:button[Set Worker Idle]").unwrap();
    app.run_for(Duration::from_millis(250)).unwrap();
    assert_eq!(app.screen().matches("text:delayed-shown:false"), Ok(true));

    // Emit fresh { activity: 'working', seq } objects every 50ms across 250ms (> 200ms delay).
    // Boolean memoization via computed() must prevent effect re-runs from restarting the timer.
    for step in 0..5 {
        app.press("role:button[Churn Working Frame]").unwrap();
        app.run_for(Duration::from_millis(50)).unwrap();
        if step < 3 {
            assert_eq!(app.screen().matches("text:delayed-shown:false"), Ok(true));
        }
    }
    app.wait_for("text:delayed-shown:true").unwrap();

    // Turning inactive clears delayed() immediately without waiting.
    app.press("role:button[Set Worker Idle]").unwrap();
    app.wait_for("text:delayed-shown:false").unwrap();
}

#[test]
fn quick_tools_settings_fallback_order_and_toggles_update_launcher_immediately() {
    let mut app = fixture_app_with(
        "tests/fixtures/quick-fallback-prefs.tsx",
        Size::new(px(1440.0), px(900.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );

    // Both QuickToolsSettings and Launcher stay mounted side by side for the entire test.
    app.wait_for("text:Fallback commands").unwrap();
    app.wait_for("text:Use \"rust\" with…").unwrap();
    app.wait_for("role:button[Move Google up]").unwrap();
    assert!(!app.shows("Reset default order"));
    assert!(
        app.screen()
            .texts()
            .iter()
            .filter(|&&t| t == "Ask Maka")
            .count()
            >= 2
    );

    // Default deterministic order puts Ask Maka first in the mounted Launcher.
    app.type_text("label:Search tools or ask Maka", "").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:ask-maka:rust").unwrap();

    // Promote Google above Ask Maka in Settings while Launcher remains mounted;
    // Launcher updates live via quick.fallbacks and Enter now triggers Google.
    app.press("role:button[Clear triggered]").unwrap();
    app.press("role:button[Move Google up]").unwrap();
    app.type_text("label:Search tools or ask Maka", "").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:google:rust").unwrap();

    // Disable Ask Maka in Settings: mounted Launcher immediately removes it (only Settings row remains).
    app.press("role:switch[Ask Maka]").unwrap();
    app.press("role:button[Read storage]").unwrap();
    app.wait_for("text:stored:{\"version\":1,\"order\":[\"maka.quick-library/links/google\",\"maka.quick-chat/tool/ask-maka\",\"maka.quick-library/links/github\"],\"disabled\":[\"maka.quick-chat/tool/ask-maka\"]}")
        .unwrap();
    assert_eq!(
        app.screen()
            .texts()
            .iter()
            .filter(|&&t| t == "Ask Maka")
            .count(),
        1
    );

    // Promote GitHub above Google, then click Reset default order:
    // mounted Launcher immediately switches first row to GitHub, then back to Google while keeping Ask Maka disabled.
    app.press("role:button[Clear triggered]").unwrap();
    app.press("role:button[Move GitHub up]").unwrap();
    app.press("role:button[Move GitHub up]").unwrap();
    app.type_text("label:Search tools or ask Maka", "").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:github:rust").unwrap();

    app.press("role:button[Clear triggered]").unwrap();
    app.wait_for("role:button[Reset default order]").unwrap();
    app.press("role:button[Reset default order]").unwrap();
    app.press("role:button[Read storage]").unwrap();
    app.wait_for(
        "text:stored:{\"version\":1,\"order\":[],\"disabled\":[\"maka.quick-chat/tool/ask-maka\"]}",
    )
    .unwrap();
    assert!(!app.shows("Reset default order"));
    app.type_text("label:Search tools or ask Maka", "").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("text:triggered:google:rust").unwrap();

    // Disabling all remaining row fallbacks hides the fallback section in the mounted Launcher
    // while keeping the mod+enter bar fallback working.
    app.press("role:button[Clear triggered]").unwrap();
    app.press("role:switch[Google]").unwrap();
    app.press("role:switch[GitHub]").unwrap();
    app.wait_for("text:No matches.").unwrap();
    assert!(!app.shows("Use \"rust\" with…"));
    assert!(app.shows("Quick question"));

    app.type_text("label:Search tools or ask Maka", "").unwrap();
    app.press_key("enter").unwrap();
    assert!(app.shows("triggered:none"));

    app.press_key("mod+enter").unwrap();
    app.wait_for("text:triggered:quick-qa:rust").unwrap();
}

#[test]
fn transient_loading_spinners_defer_short_loads_and_use_pane_skeleton_for_lazy_stages() {
    let mut app = fixture_app_with(
        "tests/fixtures/transient-loading-spinners.tsx",
        Size::new(px(960.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );

    // 1. Composer: transient loading() and recovering() are delayed; explicit continuing() and pending.sending() stay immediate.
    app.wait_for("label:Conversation composer").unwrap();
    for (start, stop) in [
        (
            "role:button[Start Composer Loading]",
            "role:button[Stop Composer Loading]",
        ),
        (
            "role:button[Start Composer Recovering]",
            "role:button[Stop Composer Recovering]",
        ),
    ] {
        app.press(start).unwrap();
        app.run_for(Duration::from_millis(100)).unwrap();
        assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
        app.press(stop).unwrap();
        app.run_for(Duration::from_millis(250)).unwrap();
        assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
        app.press(start).unwrap();
        app.run_for(Duration::from_millis(250)).unwrap();
        app.wait_for("role:progressbar").unwrap();
        app.press(stop).unwrap();
        app.run_for(Duration::from_millis(20)).unwrap();
        assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
    }

    app.press("role:button[Start Composer Continuing]").unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(true));
    app.press("role:button[Stop Composer Continuing]").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));

    app.press("role:button[Use Pending Composer]").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
    app.press("role:button[Start Pending Sending]").unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(true));
    app.press("role:button[Stop Pending Sending]").unwrap();
    app.run_for(Duration::from_millis(20)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));

    // 2. RuntimeView default fallback: <200ms renders nothing; >200ms renders full-width PaneSkeleton (not 24x24 spinner).
    app.press("role:button[Mode Stage]").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
    app.run_for(Duration::from_millis(150)).unwrap();
    app.wait_for("role:progressbar[Loading…]").unwrap();
    let skeleton = app
        .screen()
        .layout("role:progressbar[Loading…]")
        .unwrap()
        .expect("PaneSkeleton layout");
    assert!(
        skeleton.bounds.size.width > px(100.0),
        "expected full-width PaneSkeleton instead of 24px LoadingState spinner, got {:?}",
        skeleton.bounds
    );
    app.press("role:button[Resolve Stage]").unwrap();
    app.wait_for("text:Stage content ready").unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));

    // 3. Plugin load failure -> PluginError -> Retry -> delayed PaneSkeleton -> recovery.
    app.press("role:button[Mode Stage Retry]").unwrap();
    app.wait_for("text:Could not load this panel. Transient stage plugin failure")
        .unwrap();
    app.wait_for("role:button[Retry]").unwrap();
    app.press("role:button[Retry]").unwrap();
    app.run_for(Duration::from_millis(100)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
    app.run_for(Duration::from_millis(150)).unwrap();
    app.wait_for("role:progressbar[Loading…]").unwrap();
    let retry_skeleton = app
        .screen()
        .layout("role:progressbar[Loading…]")
        .unwrap()
        .expect("Retry PaneSkeleton layout");
    assert!(
        retry_skeleton.bounds.size.width > px(100.0),
        "expected full-width PaneSkeleton on retry, got {:?}",
        retry_skeleton.bounds
    );
    app.press("role:button[Resolve Retry Stage]").unwrap();
    app.wait_for("text:Retry stage recovered").unwrap();
    assert_eq!(app.screen().matches("role:progressbar"), Ok(false));
}

fn close_whats_new(app: &mut nsh_testing::Headless) {
    app.press("role:button[Done]").unwrap();
    app.wait_for_gone("role:button[Done]", Duration::from_secs(3))
        .unwrap();
}

#[test]
fn whats_new_upgrade_card_opens_details_persists_dismiss_and_reopens_manually() {
    let mut app = fixture_app("tests/fixtures/whats-new.tsx");
    app.wait_for("text:Updated to 0.4.0").unwrap();
    app.wait_for("text:Added PDF preview").unwrap();
    app.wait_for("text:dismissed:0").unwrap();

    // Switching UI locale updates the What's New reminder card immediately via negotiateLocale.
    app.press("role:button[Locale zh-CN]").unwrap();
    app.wait_for("text:新增 PDF 预览").unwrap();
    app.press("role:button[Locale ja]").unwrap();
    app.wait_for("text:Added PDF preview").unwrap();

    // Open full details panel from the non-blocking corner card.
    app.press("role:button[What's New]").unwrap();
    app.wait_for("text:What's New in 0.4.0").unwrap();
    app.wait_for("text:Updated from 0.3.0").unwrap();

    // Switching UI locale to zh-CN selects localized highlights in the modal; unmatched ja falls back to English.
    app.wait_for("text:Added PDF preview").unwrap();
    close_whats_new(&mut app);
    app.wait_for("text:dismissed:1").unwrap();
    app.press("role:button[Locale zh-CN]").unwrap();
    app.press("role:button[Manual What's New]").unwrap();
    app.wait_for("text:新增 PDF 预览").unwrap();
    close_whats_new(&mut app);
    app.press("role:button[Locale ja]").unwrap();
    app.press("role:button[Manual What's New]").unwrap();
    app.wait_for("text:Added PDF preview").unwrap();

    // Closing the details dialog hides the modal cleanly.
    close_whats_new(&mut app);
    app.wait_for("text:dismissed:1").unwrap();
    assert_eq!(app.screen().matches("text:Updated to 0.4.0"), Ok(false));
    assert_eq!(app.screen().matches("text:What's New in 0.4.0"), Ok(false));

    // Manual reopen from Settings always works even after dismissal.
    app.press("role:button[Manual What's New]").unwrap();
    app.wait_for("text:What's New in 0.4.0").unwrap();
    close_whats_new(&mut app);
    assert_eq!(app.screen().matches("text:What's New in 0.4.0"), Ok(false));
}

#[test]
fn whats_new_banner_requires_resolved_notes_for_active_locale_while_manual_open_falls_back() {
    let mut app = fixture_app("tests/fixtures/whats-new.tsx");
    app.wait_for("text:bannerVisible:true").unwrap();

    // Switch snapshot to zh-CN-only highlights (no English notes): English UI suppresses auto banner.
    app.press("role:button[Use Zh-Only Notes]").unwrap();
    app.wait_for("text:bannerVisible:false").unwrap();
    assert_eq!(app.screen().matches("text:Updated to 0.4.0"), Ok(false));

    // Switching UI locale to zh-CN resolves the localized highlights and presents the banner.
    app.press("role:button[Locale zh-CN]").unwrap();
    app.wait_for("text:bannerVisible:true").unwrap();
    app.wait_for("text:仅中文更新亮点").unwrap();

    // Switching back to English hides the auto banner again, while manual What's New still opens with GitHub fallback copy.
    app.press("role:button[Locale en]").unwrap();
    app.wait_for("text:bannerVisible:false").unwrap();
    assert_eq!(app.screen().matches("text:Updated to 0.4.0"), Ok(false));

    app.press("role:button[Manual What's New]").unwrap();
    app.wait_for("text:What's New in 0.4.0").unwrap();
    app.wait_for(
        "text:Updated to 0.4.0. Open the full release notes on GitHub to view every change.",
    )
    .unwrap();
    app.wait_for("role:button[Full release notes]").unwrap();
    close_whats_new(&mut app);
}

#[test]
fn whats_new_dismiss_and_terminal_stay_quiet() {
    // Direct dismissal on desktop persists immediately.
    let mut desktop = fixture_app("tests/fixtures/whats-new.tsx");
    desktop.wait_for("text:Updated to 0.4.0").unwrap();
    desktop.press("role:button[Got it]").unwrap();
    desktop.wait_for("text:dismissed:1").unwrap();
    assert_eq!(desktop.screen().matches("text:Updated to 0.4.0"), Ok(false));

    // Terminal TUI never shows the floating corner card even when upgraded.
    let mut terminal = fixture_app_with(
        "tests/fixtures/whats-new.tsx",
        Size::new(px(120.0), px(40.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Terminal,
            ..Environment::default()
        },
        true,
    );
    terminal.wait_for("text:dismissed:0").unwrap();
    terminal.run_for(Duration::from_millis(50)).unwrap();
    assert_eq!(
        terminal.screen().matches("text:Updated to 0.4.0"),
        Ok(false)
    );
}

#[test]
fn whats_new_sidebar_dock_stays_single_mounted_across_modes_and_preserves_dismiss() {
    let mut app = fixture_app_with(
        "tests/fixtures/whats-new.tsx",
        Size::new(px(1280.0), px(800.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );
    let card = "role:status[Updated to 0.4.0]";
    app.wait_for(card).unwrap();
    app.wait_for("text:stateCalls:1").unwrap();
    assert_eq!(app.screen().count(card), Ok(1));

    let floating_bounds = app.screen().layout(card).unwrap().unwrap().bounds;
    assert!(
        floating_bounds.origin.x > px(700.0),
        "expected top-right floating card when sidebar collapsed, got {:?}",
        floating_bounds
    );

    app.press("role:button[Toggle Sidebar]").unwrap();
    app.wait_until(
        "card docks in conversations sidebar",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout(card)
                .ok()
                .flatten()
                .is_some_and(|l| l.bounds.origin.x < px(220.0))
        },
    )
    .unwrap();
    assert_eq!(app.screen().count(card), Ok(1));
    assert_eq!(app.screen().matches("role:button[Got it]"), Ok(false));
    let conv_card = app.screen().layout(card).unwrap().unwrap().bounds;
    let conv_settings = app
        .screen()
        .layout("role:button[Sidebar Settings]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        conv_card.origin.y + conv_card.size.height <= conv_settings.origin.y,
        "expected docked card above fixed Settings footer: card={:?} footer={:?}",
        conv_card,
        conv_settings
    );

    let mounted = app.screen().id(card).unwrap();
    app.press("role:button[Toggle Mode]").unwrap();
    app.wait_for("text:mode:rooms").unwrap();
    assert_eq!(app.screen().count(card), Ok(1));
    assert_eq!(app.screen().id(card).unwrap(), mounted);
    assert_eq!(
        app.screen().layout(card).unwrap().unwrap().bounds,
        conv_card
    );
    assert_eq!(
        app.screen()
            .layout("role:button[Sidebar Settings]")
            .unwrap()
            .unwrap()
            .bounds,
        conv_settings
    );

    // Collapsing moves the single card back to top-right without re-triggering updater.state IPC.
    app.press("role:button[Toggle Sidebar]").unwrap();
    app.wait_until(
        "card moves back to top-right",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout(card)
                .ok()
                .flatten()
                .is_some_and(|l| l.bounds.origin.x > px(700.0))
        },
    )
    .unwrap();
    assert_eq!(app.screen().count(card), Ok(1));
    assert_eq!(app.screen().matches("text:stateCalls:1"), Ok(true));

    // Dismissing from the docked sidebar persists across subsequent sidebar toggles.
    app.press("role:button[Toggle Sidebar]").unwrap();
    app.wait_until(
        "card re-docks in sidebar before dismiss",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout(card)
                .ok()
                .flatten()
                .is_some_and(|l| l.bounds.origin.x < px(220.0))
        },
    )
    .unwrap();
    app.press("role:button[Dismiss]").unwrap();
    app.wait_for("text:dismissed:1").unwrap();
    assert_eq!(app.screen().count(card), Ok(0));
    app.press("role:button[Toggle Sidebar]").unwrap();
    app.run_for(Duration::from_millis(50)).unwrap();
    assert_eq!(app.screen().count(card), Ok(0));
}

#[test]
fn whats_new_top_right_yields_to_active_toast_and_compact_rooms_drawer() {
    let card = "role:status[Updated to 0.4.0]";

    // Active Toaster toast suppresses the top-right card and restores it once cleared.
    let mut desktop = fixture_app_with(
        "tests/fixtures/whats-new.tsx",
        Size::new(px(1280.0), px(800.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );
    desktop.wait_for(card).unwrap();
    desktop.press("role:button[Show Toast]").unwrap();
    desktop.wait_for("text:Connection interrupted").unwrap();
    assert_eq!(desktop.screen().count(card), Ok(0));
    desktop.press("role:button[Clear Toast]").unwrap();
    desktop.wait_for(card).unwrap();
    assert_eq!(desktop.screen().count(card), Ok(1));

    // Compact viewport (< 768px) Rooms drawer suppresses the top-right fallback card.
    let mut compact = fixture_app_with(
        "tests/fixtures/whats-new.tsx",
        Size::new(px(640.0), px(600.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );
    compact.wait_for(card).unwrap();
    compact.press("role:button[Toggle Mode]").unwrap();
    compact.wait_for("text:mode:rooms").unwrap();
    assert_eq!(compact.screen().count(card), Ok(1));

    compact.press("role:button[Toggle Sidebar]").unwrap();
    compact.wait_for("text:Compact Navigation Drawer").unwrap();
    assert_eq!(compact.screen().count(card), Ok(0));

    compact.press("role:button[Close Drawer]").unwrap();
    compact.wait_for(card).unwrap();
    assert_eq!(compact.screen().count(card), Ok(1));
}

#[test]
fn whats_new_short_viewports_keep_sidebar_footer_and_modal_chrome_unclipped() {
    let card = "role:status[Updated to 0.4.0]";

    // At 800x540 with heavy non-scrolling sidebar chrome, docking yields to top-right
    // so the fixed Settings footer stays completely visible inside the viewport.
    let mut short_sidebar = fixture_app_with(
        "tests/fixtures/whats-new.tsx",
        Size::new(px(800.0), px(540.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );
    short_sidebar.wait_for(card).unwrap();
    short_sidebar
        .press("role:button[Toggle Heavy Chrome]")
        .unwrap();
    short_sidebar.press("role:button[Toggle Sidebar]").unwrap();
    short_sidebar.wait_for("text:Heavy sidebar chrome").unwrap();
    short_sidebar.run_for(Duration::from_millis(50)).unwrap();

    let card_bounds = short_sidebar.screen().layout(card).unwrap().unwrap().bounds;
    assert!(
        card_bounds.origin.x > px(380.0),
        "expected fallback to top-right when 800x540 sidebar lacks vertical budget, got {:?}",
        card_bounds
    );
    let footer_bounds = short_sidebar
        .screen()
        .layout("role:button[Sidebar Settings]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        footer_bounds.size.height >= px(30.0)
            && footer_bounds.origin.y + footer_bounds.size.height <= px(540.0),
        "expected unclipped Sidebar Settings footer in 800x540 viewport, got {:?}",
        footer_bounds
    );

    // At 640x380 with a long changelog, ModalDialog + flexShrink Scroll naturally keeps
    // both DialogHeader and DialogFooter inside the viewport without crowding or clipping.
    let mut short_modal = fixture_app_with(
        "tests/fixtures/whats-new.tsx",
        Size::new(px(640.0), px(380.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );
    short_modal
        .wait_for("role:button[Manual What's New]")
        .unwrap();
    short_modal.press("role:button[Manual What's New]").unwrap();
    short_modal.wait_for("text:What's New in 0.4.0").unwrap();
    short_modal.wait_for("role:button[Done]").unwrap();

    let header_bounds = short_modal
        .screen()
        .layout("text:What's New in 0.4.0")
        .unwrap()
        .unwrap()
        .bounds;
    let done_bounds = short_modal
        .screen()
        .layout("role:button[Done]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        header_bounds.origin.y >= px(0.0) && header_bounds.size.height > px(10.0),
        "expected visible modal header at 380px height, got {:?}",
        header_bounds
    );
    assert!(
        done_bounds.size.height >= px(28.0)
            && done_bounds.origin.y + done_bounds.size.height <= px(380.0),
        "expected unclipped Done footer button at 380px height, got {:?}",
        done_bounds
    );
    assert!(
        header_bounds.origin.y + header_bounds.size.height < done_bounds.origin.y,
        "expected non-overlapping header and footer: header={:?} done={:?}",
        header_bounds,
        done_bounds
    );
    close_whats_new(&mut short_modal);
    assert_eq!(
        short_modal.screen().matches("text:What's New in 0.4.0"),
        Ok(false)
    );
}

#[test]
fn sidebar_pulses_only_for_visible_work_and_stops_on_idle() {
    use nsh_core::{Keyframes, MountItem};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let mut app = fixture_app_with(
        "tests/fixtures/sidebar-row-stability.tsx",
        Size::new(px(360.0), px(640.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        true,
    );
    app.wait_for("text:Working review").unwrap();
    let activity = |app: &mut nsh_testing::Headless, state: &str| {
        app.send_host_event(
            "catalog-tick",
            serde_json::json!({"id": "s-working", "activity": state}),
        )
        .unwrap();
    };
    activity(&mut app, "idle");
    let pulse = Arc::new(Mutex::new(None));
    let observed = pulse.clone();
    let saw_spin = Arc::new(AtomicBool::new(false));
    let spin_flag = saw_spin.clone();
    app.observe(move |_, batch| {
        let mut active = observed.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::ViewStyle { style, .. }
                    if style
                        .animation
                        .is_some_and(|a| a.keyframes == Keyframes::Spin) =>
                {
                    spin_flag.store(true, Ordering::Release);
                }
                MountItem::ViewStyle { id, style }
                    if style.animation.is_some_and(|a| {
                        a.keyframes == Keyframes::Pulse
                            && a.duration >= 2200.0
                            && a.duration <= 2600.0
                    }) =>
                {
                    *active = Some(*id);
                }
                MountItem::Delete { id } | MountItem::ViewStyle { id, .. }
                    if *active == Some(*id) =>
                {
                    *active = None;
                }
                _ => {}
            }
        }
    });
    let pulsing = || pulse.lock().unwrap().is_some();
    activity(&mut app, "working");
    assert!(pulsing());
    let working_bg = app
        .screen()
        .view_style("id:sidebar-session-status-s-working")
        .unwrap()
        .unwrap()
        .background_color;
    app.send_host_event("sidebar-visible", false.into())
        .unwrap();
    assert!(!pulsing());
    app.send_host_event("sidebar-visible", true.into()).unwrap();
    assert!(pulsing());
    let unread_style_motion = app
        .screen()
        .view_style("id:sidebar-session-status-s-unread")
        .unwrap()
        .unwrap();
    assert!(unread_style_motion.background_color.is_some());
    assert_eq!(unread_style_motion.border_widths[0], px(0.0));

    app.set_environment("reduce motion", |env| env.reduce_motion = true)
        .unwrap();
    assert!(!pulsing());
    let unread_style_reduced = app
        .screen()
        .view_style("id:sidebar-session-status-s-unread")
        .unwrap()
        .unwrap();
    let working_style_reduced = app
        .screen()
        .view_style("id:sidebar-session-status-s-working")
        .unwrap()
        .unwrap();
    assert!(unread_style_reduced.background_color.is_none());
    assert!(unread_style_reduced.border_widths[0] > px(0.0));
    assert!(working_style_reduced.background_color.is_some());
    assert_eq!(working_style_reduced.border_widths[0], px(0.0));

    app.set_environment("restore motion", |env| env.reduce_motion = false)
        .unwrap();
    assert!(pulsing());
    let unread_style_restored = app
        .screen()
        .view_style("id:sidebar-session-status-s-unread")
        .unwrap()
        .unwrap();
    assert!(unread_style_restored.background_color.is_some());
    assert_eq!(unread_style_restored.border_widths[0], px(0.0));
    activity(&mut app, "waiting");
    assert!(!pulsing());
    let waiting_bg = app
        .screen()
        .view_style("id:sidebar-session-status-s-working")
        .unwrap()
        .unwrap()
        .background_color;
    assert_ne!(working_bg, waiting_bg);
    assert!(
        app.screen()
            .matches("role:button[Open conversation Working review · Waiting for you]")
            .unwrap()
    );
    activity(&mut app, "working");
    assert!(pulsing());
    activity(&mut app, "idle");
    assert!(!pulsing());
    assert!(!saw_spin.load(Ordering::Acquire));
}

#[test]
fn catalog_update_keeps_sidebar_row_mounted_and_clears_hover_on_leave() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let mut app = fixture_app_with(
        "tests/fixtures/sidebar-row-stability.tsx",
        Size::new(px(360.0), px(640.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );

    let row_a = "role:button[Open conversation Alpha review]";
    let row_b = "role:button[Open conversation Beta review]";
    let actions_a = "role:button[Actions for Alpha review]";
    let actions_b = "role:button[Actions for Beta review]";

    app.wait_for(row_a).unwrap();
    app.wait_for(row_b).unwrap();

    app.hover(row_a).unwrap();
    app.wait_until(
        "row A actions appear on hover",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style(actions_a)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.5)
        },
    )
    .unwrap();

    let deletes = Arc::new(AtomicUsize::new(0));
    let deletes_obs = Arc::clone(&deletes);
    let recording = Arc::new(AtomicUsize::new(0));
    let recording_obs = Arc::clone(&recording);
    app.observe(move |_step, batch| {
        if recording_obs.load(Ordering::Acquire) == 0 {
            return;
        }
        let n = batch
            .items
            .iter()
            .filter(|item| matches!(item, nsh_core::MountItem::Delete { .. }))
            .count();
        deletes_obs.fetch_add(n, Ordering::AcqRel);
    });

    recording.store(1, Ordering::Release);
    app.send_host_event(
        "catalog-tick",
        serde_json::json!({
            "id": "s-working",
            "activity": "idle",
            "title": "Working review (idle)"
        }),
    )
    .unwrap();
    app.wait_for("text:Working review (idle)").unwrap();
    recording.store(0, Ordering::Release);

    app.hover(row_b).unwrap();
    app.wait_until(
        "row B actions appear on hover",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style(actions_b)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.5)
        },
    )
    .unwrap();

    let row_a_opacity = app
        .screen()
        .view_style(actions_a)
        .unwrap()
        .map(|style| style.opacity);
    assert_eq!(
        row_a_opacity,
        Some(0.0),
        "row A hover stuck after sibling catalog update (opacity={row_a_opacity:?}, deletes={})",
        deletes.load(Ordering::Acquire),
    );

    let delete_count = deletes.load(Ordering::Acquire);
    assert!(
        delete_count < 10,
        "unexpected mass view teardown on sibling catalog update: {delete_count} deletes",
    );

    // Open the row actions menu, begin a press on "Open to the side", tick an
    // unrelated sibling session, and verify the same menu item NodeId stays
    // mounted and completes activation.
    app.hover(row_a).unwrap();
    app.wait_until(
        "row A actions return on hover",
        Duration::from_secs(2),
        |screen| {
            screen
                .view_style(actions_a)
                .ok()
                .flatten()
                .is_some_and(|style| style.opacity > 0.5)
        },
    )
    .unwrap();
    app.press(actions_a).unwrap();
    let open_beside = "role:menuitem[Open to the side]";
    app.wait_for(open_beside).unwrap();
    let item_id = app.screen().press_target(open_beside).unwrap().unwrap();
    app.engine().control().dispatch_event(
        item_id,
        nsh_core::EventKind::PressDown,
        nsh_core::EventPayload::Press(Default::default()),
    );
    app.settle();

    app.send_host_event(
        "catalog-tick",
        serde_json::json!({
            "id": "s-working",
            "activity": "working",
            "title": "Working review (active again)"
        }),
    )
    .unwrap();
    app.wait_for("text:Working review (active again)").unwrap();

    assert_eq!(
        app.screen().press_target(open_beside).unwrap(),
        Some(item_id),
        "open session menu item NodeId changed across sibling catalog update",
    );
    app.engine().control().dispatch_event(
        item_id,
        nsh_core::EventKind::PressUp,
        nsh_core::EventPayload::Press(Default::default()),
    );
    app.settle();
    app.engine().control().dispatch_event(
        item_id,
        nsh_core::EventKind::Press,
        nsh_core::EventPayload::Press(Default::default()),
    );
    app.settle();
    app.wait_for("text:beside:s-alpha").unwrap();

    app.press(row_a).unwrap();
    app.wait_for("text:selected:s-alpha").unwrap();
}

#[test]
fn role_select_hover_does_not_shift_rows_or_leave_footer_gap() {
    let mut app = fixture_app_with(
        "tests/fixtures/role-select.tsx",
        Size::new(px(960.0), px(640.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );

    let trigger = "role:button[Role]";
    let row_astra = "role:button[astra reviewer]";
    let row_maka = "role:button[maka regular]";
    let row_deep = "role:button[deep auditor]";
    let row_long = "role:button[long verifier]";
    let row_offline = "role:button[offline helper]";
    let footer = "role:button[New role from current settings]";

    app.wait_for(trigger).unwrap();
    let trigger_box = app.screen().layout(trigger).unwrap().unwrap();
    app.press(trigger).unwrap();

    app.wait_for(row_astra).unwrap();
    app.wait_for(row_maka).unwrap();
    app.wait_for(row_deep).unwrap();
    app.wait_for(row_long).unwrap();
    app.wait_for(footer).unwrap();

    let snapshot = |app: &nsh_testing::Headless| {
        (
            app.screen().layout(row_astra).unwrap().unwrap(),
            app.screen().layout(row_maka).unwrap().unwrap(),
            app.screen().layout(row_deep).unwrap().unwrap(),
            app.screen().layout(footer).unwrap().unwrap(),
        )
    };

    app.hover(row_maka).unwrap();
    app.wait_for("text:@maka-regular · Personal").unwrap();
    let (astra_maka, maka_maka, deep_maka, footer_maka) = snapshot(&app);

    app.hover(row_astra).unwrap();
    app.wait_for("text:@astra-reviewer · Personal").unwrap();
    let (astra_astra, maka_astra, deep_astra, footer_astra) = snapshot(&app);

    app.hover(row_deep).unwrap();
    app.wait_for("text:@deep-auditor · Personal").unwrap();
    let (astra_deep, maka_deep, deep_deep, footer_deep) = snapshot(&app);

    let assert_same_y = |label: &str, a: f32, b: f32| {
        assert!(
            (a - b).abs() < 0.5,
            "{label} shifted vertically on hover: {a:.1} -> {b:.1} (delta {:.1}pt)",
            b - a
        );
    };

    assert_same_y(
        "astra row (maka -> astra)",
        astra_maka.bounds.origin.y.0,
        astra_astra.bounds.origin.y.0,
    );
    assert_same_y(
        "maka row (maka -> astra)",
        maka_maka.bounds.origin.y.0,
        maka_astra.bounds.origin.y.0,
    );
    assert_same_y(
        "deep row (maka -> astra)",
        deep_maka.bounds.origin.y.0,
        deep_astra.bounds.origin.y.0,
    );
    assert_same_y(
        "footer (maka -> astra)",
        footer_maka.bounds.origin.y.0,
        footer_astra.bounds.origin.y.0,
    );

    assert_same_y(
        "astra row (maka -> deep)",
        astra_maka.bounds.origin.y.0,
        astra_deep.bounds.origin.y.0,
    );
    assert_same_y(
        "maka row (maka -> deep)",
        maka_maka.bounds.origin.y.0,
        maka_deep.bounds.origin.y.0,
    );
    assert_same_y(
        "deep row (maka -> deep)",
        deep_maka.bounds.origin.y.0,
        deep_deep.bounds.origin.y.0,
    );
    assert_same_y(
        "footer (maka -> deep)",
        footer_maka.bounds.origin.y.0,
        footer_deep.bounds.origin.y.0,
    );

    let footer_bottom = footer_deep.bounds.origin.y.0 + footer_deep.bounds.size.height.0;
    let gap_to_trigger = trigger_box.bounds.origin.y.0 - footer_bottom;
    assert!(
        gap_to_trigger <= 20.0,
        "unexpected dead gap below footer button: footer_bottom={footer_bottom:.1}, trigger_top={:.1}, gap={gap_to_trigger:.1}pt",
        trigger_box.bounds.origin.y.0
    );

    let slug_deep_before = app
        .screen()
        .layout("text:@deep-auditor · Personal")
        .unwrap()
        .unwrap();
    app.scroll("text:@deep-auditor · Personal", px(120.0))
        .unwrap();
    app.wait_until("deep preview scrolled", Duration::from_secs(2), |screen| {
        screen
            .layout("text:@deep-auditor · Personal")
            .ok()
            .flatten()
            .is_some_and(|l| l.bounds.origin.y.0 < slug_deep_before.bounds.origin.y.0 - 10.0)
    })
    .unwrap();

    app.hover(row_long).unwrap();
    app.wait_for("text:@long-verifier · Personal").unwrap();
    let slug_long = app
        .screen()
        .layout("text:@long-verifier · Personal")
        .unwrap()
        .unwrap();
    assert!(
        !slug_long.clipped
            && (slug_long.bounds.origin.y.0 - slug_deep_before.bounds.origin.y.0).abs() < 1.0,
        "preview inherited prior scroll offset: expected y≈{:.1} unclipped, got y={:.1} clipped={}",
        slug_deep_before.bounds.origin.y.0,
        slug_long.bounds.origin.y.0,
        slug_long.clipped
    );

    app.press(row_maka).unwrap();
    app.wait_for("text:selected:maka-regular").unwrap();

    app.send_host_event("fixture.grouped", serde_json::json!({}))
        .unwrap();
    app.wait_for("text:selected:astra-reviewer").unwrap();
    let selected_trigger = "role:button[Role: astra reviewer]";
    app.press(selected_trigger).unwrap();
    app.wait_for(row_offline).unwrap();
    app.wait_for("text:@astra-reviewer · Personal").unwrap();

    let offline_before = app.screen().layout(row_offline).unwrap().unwrap();
    let footer_grouped = app.screen().layout(footer).unwrap().unwrap();
    assert!(
        !offline_before.clipped
            && offline_before.bounds.origin.y.0 + offline_before.bounds.size.height.0
                <= footer_grouped.bounds.origin.y.0,
        "last grouped role row was clipped despite available height: offline={offline_before:?}, footer={footer_grouped:?}"
    );

    app.hover(row_deep).unwrap();
    app.wait_for("text:@deep-auditor · Personal").unwrap();
    let offline_after = app.screen().layout(row_offline).unwrap().unwrap();
    assert_same_y(
        "grouped last row (default -> deep)",
        offline_before.bounds.origin.y.0,
        offline_after.bounds.origin.y.0,
    );

    app.set_viewport(Size::new(px(500.0), px(640.0))).unwrap();
    app.wait_until(
        "narrow viewport hides preview",
        Duration::from_secs(2),
        |screen| !screen.shows("@deep-auditor · Personal"),
    )
    .unwrap();
    let narrow_offline = app.screen().layout(row_offline).unwrap().unwrap();
    assert!(
        !narrow_offline.clipped,
        "narrow single-column list clipped last row: {narrow_offline:?}"
    );

    app.set_viewport(Size::new(px(960.0), px(220.0))).unwrap();
    app.wait_for("text:@deep-auditor · Personal").unwrap();
    let short_footer = app.screen().layout(footer).unwrap().unwrap();
    assert!(
        short_footer.bounds.origin.y.0 >= 0.0,
        "short viewport pushed footer above viewport: {short_footer:?}"
    );
}

#[test]
fn plugin_error_escape_hatches_render_and_trigger_by_root_scope() {
    let mut app = fixture_app("tests/fixtures/plugin-error-escape-hatch.tsx");
    app.wait_for("text:Could not load this panel. Remote plugin bundle failed to load")
        .unwrap();

    // Remote state shows Retry, Switch to this computer, and Open settings; each invokes its callback.
    app.wait_for("role:button[Retry]").unwrap();
    app.wait_for("role:button[Switch to this computer]")
        .unwrap();
    app.wait_for("role:button[Open settings]").unwrap();

    app.press("role:button[Switch to this computer]").unwrap();
    app.wait_for("text:counts:retry=0,local=1,settings=0")
        .unwrap();

    app.press("role:button[Open settings]").unwrap();
    app.wait_for("text:counts:retry=0,local=1,settings=1")
        .unwrap();

    app.press("role:button[Retry]").unwrap();
    app.wait_for("text:counts:retry=1,local=1,settings=1")
        .unwrap();

    // Narrow sidebar width wraps buttons cleanly within container bounds without clipping.
    app.press("role:button[Narrow Width]").unwrap();
    app.wait_until(
        "narrow container resized to 220px",
        Duration::from_secs(2),
        |screen| {
            screen
                .layout("Error Panel Container")
                .ok()
                .flatten()
                .is_some_and(|info| info.bounds.size.width.0 <= 221.0)
        },
    )
    .unwrap();
    let container = app
        .screen()
        .layout("Error Panel Container")
        .unwrap()
        .expect("container layout");
    let container_left = container.bounds.origin.x.0;
    let container_right = container_left + container.bounds.size.width.0;
    for label in [
        "role:button[Retry]",
        "role:button[Switch to this computer]",
        "role:button[Open settings]",
    ] {
        let btn = app.screen().layout(label).unwrap().expect(label);
        let btn_left = btn.bounds.origin.x.0;
        let btn_right = btn_left + btn.bounds.size.width.0;
        assert!(
            !btn.clipped && btn_left >= container_left - 0.5 && btn_right <= container_right + 0.5,
            "narrow sidebar overflowed or clipped {label}: btn={btn:?}, container={container:?}"
        );
    }

    // Local state hides Switch to this computer while keeping Retry and Open settings.
    app.press("role:button[Set Local]").unwrap();
    app.wait_until(
        "local state hides Switch to this computer",
        Duration::from_secs(2),
        |screen| screen.matches("role:button[Switch to this computer]") == Ok(false),
    )
    .unwrap();
    assert_eq!(app.screen().matches("role:button[Retry]"), Ok(true));
    assert_eq!(app.screen().matches("role:button[Open settings]"), Ok(true));

    // When settings are already open, Open settings is suppressed.
    app.press("role:button[Set Remote]").unwrap();
    app.press("role:button[Hide Settings]").unwrap();
    app.wait_until(
        "open settings hidden while settings overlay is open",
        Duration::from_secs(2),
        |screen| screen.matches("role:button[Open settings]") == Ok(false),
    )
    .unwrap();
    assert_eq!(app.screen().matches("role:button[Retry]"), Ok(true));
    assert_eq!(
        app.screen().matches("role:button[Switch to this computer]"),
        Ok(true)
    );

    // Without shell recovery registered, only Retry remains.
    app.press("role:button[Clear Recovery]").unwrap();
    app.wait_until(
        "cleared recovery leaves only Retry",
        Duration::from_secs(2),
        |screen| {
            screen.matches("role:button[Switch to this computer]") == Ok(false)
                && screen.matches("role:button[Open settings]") == Ok(false)
        },
    )
    .unwrap();
    assert_eq!(app.screen().matches("role:button[Retry]"), Ok(true));
}

#[test]
fn pinned_section_header_aligns_left_with_chats_header() {
    let mut app = fixture_app_with(
        "tests/fixtures/sidebar-add-project.tsx",
        Size::new(px(640.0), px(720.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );

    app.wait_for("role:button[Seed sessions]").unwrap();
    app.press("role:button[Seed sessions]").unwrap();
    app.wait_for("text:Pinned").unwrap();
    app.wait_for("text:Chats").unwrap();

    app.wait_for("role:button[Add project]").unwrap();
    assert!(!app.screen().matches("text:Projects").unwrap());
    let pinned_button_x = f32::from(
        app.screen()
            .layout("role:button[Collapse Pinned]")
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .x,
    );
    let pinned_x = f32::from(
        app.screen()
            .layout("text:Pinned")
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .x,
    );
    let chats_x = f32::from(
        app.screen()
            .layout("text:Chats")
            .unwrap()
            .unwrap()
            .bounds
            .origin
            .x,
    );
    let label_inset = 8.0 + 12.0 + 6.0;
    assert!(
        (pinned_button_x + label_inset - chats_x).abs() <= 0.5,
        "Chats label ({chats_x}) should follow the same inset, chevron and gap as Pinned"
    );
    assert!(
        (pinned_x - chats_x).abs() <= 0.5,
        "Pinned ({pinned_x}) and Chats ({chats_x}) labels should align"
    );
}

#[test]
fn role_select_refreshes_roles_and_clears_project_role_on_workspace_switch() {
    let mut app = fixture_app_with(
        "tests/fixtures/role-select.tsx",
        Size::new(px(960.0), px(640.0)),
        Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        false,
    );

    // Start in Project A: both personal roles and Project A's role appear.
    app.send_host_event("fixture.workspace", serde_json::json!("/tmp/project-a"))
        .unwrap();
    app.wait_for("text:workspace:/tmp/project-a").unwrap();
    app.press("role:button[Role]").unwrap();
    app.wait_for("role:button[project a helper]").unwrap();
    app.wait_for("role:button[maka regular]").unwrap();

    // Select Project A's project-scoped role, gate Project B's first watchRoles snapshot,
    // then switch workspace to Project B: stale Project A roles must clear immediately
    // and never appear while Project B is still loading.
    app.press("role:button[project a helper]").unwrap();
    app.wait_for("text:selected:project-a-helper").unwrap();
    app.send_host_event("fixture.gate", serde_json::json!("/tmp/project-b"))
        .unwrap();
    app.send_host_event("fixture.workspace", serde_json::json!("/tmp/project-b"))
        .unwrap();
    app.wait_for("text:workspace:/tmp/project-b").unwrap();
    app.wait_for("text:selected:none").unwrap();

    app.press("role:button[Role]").unwrap();
    app.wait_for("text:Loading…").unwrap();
    assert!(
        !app.screen().shows("project a helper"),
        "stale project A role must not be selectable before project B snapshot arrives"
    );
    assert!(
        !app.screen().shows("maka regular"),
        "previous workspace roles must clear while new workspace snapshot is pending"
    );

    // Release Project B's first snapshot: Project B's roles and personal roles appear.
    app.send_host_event("fixture.release", serde_json::json!({}))
        .unwrap();
    app.wait_for("role:button[project b helper]").unwrap();
    app.wait_for("role:button[maka regular]").unwrap();
    assert!(
        !app.screen().shows("project a helper"),
        "project A role must not appear after switching workspace to project B"
    );
    assert!(
        !app.screen().shows("Loading…"),
        "loading indicator must clear once project B snapshot arrives"
    );

    // Selecting a personal (user-scoped) role must persist across workspace switches.
    app.press("role:button[maka regular]").unwrap();
    app.wait_for("text:selected:maka-regular").unwrap();
    app.send_host_event("fixture.workspace", serde_json::json!("/tmp/project-a"))
        .unwrap();
    app.wait_for("text:workspace:/tmp/project-a").unwrap();
    app.wait_for("text:selected:maka-regular").unwrap();
}
