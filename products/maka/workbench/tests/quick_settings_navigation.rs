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

fn fixture_app_with(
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

fn fixture_app(fixture: &str) -> nsh_testing::Headless {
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

const SIDEBAR_HOVER_CLOSE_DELAY: Duration = Duration::from_millis(180);
const SIDEBAR_FLOATING: &str = "text:Floating navigation";
const SIDEBAR_DOCKED: &str = "text:Docked navigation";
const SIDEBAR_TOGGLE_EXPAND: &str = "role:button[Expand session browser]";
const SIDEBAR_TOGGLE_COLLAPSE: &str = "role:button[Collapse session browser]";
const SIDEBAR_FLOATING_PIN: &str = "id:floating-navigation >> role:button[Expand session browser]";
const SIDEBAR_AWAY: &str = "role:button[Away from the sidebar]";

#[test]
fn sidebar_hover_peek_macos_handoff_pin_scroll_and_clean_unmount() {
    let mut app = sidebar_hover_app(Os::MacOs);
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));

    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();

    // Scroll inside the floating sidebar, then Pin: the docked sidebar inherits the scroll offset.
    app.scroll("id:sidebar-scroll", px(160.0)).unwrap();
    app.wait_for("text:scroll:160").unwrap();
    app.press(SIDEBAR_FLOATING_PIN).unwrap();
    app.wait_for(SIDEBAR_DOCKED).unwrap();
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

    // Leaving closes after the delay and leaves no hidden focusable controls behind.
    app.hover(SIDEBAR_AWAY).unwrap();
    app.run_for(SIDEBAR_HOVER_CLOSE_DELAY / 2).unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(true));
    app.run_for(SIDEBAR_HOVER_CLOSE_DELAY).unwrap();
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

    // Switching workspaceMode while the pointer rests on the top-chrome toggle must release the
    // previous workspace's hover state so returning does not falsely arm waitForExit.
    app.press_key("f7").unwrap();
    app.wait_for("text:mode:rooms").unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));

    app.hover("role:button[Away from rooms]").unwrap();
    app.press_key("f7").unwrap();
    app.wait_for("text:mode:conversations").unwrap();

    app.hover(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_FLOATING).unwrap();

    app.press(SIDEBAR_TOGGLE_EXPAND).unwrap();
    app.wait_for(SIDEBAR_DOCKED).unwrap();
    assert_eq!(app.screen().matches(SIDEBAR_FLOATING), Ok(false));
}

fn boot_reveal_app(idiom: Idiom) -> nsh_testing::Headless {
    let mut app = fixture_app_with(
        "tests/fixtures/boot-reveal-overlay.tsx",
        Size::new(px(960.0), px(640.0)),
        Environment {
            os: Os::MacOs,
            idiom,
            ..Environment::default()
        },
        true,
    );
    app.wait_for("text:dismissed:none").unwrap();
    app
}

#[test]
fn boot_overlay_covers_root_load_without_spinner_and_unmounts_on_ready() {
    let mut app = boot_reveal_app(Idiom::Desktop);

    // Past LOADING_DELAY_MS while root plugin is still loading: only the overlay boot mark renders
    // (no duplicate centered LoadingState spinner from renderContribution(..., { loading: false })).
    app.run_for(Duration::from_millis(260)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar[Loading…]"), Ok(true));
    assert_eq!(app.screen().matches("text:root-mounted"), Ok(false));

    // Root plugin mounts underneath the overlay while warming up; overlay remains until ready.
    app.press("role:button[Resolve Root Plugin]").unwrap();
    app.wait_for("text:root-mounted").unwrap();
    assert_eq!(app.screen().matches("text:dismissed:none"), Ok(true));

    // Reporting workbench ready fades out and unmounts the overlay, restoring clicks and text input.
    app.press("role:button[Report Workbench Ready]").unwrap();
    app.run_for(Duration::from_millis(250)).unwrap();
    app.wait_for("text:dismissed:ready").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );

    app.press("role:button[Main Action]").unwrap();
    app.wait_for("text:clicks:1").unwrap();
    app.type_text("text:Type here…", "hello").unwrap();
    app.wait_for("text:typed:hello").unwrap();
}

#[test]
fn boot_overlay_releases_on_hard_timeout_when_ready_never_arrives() {
    let mut app = boot_reveal_app(Idiom::Desktop);
    app.press("role:button[Resolve Root Plugin]").unwrap();
    app.wait_for("text:root-mounted").unwrap();

    app.run_for(Duration::from_millis(1000)).unwrap();
    assert_eq!(app.screen().matches("text:dismissed:none"), Ok(true));

    app.run_for(Duration::from_millis(500)).unwrap();
    app.wait_for("text:dismissed:timeout").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );

    app.press("role:button[Main Action]").unwrap();
    app.wait_for("text:clicks:1").unwrap();
}

#[test]
fn boot_overlay_releases_immediately_on_startup_error() {
    let mut app = boot_reveal_app(Idiom::Desktop);
    app.run_for(Duration::from_millis(260)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar[Loading…]"), Ok(true));

    app.press("role:button[Trigger Boot Error]").unwrap();
    app.wait_for("text:dismissed:error").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );

    app.press("role:button[Retry Boot]").unwrap();
    app.wait_for("text:retries:1").unwrap();
}

#[test]
fn boot_overlay_supports_terminal_idiom_and_unmounts_immediately_on_ready() {
    let mut app = boot_reveal_app(Idiom::Terminal);
    app.run_for(Duration::from_millis(260)).unwrap();
    assert_eq!(app.screen().matches("role:progressbar[Loading…]"), Ok(true));

    app.press("role:button[Resolve Root Plugin]").unwrap();
    app.wait_for("text:root-mounted").unwrap();
    app.press("role:button[Report Workbench Ready]").unwrap();
    app.wait_for("text:dismissed:ready").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );

    app.press("role:button[Main Action]").unwrap();
    app.wait_for("text:clicks:1").unwrap();
}

#[test]
fn boot_overlay_timeout_with_slow_root_plugin_keeps_fallback_boot_state_until_loaded() {
    let mut app = boot_reveal_app(Idiom::Desktop);

    // Root plugin stays pending past the 1200ms hard timeout + fade:
    // overlay dismisses, and the gated root loading fallback keeps BrandBootState visible (never blank).
    app.run_for(Duration::from_millis(1500)).unwrap();
    app.wait_for("text:dismissed:timeout").unwrap();
    assert_eq!(app.screen().matches("text:root-mounted"), Ok(false));
    assert_eq!(app.screen().matches("role:progressbar[Loading…]"), Ok(true));

    // Once the slow root plugin finally resolves, root UI mounts and progressbar clears.
    app.press("role:button[Resolve Root Plugin]").unwrap();
    app.wait_for("text:root-mounted").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );
    app.press("role:button[Main Action]").unwrap();
    app.wait_for("text:clicks:1").unwrap();
}

#[test]
fn boot_overlay_root_plugin_failure_and_retry_shows_boot_state_instead_of_blank() {
    let mut app = boot_reveal_app(Idiom::Desktop);
    app.run_for(Duration::from_millis(260)).unwrap();

    // Failing root plugin load immediately dismisses the boot overlay and surfaces PluginError Retry.
    app.press("role:button[Reject Root Plugin]").unwrap();
    app.wait_for("text:dismissed:error").unwrap();
    app.wait_for("role:button[Retry]").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );

    // Pressing Retry re-enters loading state: gated fallback renders BrandBootState immediately (no blank screen).
    app.press("role:button[Retry]").unwrap();
    app.wait_for("role:progressbar[Loading…]").unwrap();

    // Resolving on retry mounts root UI cleanly.
    app.press("role:button[Resolve Root Plugin]").unwrap();
    app.wait_for("text:root-mounted").unwrap();
    assert_eq!(
        app.screen().matches("role:progressbar[Loading…]"),
        Ok(false)
    );
    app.press("role:button[Main Action]").unwrap();
    app.wait_for("text:clicks:1").unwrap();
}

#[test]
fn delayed_signal_does_not_starve_under_high_frequency_object_churn() {
    let mut app = boot_reveal_app(Idiom::Desktop);
    app.wait_for("text:delayed-shown:false").unwrap();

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

fn quick_fallbacks_app() -> nsh_testing::Headless {
    fixture_app("tests/fixtures/quick-fallbacks.tsx")
}

#[test]
fn launcher_renders_multiple_row_fallbacks_without_empty_state_and_runs_on_enter() {
    let mut app = quick_fallbacks_app();
    app.wait_for("text:Maka Bot").unwrap();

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
    app.wait_for("text:Maka Bot").unwrap();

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
