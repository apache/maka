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
struct ChannelsTestHost;

#[nsh_core::element::class]
impl ChannelsTestHost {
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

fn channels_hub_app() -> nsh_testing::Headless {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut registry = maka_workbench::bindings::ui_registry();
    registry.value("host", || Instance::new(ChannelsTestHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: manifest_dir
            .join("tests/fixtures/channels-settings-hub.tsx")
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
        viewport: Size::new(px(1024.0), px(720.0)),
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
fn channels_hub_modal_discard_guard_keyboard_switching_and_modifier_safety() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    // Channel plugins are consolidated under Channels and not shown in the sidebar.
    assert!(!app.shows("Alpha Channel"));
    assert!(!app.shows("Beta Channel"));

    // Open Channels -> auto-selects first channel directly with zero extra click.
    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    // Typing and pressing arrow/Home/End inside a channel input must not switch channels.
    app.type_text("text:Write alpha draft", "unsaved").unwrap();
    app.press_key("left").unwrap();
    app.press_key("right").unwrap();
    app.press_key("home").unwrap();
    app.press_key("end").unwrap();
    assert!(app.shows("Alpha panel active"));

    // Switching tabs with a dirty draft opens a real createSettingsDiscard modal (non-batched);
    // confirming must complete the transition and restore keyboard focus to the target tab.
    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Discard unsaved changes?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    assert!(app.shows("Alpha panel active"));

    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Discard unsaved changes?").unwrap();
    app.press("role:button[Discard changes]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    app.wait_for("text:state:unmounts=1;revealed=0").unwrap();

    // Modified arrow keys on a focused tab must not accidentally switch channels.
    app.press_key("alt+left").unwrap();
    app.press_key("mod+left").unwrap();
    app.press_key("shift+home").unwrap();
    assert!(app.shows("Beta panel active"));

    // Unmodified ArrowLeft on the focused tab switches back to Alpha.
    app.press_key("left").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
}

#[test]
fn tablist_unmount_clears_focus_state_and_does_not_hijack_arrows_after_returning() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    // Focus the tab bar via switching Beta -> Alpha, then enter nested detail (unmounting tablist).
    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    app.press("role:button[Open alpha detail]").unwrap();
    app.wait_for("text:Alpha nested detail body").unwrap();
    app.press("role:button[Leave alpha detail]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    // Tab bar is no longer focused after remounting, so pressing Right must not hijack navigation.
    app.press_key("right").unwrap();
    app.press_key("end").unwrap();
    assert!(app.shows("Alpha panel active"));
    assert!(!app.shows("Beta panel active"));
}

#[test]
fn legacy_channel_route_restores_exact_target_subchannel() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Restore legacy beta route]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
}

#[test]
fn single_channel_hides_tablist_and_hot_disabling_active_channel_falls_back() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    // Start with 2 channels, switch to Beta, then hot-disable Beta while active.
    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
    assert!(!app.shows("α-icon"));

    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();

    app.press("role:button[Disable beta channel]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
    // Single remaining channel renders directly without a dead tab switcher.
    assert!(
        app.wait_for_within(
            "role:tab[Channel Alpha Channel]",
            std::time::Duration::from_millis(100),
        )
        .is_err()
    );
    assert!(app.shows("Alpha Channel"));
    assert!(app.shows("α-icon"));
}

#[test]
fn settings_search_jumps_into_channels_hub_subchannel_and_reveals_anchor() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.type_text("text:Search settings…", "Beta pairings")
        .unwrap();
    app.wait_for("text:Beta Channel › Beta pairings").unwrap();
    app.press("text:Beta Channel › Beta pairings").unwrap();

    app.wait_for("text:Beta panel active").unwrap();
    app.wait_for("text:state:unmounts=1;revealed=1").unwrap();
}

#[test]
fn channels_empty_state_navigates_to_plugins() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Disable all channels]").unwrap();
    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:No channels enabled").unwrap();

    app.press("role:button[Open Plugins]").unwrap();
    app.wait_for("text:Plugins catalog body").unwrap();
}

#[test]
fn legacy_channel_route_prefers_builtin_channels_hub_over_third_party_id_collision() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Enable third-party channels collision]")
        .unwrap();
    app.press("role:button[Restore legacy beta route]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    assert!(!app.shows("Third-party channels body"));
}

#[test]
fn active_subchannel_persists_across_sidebar_switch_and_hot_reload() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();

    // Switching to another sidebar section and returning must preserve the active sub-channel.
    app.press("role:button[Settings section Plugins]").unwrap();
    app.wait_for("text:Plugins catalog body").unwrap();
    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();

    // Simulating a hot reload (snapshot restore + runtime.ready() false -> true) preserves Beta.
    app.press("role:button[Simulate hot reload]").unwrap();
    app.wait_for("role:button[Complete reload]").unwrap();
    app.wait_for("text:reveal:alpha=0;suppressed=0;late=0;gen=1")
        .unwrap();
    app.press("role:button[Complete reload]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
}

#[test]
fn deferred_and_same_channel_reveal_target_remap_suppress_and_clear_pending() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    // Cross-page jump to a channel without attach() (Beta) -> reveals once, then same-channel jump
    // -> reveals again without leaving a lingering pendingInnerReveal for later attach().
    app.type_text("text:Search settings…", "Beta pairings")
        .unwrap();
    app.wait_for("text:Beta Channel › Beta pairings").unwrap();
    app.press("text:Beta Channel › Beta pairings").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    app.wait_for("text:state:unmounts=1;revealed=1").unwrap();

    app.type_text("text:Search settings…", "Beta pairings")
        .unwrap();
    app.wait_for("text:Beta Channel › Beta pairings").unwrap();
    app.press("text:Beta Channel › Beta pairings").unwrap();
    app.wait_for("text:state:unmounts=1;revealed=2").unwrap();

    app.press("role:button[Attach beta late]").unwrap();
    app.wait_for("text:reveal:alpha=0;suppressed=0;late=0;gen=0")
        .unwrap();

    // Cross-channel jump (Beta -> Alpha) through remapping revealTarget('alpha-alias' -> 'alpha-accounts').
    app.type_text("text:Search settings…", "Alpha alias")
        .unwrap();
    app.wait_for("text:Alpha Channel › Alpha alias").unwrap();
    app.press("text:Alpha Channel › Alpha alias").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
    app.wait_for("text:reveal:alpha=1;suppressed=0;late=0;gen=0")
        .unwrap();

    // Cross-channel jump (Beta -> Alpha) through suppressing revealTarget('alpha-suppressed' -> null).
    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    app.type_text("text:Search settings…", "Alpha suppressed")
        .unwrap();
    app.wait_for("text:Alpha Channel › Alpha suppressed")
        .unwrap();
    app.press("text:Alpha Channel › Alpha suppressed").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();
    assert!(
        app.wait_for_within(
            "text:reveal:alpha=1;suppressed=1;late=0;gen=0",
            std::time::Duration::from_millis(120),
        )
        .is_err()
    );
    assert!(app.shows("reveal:alpha=1;suppressed=0;late=0;gen=0"));

    // Same-channel parity on Alpha: alias remaps to alpha-accounts, suppressed stays suppressed.
    app.type_text("text:Search settings…", "Alpha alias")
        .unwrap();
    app.wait_for("text:Alpha Channel › Alpha alias").unwrap();
    app.press("text:Alpha Channel › Alpha alias").unwrap();
    app.wait_for("text:reveal:alpha=2;suppressed=0;late=0;gen=0")
        .unwrap();

    app.type_text("text:Search settings…", "Alpha suppressed")
        .unwrap();
    app.wait_for("text:Alpha Channel › Alpha suppressed")
        .unwrap();
    app.press("text:Alpha Channel › Alpha suppressed").unwrap();
    assert!(
        app.wait_for_within(
            "text:reveal:alpha=2;suppressed=1;late=0;gen=0",
            std::time::Duration::from_millis(120),
        )
        .is_err()
    );
    assert!(app.shows("reveal:alpha=2;suppressed=0;late=0;gen=0"));
}

#[test]
fn tablist_uses_roving_tabindex_single_tab_stop() {
    let mut app = channels_hub_app();
    app.wait_for("text:General body").unwrap();

    app.press("role:button[Settings section Channels]").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    // Focus the tablist on Beta, then move back to Alpha via ArrowLeft.
    app.press("role:tab[Channel Beta Channel]").unwrap();
    app.wait_for("text:Beta panel active").unwrap();
    app.press_key("left").unwrap();
    app.wait_for("text:Alpha panel active").unwrap();

    // Pressing Tab once exits the tablist (skipping inactive Beta), so ArrowRight does not switch.
    app.press_key("tab").unwrap();
    app.press_key("right").unwrap();
    assert!(app.shows("Alpha panel active"));
    assert!(!app.shows("Beta panel active"));
}
