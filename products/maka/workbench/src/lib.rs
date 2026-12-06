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

//! The shared NSH bootstrap and native Host bindings used by each shell.
//! The deployment selects its root UI from ordinary installed packages.

mod attachment_paths;
pub mod bindings;
mod clipboard;
mod composer_input;
pub mod desktop_permissions;
pub mod host;
mod live_image;
mod locales;
pub mod reload;

use nsh_engine::{Bundle, Capabilities, EngineConfig, Limits, Policy};
use tokio::sync::watch;

/// Whether the terminal or window the workbench shows in is in the
/// foreground; the shell puts it in the engine context. Without one the
/// workbench counts as in the background.
#[derive(Clone)]
pub struct Foreground(pub watch::Receiver<bool>);

/// Reads and previews interface scale from the shell's pixel renderer.
/// The shell puts it in the engine context.
pub struct UiScale {
    pub preview: Box<dyn Fn(f32) -> Result<(), String> + Send + Sync>,
    pub current: Box<dyn Fn() -> Result<f32, String> + Send + Sync>,
}

pub const MERMAID_CHUNK_ID: &str = "maka-mermaid.js";

fn bundle_source(frame: &[u8]) -> String {
    String::from_utf8(zstd::decode_all(frame).expect("bundled UI frame"))
        .expect("bundled UI source")
}

pub fn mermaid_chunk_source() -> String {
    bundle_source(include_bytes!(concat!(env!("OUT_DIR"), "/mermaid.js.zst")))
}

/// The common loader for trusted UI packages, without a product root or assets.
pub fn bootstrap_bundle() -> Bundle {
    let mut capabilities = Capabilities::all();
    capabilities.host = vec!["*".into()];
    Bundle::source(bundle_source(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/bootstrap.js.zst"
    ))))
    .with_policy(Policy {
        declared: Some(capabilities),
        ..Policy::development()
    })
}

/// The dedicated, trusted system-permission surface; it observes original interactions.
fn system_permission_bundle() -> Bundle {
    let mut capabilities = Capabilities::all();
    capabilities.host = vec![
        "computerPermissions.close".into(),
        "permissionGuide.reveal".into(),
        "appearance.textSize".into(),
        "appearance.fontWeight".into(),
    ];
    Bundle::source(bundle_source(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/computer-permission-setup.js.zst"
    ))))
    .with_policy(Policy {
        declared: Some(capabilities),
        ..Policy::development()
    })
}

/// Runs the UI bootstrap with the admitted Host bindings on `runtime`.
/// The backend sets the viewport and environment it presents in.
pub fn configuration(
    registry: nsh_core::element::Registry,
    runtime: tokio::runtime::Handle,
) -> EngineConfig {
    EngineConfig {
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits: Limits::standalone(),
        ui_sets: vec![nsh_base::registry(), registry],
        network: Some(nsh_engine::net::network()),
        runtime: Some(runtime),
        ..EngineConfig::new(bootstrap_bundle())
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::{
        Points, Size,
        element::Instance,
        platform::{Environment, Os},
        prelude::px,
    };

    #[nsh_core::element::class]
    struct CompletionHost;

    #[nsh_core::element::class]
    impl CompletionHost {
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

        pub fn list_roots(&self) -> Vec<crate::bindings::RootInfo> {
            vec![]
        }

        pub fn dictation_storage_prefix(&self) -> String {
            "test:".into()
        }
    }

    #[test]
    fn permission_guide_may_reveal_its_application() {
        let access = super::system_permission_bundle().policy.access();
        assert!(nsh_core::host_channel::check_call(&access, "permissionGuide.reveal").is_ok());
        assert!(nsh_core::host_channel::check_call(&access, "appearance.fontWeight").is_ok());
        assert!(nsh_core::host_channel::check_call(&access, "workspace.chooseFolder").is_err());
    }

    fn fixture(entry: &str) -> nsh_testing::Headless {
        headless_fixture(
            &format!("tests/fixtures/{entry}"),
            Size::new(px(480.0), px(200.0)),
        )
    }

    #[test]
    fn restored_remote_session_survives_the_local_recent_workspace() {
        let mut app = headless_fixture(
            "tests/fixtures/restored-remote-session.tsx",
            Size::new(px(1050.0), px(650.0)),
        );
        app.wait_for("text:The computer is unavailable.").unwrap();
        assert!(!app.shows("text:Recent local workspace"));
        app.press("role:button[This computer]").unwrap();
        app.wait_for("text:Recent local workspace").unwrap();
        assert!(!app.shows("text:The computer is unavailable."));
    }

    #[test]
    fn discovery_panel_approves_scope_controls_runs_and_rejects_stale_edits() {
        let mut app = headless_fixture(
            "tests/fixtures/discovery.tsx",
            Size::new(px(1100.0), px(900.0)),
        );
        app.wait_for("text:Earlier discovery").unwrap();
        app.wait_for("text:Please stop this recommendation.")
            .unwrap();
        app.wait_for("role:button[View investigation]").unwrap();
        app.press("role:button[View investigation] >> nth=0")
            .unwrap();
        app.wait_for("text:Opened original-worker").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("text:/sample-command-code/").unwrap();
        app.wait_for("text:/isolated.sample/").unwrap();
        app.wait_for("label:File reading: On").unwrap();
        assert!(!app.screen().matches("label:Terminal tools: On").unwrap());
        app.press("role:button[Standard Session tools]").unwrap();
        app.wait_for("label:Install and manage plugins: Off")
            .unwrap();
        app.press("label:Extensions and other tools: On").unwrap();
        app.press("label:Terminal tools: On").unwrap();
        app.press("label:Conversations and memory: On").unwrap();
        app.wait_for("text:/Read and its aliases can also open existing references/")
            .unwrap();
        app.press("label:File reading: On").unwrap();
        app.wait_for("label:File reading: Off").unwrap();
        assert!(
            !app.screen()
                .matches("text:/Read and its aliases can also open existing references/")
                .unwrap()
        );
        app.press("label:File reading: Off").unwrap();
        app.press("role:button[Show selected tools]").unwrap();
        app.wait_for("text:DiscoveryComplete · Read · WebFetch · Write")
            .unwrap();
        app.press("role:button[Approve and enable]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.wait_for("text:/Next check.*15:59:58/").unwrap();
        app.wait_for("text:/Last check.*15:49:27/").unwrap();
        app.press("role:button[Pause]").unwrap();
        app.wait_for("role:button[Resume]").unwrap();
        app.press("role:button[Resume]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.press_key("mod+shift+r").unwrap();
        app.wait_for("text:Needs renewed approval").unwrap();
        app.press("role:button[Review permissions]").unwrap();
        app.wait_for("label:Terminal tools: Off").unwrap();
        app.press("role:button[Approve and resume]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.wait_for("role:button[Edit plan]").unwrap();
        app.press("role:button[Edit plan]").unwrap();
        app.press("role:button[Read-only tools]").unwrap();
        app.wait_for("label:File reading: On").unwrap();
        app.press("role:button[Standard Session tools]").unwrap();
        app.wait_for("text:3 of 7 groups selected").unwrap();
        app.type_text(
            "label:Investigation direction (optional)",
            "Review the release",
        )
        .unwrap();
        app.clear("label:Interval (minutes)").unwrap();
        app.wait_for("text:Enter a positive whole number of minutes.")
            .unwrap();
        app.type_text("label:Interval (minutes)", "45").unwrap();
        app.press("role:combobox[Check schedule]").unwrap();
        app.press("role:option[Fixed interval]").unwrap();
        app.press("role:combobox[Investigation model]").unwrap();
        app.press("role:option[Replacement model]").unwrap();
        app.wait_for("text:3 of 7 groups selected").unwrap();
        app.wait_for("role:button[Approve and save]").unwrap();
        app.press("role:button[Approve and save]").unwrap();
        app.wait_for("role:button[Close]").unwrap();
        app.press("role:button[Close]").unwrap();
        app.wait_for("text:Action update fixed 2700 replacement Review the release DiscoveryComplete · Read · WebFetch · Write").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("role:button[Edit plan]").unwrap();
        app.press("role:button[Edit plan]").unwrap();
        app.wait_for("role:button[Approve and save]").unwrap();
        app.press_key("mod+u").unwrap();
        app.press("role:button[Approve and save]").unwrap();
        app.wait_for("text:/The plan changed/").unwrap();
        app.press("role:button[Cancel]").unwrap();
        app.wait_for("role:button[Close]").unwrap();
        app.press("role:button[Close]").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("role:button[Check now]").unwrap();
        app.press("role:button[Check now]").unwrap();
        app.wait_for("text:Investigating").unwrap();
        app.wait_for("text:/Next check.*Scheduled when this check ends/")
            .unwrap();
        app.press("role:button[View investigation] >> nth=0")
            .unwrap();
        app.press("role:button[Close]").unwrap();
        app.wait_for("text:Opened original-worker").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("text:Investigating").unwrap();
        app.press_key("mod+shift+f").unwrap();
        app.wait_for("text:/Could not load the discovery plan/")
            .unwrap();
        app.press_key("mod+shift+e").unwrap();
        app.wait_for("text:Completed").unwrap();
        app.press("role:button[Delete]").unwrap();
        app.wait_for("text:Delete this plan?").unwrap();
        app.press("role:button[Delete] >> nth=1").unwrap();
        app.wait_for("role:button[Approve and enable]").unwrap();
    }

    #[test]
    fn discovery_draft_preserves_group_choices_when_switching_tool_presets() {
        let mut app = headless_fixture(
            "tests/fixtures/discovery.tsx",
            Size::new(px(1100.0), px(900.0)),
        );
        app.wait_for("role:button[Proactive discovery]").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.press("label:Conversations and memory: On").unwrap();
        app.press("role:button[Standard Session tools]").unwrap();
        app.wait_for("label:Terminal tools: On").unwrap();
        app.press("label:File reading: On").unwrap();
        app.press("role:button[Read-only tools]").unwrap();
        app.press("role:button[Approve and enable]").unwrap();

        app.wait_for("role:button[Edit plan]").unwrap();
        app.press("role:button[Edit plan]").unwrap();
        app.press("role:button[Show selected tools]").unwrap();
        app.wait_for("text:/^DiscoveryComplete$/").unwrap();

        app.press("role:button[Standard Session tools]").unwrap();
        app.wait_for("label:Extensions and other tools: Off")
            .unwrap();
        app.press("label:Extensions and other tools: Off").unwrap();
        app.press("label:Install and manage plugins: Off").unwrap();
        app.press("role:button[Approve and save]").unwrap();
        app.wait_for("role:button[Edit plan]").unwrap();
        app.press("role:button[Edit plan]").unwrap();
        app.wait_for("label:Install and manage plugins: On")
            .unwrap();
        app.press("role:button[Show selected tools]").unwrap();
        app.wait_for("text:DiscoveryComplete · PluginConfigure · mcp__sample__lookup")
            .unwrap();

        app.press("role:button[Cancel]").unwrap();
        app.wait_for("role:button[New plan]").unwrap();
        app.press("role:button[New plan]").unwrap();
        app.wait_for("text:2 of 2 groups selected").unwrap();
    }

    #[test]
    fn discovery_panel_keeps_lone_background_followups_manageable_and_offers_a_replacement_model() {
        let mut app = headless_fixture(
            "tests/fixtures/discovery.tsx",
            Size::new(px(1100.0), px(900.0)),
        );
        app.wait_for("role:button[Proactive discovery]").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("role:button[Approve and enable]").unwrap();
        app.press("role:button[Approve and enable]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.press_key("mod+shift+b").unwrap();
        app.press("role:button[Close]").unwrap();
        app.wait_for("role:button[Proactive discovery]").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("role:button[View background follow-ups]")
            .unwrap();
        assert!(
            !app.screen()
                .matches("role:button[Approve and enable]")
                .unwrap()
        );
        app.press("role:button[View background follow-ups]")
            .unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.press("role:button[Hide background follow-ups]")
            .unwrap();
        app.wait_for("role:button[View background follow-ups]")
            .unwrap();
        app.press("role:button[View background follow-ups]")
            .unwrap();
        app.press("role:button[Pause]").unwrap();
        app.wait_for("role:button[Resume]").unwrap();
        app.press_key("mod+shift+m").unwrap();
        app.press("role:button[Resume]").unwrap();
        app.wait_for("role:combobox[Investigation model]").unwrap();
        app.press("role:combobox[Investigation model]").unwrap();
        app.press("role:option[Replacement model]").unwrap();
        app.wait_for("label:File reading: Partially enabled (1/2)")
            .unwrap();
        app.press("role:button[Approve and resume]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.press("role:button[Close]").unwrap();
        app.wait_for("text:Action approved replacement DiscoveryComplete · DiscoveryMemory · Read")
            .unwrap();

        // A previously revoked preset can lack both an active grant and a saved selection.
        app.press_key("mod+shift+b").unwrap();
        app.press_key("mod+shift+r").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.press("role:button[View background follow-ups]")
            .unwrap();
        app.wait_for("role:button[Review permissions]").unwrap();
        app.press("role:button[Review permissions]").unwrap();
        app.wait_for("text:Submit investigation results only")
            .unwrap();
        app.press("role:button[Standard Session tools]").unwrap();
        app.wait_for("label:File reading: Off").unwrap();
        app.press("label:File reading: Off").unwrap();
        app.press("role:button[Approve and resume]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();
        app.press("role:button[Close]").unwrap();
        app.wait_for("text:Action approved replacement DiscoveryComplete · NewReader · Read")
            .unwrap();
    }

    #[test]
    fn discovery_panel_reports_tool_and_authorization_save_rejections() {
        let mut app = headless_fixture(
            "tests/fixtures/discovery.tsx",
            Size::new(px(1100.0), px(900.0)),
        );
        app.wait_for("role:button[Proactive discovery]").unwrap();
        app.press("role:button[Proactive discovery]").unwrap();
        app.wait_for("role:button[Approve and enable]").unwrap();

        app.press_key("mod+shift+t").unwrap();
        app.press("role:button[Approve and enable]").unwrap();
        app.wait_for(
            "text:Available tools changed. Review the updated selection and confirm again.",
        )
        .unwrap();
        app.wait_for("label:File reading: Off").unwrap();

        app.press_key("mod+shift+g").unwrap();
        app.press("role:button[Approve and enable]").unwrap();
        app.wait_for(
            "text:The workspace or model changed. Review the displayed settings and confirm again.",
        )
        .unwrap();
        app.wait_for("text:/isolated.updated/").unwrap();

        app.press("role:button[Approve and enable]").unwrap();
        app.wait_for("role:button[Pause]").unwrap();

        app.press("role:button[Edit plan]").unwrap();
        app.wait_for("role:button[Approve and save]").unwrap();
        app.press_key("mod+shift+p").unwrap();
        app.press("role:button[Approve and save]").unwrap();
        app.wait_for("text:/Fixture preview failed/").unwrap();
        assert!(
            !app.screen()
                .matches("text:/The workspace or model changed/")
                .unwrap()
        );
    }

    #[test]
    fn fullscreen_composer_removes_and_sends_quotes_without_typed_text() {
        let mut app = fixture("stage-quotes.tsx");
        app.wait_for("text:First selected passage").unwrap();
        app.press("role:button[Remove quote] >> nth=0").unwrap();
        assert!(!app.screen().matches("text:First selected passage").unwrap());
        app.wait_for("text:Second selected passage").unwrap();
        app.press("role:button[Send message]").unwrap();
        app.wait_for("text:Sent Second selected passage").unwrap();
        assert!(!app.screen().matches("role:button[Remove quote]").unwrap());
    }

    #[test]
    fn fullscreen_composer_annotates_quote_inline_and_sends_without_typed_text() {
        let mut app = fixture("stage-quotes.tsx");
        app.wait_for("text:First selected passage").unwrap();
        app.press("role:button[Comment] >> nth=0").unwrap();
        app.wait_for("label:Comment on quote").unwrap();
        app.type_text("label:Comment on quote", "Tighten this invariant")
            .unwrap();
        app.press("role:button[Send message]").unwrap();
        app.wait_for(
            "text:Sent First selected passage [Tighten this invariant], Second selected passage",
        )
        .unwrap();
        assert!(!app.screen().matches("role:button[Remove quote]").unwrap());
    }

    #[test]
    fn fullscreen_composer_reverts_rejected_quote_note_and_gates_ask_beside() {
        let mut app = fixture("stage-quotes.tsx");
        app.wait_for("text:First selected passage").unwrap();
        // Without a fork anchor, Ask beside stays hidden; once an anchor exists, it appears.
        assert!(!app.screen().matches("role:button[Ask beside]").unwrap());
        app.press("role:button[Toggle ask beside]").unwrap();
        app.wait_for("role:button[Ask beside]").unwrap();

        // Rejected note edits (e.g. restore union cap) revert the focused input immediately.
        app.press("role:button[Toggle reject notes]").unwrap();
        app.press("role:button[Comment] >> nth=0").unwrap();
        app.wait_for("label:Comment on quote").unwrap();
        app.type_text("label:Comment on quote", "Rejected text")
            .unwrap();
        assert_eq!(
            app.screen().input_text("label:Comment on quote").unwrap(),
            Some("")
        );
    }

    #[test]
    fn turn_usage_shows_coverage_for_each_partially_reported_field() {
        let mut app = headless_fixture(
            "tests/fixtures/turn-usage.tsx",
            Size::new(px(600.0), px(480.0)),
        );
        let input = "role:button[Input tokens: 1.2k (2/3 requests) · Show exact token count]";
        app.wait_for(input).unwrap();
        app.press(input).unwrap();
        app.wait_for("text:1,220 (2/3 requests)").unwrap();
        app.wait_for("text:250").unwrap();
        app.wait_for("text:0 (1/3 requests)").unwrap();
        app.wait_for("text:$0.006000 (2/3 requests)").unwrap();
        app.wait_for("text:Unavailable >> nth=1").unwrap();
    }

    #[test]
    fn request_metrics_toggle_token_counts_independently() {
        let mut app = headless_fixture(
            "tests/fixtures/request-metrics.tsx",
            Size::new(px(460.0), px(420.0)),
        );
        app.wait_for("text:1h 43m 4s").unwrap();
        app.wait_for("text:325 ms").unwrap();
        app.wait_for("text:984").unwrap();
        app.wait_for("role:button[Context window (tokens): 4m · Show exact token count]")
            .unwrap();

        app.press("role:button[Estimated input tokens: 3.1k · Show exact token count]")
            .unwrap();
        app.wait_for("role:button[Estimated input tokens: 3,125 · Show compact token count]")
            .unwrap();
        assert!(app.shows("4m"));
        app.press("role:button[Context window (tokens): 4m · Show exact token count]")
            .unwrap();
        app.wait_for("text:4,000,000").unwrap();
        app.press("role:button[Estimated input tokens: 3,125 · Show compact token count]")
            .unwrap();
        app.wait_for("role:button[Estimated input tokens: 3.1k · Show exact token count]")
            .unwrap();
        assert!(app.shows("4,000,000"));
    }

    fn headless_fixture_with_locales(
        entry: &str,
        viewport: Size<Points>,
        idiom: nsh_core::platform::Idiom,
        locales: Option<Vec<String>>,
    ) -> nsh_testing::Headless {
        let mut registry = crate::bindings::ui_registry();
        registry.value("host", || Instance::new(CompletionHost));
        let sets = vec![nsh_base::registry(), registry];
        let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry: std::path::Path::new(entry).canonicalize().unwrap(),
            minify: false,
            split: false,
            ui_sets: sets
                .iter()
                .flat_map(nsh_core::element::Registry::sets)
                .map(Into::into)
                .collect(),
            asset_root_from: Some(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."),
            ),
            locales,
            ..Default::default()
        })
        .unwrap();
        nsh_testing::Headless::start(nsh_engine::EngineConfig {
            viewport,
            environment: Environment {
                os: Os::MacOs,
                idiom,
                ..Environment::default()
            },
            ui_sets: sets,
            ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
        })
        .unwrap()
    }

    fn headless_fixture_in(
        entry: &str,
        viewport: Size<Points>,
        idiom: nsh_core::platform::Idiom,
    ) -> nsh_testing::Headless {
        headless_fixture_with_locales(entry, viewport, idiom, None)
    }

    fn headless_fixture(entry: &str, viewport: Size<Points>) -> nsh_testing::Headless {
        headless_fixture_in(entry, viewport, Environment::default().idiom)
    }

    #[test]
    fn current_file_reveals_only_local_targets_and_keeps_the_preview_on_failure() {
        let mut app = headless_fixture_in(
            "tests/fixtures/current-file-reveal.tsx",
            Size::new(px(620.0), px(460.0)),
            nsh_core::platform::Idiom::Desktop,
        );
        let button = "role:button[Reveal in Finder]";
        app.wait_for("text:/Binary file/").unwrap();
        assert_eq!(app.screen().count(button).unwrap(), 1);
        app.press(button).unwrap();
        app.wait_for("text:original:YS53YXY=").unwrap();
        app.wait_for("text:This directory cannot be previewed.")
            .unwrap();
        assert_eq!(app.screen().count(button).unwrap(), 1);
        app.press(button).unwrap();
        app.wait_for("text:This file no longer exists.").unwrap();
        for (kind, count) in [
            ("image", 1),
            ("changed", 1),
            ("loading", 0),
            ("error", 0),
            ("absent", 0),
            ("unsupported", 0),
        ] {
            app.press("id:next").unwrap();
            app.wait_for(&format!("text:state:{kind}")).unwrap();
            assert_eq!(app.screen().count(button).unwrap(), count, "{kind}");
        }
        app.press("id:code").unwrap();
        app.wait_for("role:button[Find in file]").unwrap();
        assert_eq!(app.screen().count(button).unwrap(), 1);
        app.press("id:remote").unwrap();
        app.wait_for("role:button[Find in file]").unwrap();
        assert_eq!(app.screen().count(button).unwrap(), 0);
    }

    #[test]
    fn permission_settings_show_only_local_actions_for_a_remote_host() {
        let mut app = headless_fixture(
            "tests/fixtures/permission-settings.tsx",
            Size::new(px(760.0), px(1200.0)),
        );
        app.wait_for("text:Connected to a remote device.").unwrap();
        app.wait_for("text:Maka Dev").unwrap();
        app.wait_for("text:/Maka Dev[.]app$/").unwrap();
        assert_eq!(
            app.screen().count("role:button[Show in Finder]").unwrap(),
            1
        );
        app.wait_for("role:button[Allow · Microphone]").unwrap();
        app.wait_for("text:Remote Host").unwrap();
        app.wait_for("text:Allowed").unwrap();
        let screen = app.screen();
        let bounds = |selector| screen.layout(selector).unwrap().unwrap().bounds;
        let allow = bounds("role:button[Allow · Microphone]");
        let allowed = bounds("text:Allowed");
        let microphone_settings = bounds("role:button[Open Microphone settings…]");
        let accessibility_settings = bounds("role:button[Open Accessibility settings…]");
        assert!((allow.right().0 - allowed.right().0).abs() <= 1.0);
        assert!((allow.center().y.0 - microphone_settings.center().y.0).abs() <= 1.0);
        assert!((allowed.center().y.0 - accessibility_settings.center().y.0).abs() <= 1.0);
        assert!((0.0..=8.0).contains(&(microphone_settings.origin.x.0 - allow.right().0)));
        assert_eq!(
            microphone_settings.origin.x,
            accessibility_settings.origin.x
        );

        assert_eq!(app.screen().count("text:Not enabled yet").unwrap(), 1);
        app.wait_for("text:Restart Remote Host on the remote device, then check again.")
            .unwrap();
        app.press("role:button[Check again]").unwrap();
        app.wait_for("text:Restart Remote Host on the remote device, then check again.")
            .unwrap();
        assert_eq!(
            app.screen().count("text:Check in System Settings").unwrap(),
            0
        );
        assert_eq!(
            app.screen()
                .count("role:button[Open Accessibility settings…]")
                .unwrap(),
            1
        );
        app.press("role:button[Allow · Microphone]").unwrap();
        app.wait_for("text:Denied").unwrap();
        assert_eq!(
            app.screen()
                .count("role:button[Allow · Microphone]")
                .unwrap(),
            0
        );
        app.press("role:button[Open Screen & System Audio Recording settings…]")
            .unwrap();
        app.wait_for("role:button[Restart Maka Dev]").unwrap();
        app.press("role:button[Restart Maka Dev]").unwrap();
        app.wait_for(
            "text:Maka could not restart. Finish any pending quit or update, then try again.",
        )
        .unwrap();
        app.press("role:button[Open Full disk access settings…]")
            .unwrap();
        app.wait_for("text:Open System Settings → Privacy & Security → Full disk access.")
            .unwrap();
    }

    #[test]
    fn stopping_an_agent_terminal_requires_confirmation() {
        let mut app = fixture("terminal-sidebar.tsx");
        app.set_viewport(Size::new(px(480.0), px(420.0))).unwrap();
        app.wait_for("role:button[View terminal]").unwrap();
        app.press("role:button[View terminal]").unwrap();
        app.wait_for("label:Back to Agent terminals").unwrap();
        app.press("label:Back to Agent terminals").unwrap();
        app.wait_for("label:Open terminal cargo test").unwrap();
        app.press("label:Open terminal cargo test").unwrap();

        app.wait_for("label:Stop terminal process").unwrap();
        app.press("label:Stop terminal process").unwrap();
        app.wait_for("text:Stop this agent command?").unwrap();
        app.press("role:button[Cancel]").unwrap();
        app.wait_for("text:/running.*Read only/").unwrap();
        app.press("label:Stop terminal process").unwrap();
        app.press("label:Confirm stop terminal process").unwrap();
        app.wait_for("text:/cancelled.*Read only/").unwrap();
    }

    #[test]
    fn terminal_sidebar_restores_the_personal_shell_and_opens_the_exact_agent_resource() {
        let mut app = fixture("terminal-sidebar.tsx");
        app.set_viewport(Size::new(px(480.0), px(420.0))).unwrap();
        app.wait_for("role:button[View terminal]").unwrap();
        app.press("role:button[View terminal]").unwrap();
        app.wait_for("text:cargo fmt").unwrap();
        app.wait_for("text:/completed.*Read only/").unwrap();
        assert!(
            !app.screen()
                .matches("label:Terminal keyboard input")
                .unwrap()
        );

        app.press("label:Show conversation terminals").unwrap();
        app.wait_for("text:/maka/").unwrap();
        assert!(!app.screen().matches("text:cargo test").unwrap());
        app.press("label:New terminal").unwrap();
        app.wait_for("text:Shell 1").unwrap();
        app.wait_for("label:Terminal keyboard input").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:1: Enter reached shell-1").unwrap();
        app.press_key("ctrl+c").unwrap();
        app.wait_for("text:Interrupt reached shell-1").unwrap();
        app.paste(
            "label:Terminal keyboard input",
            &nsh_core::PasteEvent::new("printf demo"),
        )
        .unwrap();
        app.wait_for("text:Pasted into shell-1: printf demo")
            .unwrap();

        app.press("label:New terminal").unwrap();
        app.wait_for("text:Shell 2").unwrap();
        app.press("text:Shell 1").unwrap();
        app.press("role:button[Agent terminals]").unwrap();
        app.wait_for("text:cargo test").unwrap();
        assert!(!app.screen().matches("text:cargo fmt").unwrap());
        app.press_key("ctrl+c").unwrap();
        app.wait_for("text:Workbench interrupt").unwrap();
        app.press("role:button[Finished commands]").unwrap();
        app.wait_for("text:cargo fmt").unwrap();
        app.press("label:Open terminal cargo fmt").unwrap();
        app.wait_for("text:/completed.*Read only/").unwrap();
        assert!(
            !app.screen()
                .matches("label:Terminal keyboard input")
                .unwrap()
        );
        app.press("label:Show conversation terminals").unwrap();
        app.wait_for("label:Terminal keyboard input").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:2: Enter reached shell-1").unwrap();
    }

    #[test]
    fn original_tool_arguments_show_freeform_script_and_reject_another_tool() {
        let mut app = fixture("tool-source.tsx");
        app.wait_for(r"text:/const word = '雪'; text\(word\);/")
            .unwrap();
        app.wait_for("text:The original tool source could not be verified.")
            .unwrap();
    }

    #[test]
    fn turn_image_gallery_retries_empty_reads_and_adds_live_screenshots() {
        use nsh_core::{EventKind, EventPayload, ViewKind, prelude::DevicePixels};
        let mut app = fixture("tool-image-gallery.tsx");
        let all = "label:Show all 5 images";
        app.wait_for(all).unwrap();
        app.press(all).unwrap();
        assert!(
            !app.screen()
                .matches("label:Full screen image viewer")
                .unwrap()
        );
        app.press(all).unwrap();
        app.wait_for("text:1 / 7 · Loading image…").unwrap();
        app.fail_images("asset:/*").unwrap();
        app.wait_for("text:/failed to load asset:/").unwrap();
        app.wait_for("text:1 / 7").unwrap();
        app.press("label:Close full screen image").unwrap();
        app.press("label:New screenshot").unwrap();
        app.wait_for("text:+4").unwrap();
        // Headless renders the image views but has no native decoder.
        for image in app
            .screen()
            .layout_nodes()
            .iter()
            .filter(|node| node.kind == ViewKind::Image)
        {
            app.engine().control().dispatch_event(
                image.id,
                EventKind::Load,
                EventPayload::Image(Size::new(DevicePixels(16), DevicePixels(16))),
            );
        }
        app.settle();
        app.press("label:Open image preview >> nth=3").unwrap();
        app.wait_for("text:/8 / 8/").unwrap();
    }

    #[test]
    fn imported_turn_opens_its_loaded_images() {
        let mut app = fixture("tool-image-gallery.tsx");
        let all = "label:Show all 9 images";
        app.wait_for(all).unwrap();
        app.press(all).unwrap();
        app.wait_for("text:/1 / 9/").unwrap();
    }

    #[test]
    fn tool_cards_show_inputs_before_outputs_and_fold_long_scripts() {
        let mut app = headless_fixture_with_locales(
            "tests/fixtures/tool-card-order.tsx",
            Size::new(px(900.0), px(1400.0)),
            Environment::default().idiom,
            Some(vec!["en".into(), "de".into()]),
        );
        app.wait_for("text:/const line1 = 1;/").unwrap();
        app.wait_for(r#"text:/"kind":"changed"/"#).unwrap();
        app.wait_for("label:Show 4 more lines").unwrap();
        app.wait_for("label:Copy Script").unwrap();
        app.wait_for("label:Copy Output").unwrap();
        app.wait_for("text:Recorded edit · 1,234 replacements · Recorded line 1234")
            .unwrap();
        app.wait_for("text:/read arguments timed out/").unwrap();

        let texts = app.screen().texts();
        let pos = |needle: &str| {
            texts
                .iter()
                .position(|item| item.contains(needle))
                .unwrap_or_else(|| panic!("expected {needle:?} in {texts:?}"))
        };
        assert!(
            pos("const line1 = 1;") < pos(r#""kind":"changed""#),
            "script should appear before output: {texts:?}"
        );
        assert!(
            pos("arguments") < pos("Recorded edit · 1,234 replacements · Recorded line 1234"),
            "edit diff should appear before recorded receipt: {texts:?}"
        );
        assert!(
            !texts.iter().any(|item| item.contains("const line10 = 10;")),
            "long script should collapse past 6 lines initially: {texts:?}"
        );
        assert!(
            texts.contains(&"src/ToolCard.tsx")
                && texts.contains(&"Read lines 1234–1235 / 12,345")
                && texts.contains(&"1234\n1235")
                && !texts.contains(&"File"),
            "read card should merge path into header instead of rendering a trailing File section: {texts:?}"
        );
        assert!(
            texts.contains(&"Lines 1234–1235"),
            "review note should keep line numbers ungrouped: {texts:?}"
        );
        assert!(
            texts.contains(&"read-result-fetches:1"),
            "read result should load once: {texts:?}"
        );

        app.press("label:Copy Script").unwrap();
        app.wait_for("text:Copied").unwrap();
        assert!(
            app.screen()
                .clipboard()
                .is_some_and(|copied| copied.contains("const line10 = 10;")),
            "copying a folded script should still copy all lines"
        );

        app.press("label:Show 4 more lines").unwrap();
        app.wait_for("text:/const line10 = 10;/").unwrap();
        app.wait_for("label:Show fewer lines").unwrap();

        app.press("label:Toggle read original").unwrap();
        app.wait_for("text:Original arguments").unwrap();
        let raw_texts = app.screen().texts();
        let raw_pos = |needle: &str| {
            raw_texts
                .iter()
                .position(|item| item.contains(needle))
                .unwrap_or_else(|| panic!("expected {needle:?} in {raw_texts:?}"))
        };
        assert!(raw_pos("Original arguments") < raw_pos("Original result"));
        assert!(raw_texts.contains(&"read-result-fetches:1"));

        app.press("label:Switch to German").unwrap();
        app.wait_for(
            "text:Aufgezeichnete Bearbeitung · 1.234 Ersetzungen · Aufgezeichnete Zeile 1234",
        )
        .unwrap();
    }

    #[test]
    fn terminal_tool_cards_preserve_untruncated_long_lines() {
        let mut app = headless_fixture_in(
            "tests/fixtures/tool-card-order.tsx",
            Size::new(px(900.0), px(1400.0)),
            nsh_core::platform::Idiom::Terminal,
        );
        app.wait_for("text:/TAIL/").unwrap();
        let texts = app.screen().texts();
        assert!(
            !texts.iter().any(|item| item.contains("more characters")),
            "terminal mode must not apply desktop CoreText 720-column truncation: {texts:?}"
        );
    }

    #[test]
    fn steering_warning_follows_the_original_queued_message() {
        let mut app = fixture("messages-dock.tsx");
        let steer = "label:Steer queued message 1 now";
        let warning = "text:This turn cannot accept this message right now. It remains queued.";
        app.wait_for(steer).unwrap();
        app.press(steer).unwrap();
        app.press("label:Release receipt").unwrap();
        app.wait_for(warning).unwrap();
        app.press("label:Deliver first").unwrap();
        app.wait_for("text:second").unwrap();
        assert!(!app.screen().matches(warning).unwrap());

        app.press(steer).unwrap();
        app.press("label:Deliver first").unwrap();
        app.press("label:Release receipt").unwrap();
        app.wait_for("text:Empty dock").unwrap();
        assert!(!app.screen().matches(warning).unwrap());
    }

    #[test]
    fn inline_dictation_cancels_or_inserts_at_the_original_caret() {
        let mut app = fixture("inline-dictation.tsx");
        app.wait_for("label:Microphone").unwrap();
        let bounds = |app: &nsh_testing::Headless, selector: &str| {
            let screen = app.screen();
            let id = screen.id(selector).unwrap();
            screen
                .layout_nodes()
                .into_iter()
                .find(|n| n.id == id)
                .unwrap()
                .bounds
        };
        let plus = bounds(&app, "label:Add to message").center();
        app.press("label:Microphone").unwrap();
        app.wait_for("text:Recording").unwrap();
        app.press("label:Cancel dictation").unwrap();
        app.wait_for("text:周五开会").unwrap();
        app.press("label:Microphone").unwrap();
        app.wait_for("label:Finish and transcribe").unwrap();
        assert_eq!(bounds(&app, "id:recording-dot").center(), plus);
        let cancel = bounds(&app, "label:Cancel dictation").origin;
        let status = bounds(&app, "text:Recording").origin;
        app.press("label:Finish and transcribe").unwrap();
        app.wait_for("text:Transcribing…").unwrap();
        assert_eq!(bounds(&app, "label:Transcribing…").center(), plus);
        assert_eq!(bounds(&app, "label:Cancel dictation").origin, cancel);
        assert_eq!(bounds(&app, "text:Transcribing…").origin, status);
        app.press("label:Release transcription").unwrap();
        app.wait_for("text:Transcription failed").unwrap();
        app.wait_for("text:Offline").unwrap();
        assert!(app.screen().enabled("label:Add to message").unwrap());
        assert!(app.screen().enabled("label:Microphone").unwrap());
        app.press("label:Retry transcription").unwrap();
        app.wait_for("text:周五下午开会").unwrap();
        app.wait_for("text:Unsent").unwrap();
        app.press("label:Arm failure").unwrap();
        app.press("label:Microphone").unwrap();
        app.wait_for("label:Finish and transcribe").unwrap();
        app.press("label:Finish and transcribe").unwrap();
        app.wait_for("text:Temporary outage").unwrap();
        // Starting a fresh recording directly from retry cancels the failed state.
        app.press("label:Microphone").unwrap();
        app.wait_for("label:Transcribe and send").unwrap();
        app.press("label:Transcribe and send").unwrap();
        app.wait_for("text:Sent: 周五下午下午开会").unwrap();
        app.wait_for("label:Microphone").unwrap();
    }

    #[test]
    fn general_settings_dictation_microphone_search_and_reveal_routing() {
        #[nsh_core::element::class]
        struct DictationSettingsHost;
        #[nsh_core::element::class]
        impl DictationSettingsHost {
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

            pub fn list_roots(&self) -> Vec<crate::bindings::RootInfo> {
                vec![]
            }

            pub fn dictation_storage_prefix(&self) -> String {
                "test-general-dictation:".into()
            }

            pub fn dictation_microphones(&self) -> Vec<serde_json::Value> {
                vec![serde_json::json!({
                    "id": "usb-studio-mic",
                    "name": "Studio USB Mic",
                })]
            }

            pub fn legacy_dictation_key(&self) -> bool {
                false
            }

            pub fn query(
                &self,
                _domain: String,
                _name: String,
                _args: serde_json::Value,
            ) -> Vec<serde_json::Value> {
                Vec::new()
            }
        }

        let start = |os: nsh_core::platform::Os, idiom: nsh_core::platform::Idiom| {
            let mut registry = crate::bindings::ui_registry();
            registry.value("host", || {
                nsh_core::element::Instance::new(DictationSettingsHost)
            });
            let sets = vec![nsh_base::registry(), registry];
            let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
                entry: std::path::Path::new("tests/fixtures/general-dictation-settings.tsx")
                    .canonicalize()
                    .unwrap(),
                minify: false,
                split: false,
                ui_sets: sets
                    .iter()
                    .flat_map(nsh_core::element::Registry::sets)
                    .map(Into::into)
                    .collect(),
                asset_root_from: Some(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."),
                ),
                ..Default::default()
            })
            .unwrap();
            let config = nsh_engine::EngineConfig {
                viewport: Size::new(px(900.0), px(700.0)),
                environment: Environment {
                    os,
                    idiom,
                    ..Environment::default()
                },
                ui_sets: sets,
                ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
            };
            nsh_testing::Headless::start(config).unwrap()
        };

        use nsh_core::platform::{Idiom, Os};
        for os in [Os::MacOs, Os::Windows] {
            let mut desktop = start(os, Idiom::Desktop);
            desktop.wait_for("text:search-has-microphone:true").unwrap();
            let keywords = desktop
                .screen()
                .texts()
                .into_iter()
                .find(|text| text.starts_with("search-mic-keywords:"))
                .unwrap_or_default()
                .to_string();
            assert!(
                keywords.contains("Microphone"),
                "missing English keyword: {keywords}"
            );
            assert!(
                keywords.contains("麦克风"),
                "missing Chinese keyword: {keywords}"
            );
            desktop.wait_for("text:Dictation").unwrap();
            // Search for "麦克风" in the real Settings search bar and confirm it routes via
            // revealTarget('microphone') directly into Settings > General > Dictation.
            desktop
                .type_text("label:Search settings", "麦克风")
                .unwrap();
            desktop.press_key("enter").unwrap();
            desktop.wait_for("text:Enable dictation").unwrap();
            desktop.wait_for("text:Microphone").unwrap();
            desktop.wait_for("text:Follow system input").unwrap();
        }
        for (os, idiom) in [
            (Os::MacOs, Idiom::Terminal),
            (Os::Windows, Idiom::Terminal),
            (Os::Linux, Idiom::Desktop),
        ] {
            let mut app = start(os, idiom);
            app.wait_for("text:search-has-microphone:false").unwrap();
        }
    }

    #[test]
    fn recycled_completion_cells_refresh_labels_and_press_actions() {
        let mut app = fixture("composer-completion.tsx");
        app.wait_for("role:button[skill-00]").unwrap();
        app.scroll("label:Skills", px(900.0)).unwrap();
        app.wait_for("text:/Description of skill-15/").unwrap();
        app.press("role:button[skill-15]").unwrap();
        app.wait_for("text:/1:skill:skill-15/").unwrap();

        app.press("id:refresh").unwrap();
        app.press("role:button[skill-15]").unwrap();
        app.wait_for("text:/2:skill:skill-15/").unwrap();
    }

    #[test]
    fn pending_composer_selects_slash_skills_with_enter_and_tab() {
        let mut app = fixture("composer-completion.tsx");
        app.wait_for("text:Open new chat").unwrap();
        app.press("id:pending").unwrap();
        app.wait_for("label:New chat").unwrap();
        app.type_text("label:New chat", "/skill-1").unwrap();
        app.wait_for("role:button[skill-11]").unwrap();
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for(r#"text:Draft "/skill:skill-11 ""#).unwrap();
        app.wait_for(r#"text:Submitted """#).unwrap();

        app.press_key("mod+a").unwrap();
        app.type_text("label:New chat", "/skill-15").unwrap();
        app.wait_for("role:button[skill-15]").unwrap();
        app.press_key("tab").unwrap();
        app.wait_for(r#"text:Draft "/skill:skill-15 ""#).unwrap();
        app.press_key("enter").unwrap();
        app.wait_for(r#"text:Submitted "/skill:skill-15 ""#)
            .unwrap();
    }

    #[test]
    fn skills_edit_as_units_and_sent_messages_preserve_copy_and_shortcuts() {
        let mut registry = crate::bindings::ui_registry();
        registry.value("host", || Instance::new(CompletionHost));
        let sets = vec![nsh_base::registry(), registry];
        let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry: std::path::Path::new("tests/fixtures/skill-input.tsx")
                .canonicalize()
                .unwrap(),
            minify: false,
            split: false,
            ui_sets: sets
                .iter()
                .flat_map(nsh_core::element::Registry::sets)
                .map(Into::into)
                .collect(),
            asset_root_from: Some(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."),
            ),
            ..Default::default()
        })
        .unwrap();
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(640.0), px(480.0)),
            environment: Environment {
                os: Os::MacOs,
                ..Environment::default()
            },
            ui_sets: sets,
            ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
        })
        .unwrap();
        app.wait_for("text:Ready").unwrap();
        app.type_text("label:Draft", "").unwrap();
        for key in ["left", "left", "left", "shift+right", "mod+c"] {
            app.press_key(key).unwrap();
        }
        assert_eq!(app.screen().clipboard(), Some("/skill:review"));
        app.press_key("backspace").unwrap();
        app.wait_for(r#"text:Draft "前😀  后""#).unwrap();
        app.press_key("mod+z").unwrap();
        app.wait_for(r#"text:Draft "前😀 /skill:review 后""#)
            .unwrap();
        app.press_key("mod+a").unwrap();
        let mut paste = nsh_core::PasteEvent::new("a\nb");
        paste.html = "<pre>a\nb</pre>".into();
        app.paste("label:Draft", &paste).unwrap();
        app.wait_for(r#"text:Draft "a\nb""#).unwrap();
        let input = app
            .screen()
            .commands()
            .iter()
            .rev()
            .find_map(|(id, command)| matches!(command, nsh_core::Command::Focus).then_some(*id))
            .unwrap();
        let compose = |app: &mut nsh_testing::Headless, active| {
            app.engine().control().dispatch_event(
                input,
                nsh_core::EventKind::CompositionChange,
                nsh_core::EventPayload::Map(vec![
                    ("composing", nsh_core::PayloadValue::Bool(active)),
                    ("text", nsh_core::PayloadValue::Str(String::new())),
                ]),
            );
            app.wait_for(if active {
                "text:Composing"
            } else {
                "text:Idle"
            })
            .unwrap();
        };
        compose(&mut app, true);
        app.press_key("left").unwrap();
        app.wait_for("text:IME key released").unwrap();
        app.press("label:Reset").unwrap();
        app.wait_for(r#"text:Draft """#).unwrap();
        compose(&mut app, false);
        app.press_key("mod+z").unwrap();
        assert!(app.shows("Draft \"\""));
        app.press_key("mod+i").unwrap();
        app.wait_for(r#"text:Draft "/skill:fix ""#).unwrap();
        app.press_key("enter").unwrap();
        app.wait_for(r#"text:Submitted "/skill:fix ""#).unwrap();
        app.press_key("mod+a").unwrap();
        app.paste("label:Draft", &nsh_core::PasteEvent::new("ab"))
            .unwrap();
        compose(&mut app, true);
        app.press("label:Reset").unwrap();
        app.wait_for(r#"text:Draft """#).unwrap();
        app.engine().control().dispatch_event(
            input,
            nsh_core::EventKind::ChangeText,
            nsh_core::EventPayload::Text {
                text: "文".into(),
                count: 0,
            },
        );
        compose(&mut app, false);
        app.wait_for(r#"text:Draft "ab文""#).unwrap();
        assert!(app.type_text("label:前😀 /skill:review 后", "x").is_err());
        app.press("text:/前😀/").unwrap();
        app.press_key("mod+a").unwrap();
        app.press_key("mod+c").unwrap();
        assert_eq!(app.screen().clipboard(), Some("前😀 /skill:review 后"));
        app.press_key("mod+n").unwrap();
        app.wait_for("text:Shortcut received").unwrap();
    }

    mod computer_stage {
        use super::*;
        use nsh_core::JsonValue;
        use serde_json::json;

        fn start() -> nsh_testing::Headless {
            start_with_reduce_motion(true)
        }

        fn start_with_reduce_motion(reduce_motion: bool) -> nsh_testing::Headless {
            start_with_clock(reduce_motion, nsh_core::time::Clock::default())
        }

        fn start_with_clock(
            reduce_motion: bool,
            clock: nsh_core::time::Clock,
        ) -> nsh_testing::Headless {
            let mut registry = crate::bindings::ui_registry();
            registry.value("host", || Instance::new(CompletionHost));
            let sets = vec![nsh_base::registry(), registry];
            let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
                entry: std::path::Path::new("tests/fixtures/computer-stage.tsx")
                    .canonicalize()
                    .unwrap(),
                minify: false,
                split: false,
                ui_sets: sets.iter().map(Into::into).collect(),
                ..Default::default()
            })
            .unwrap();
            let mut capabilities = nsh_engine::Capabilities::all();
            capabilities.host = vec!["*".into()];
            let bundle = nsh_engine::Bundle::source(bundle.code).with_policy(nsh_engine::Policy {
                declared: Some(capabilities),
                ..nsh_engine::Policy::development()
            });
            let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
                viewport: Size::new(px(900.0), px(720.0)),
                environment: Environment {
                    os: Os::MacOs,
                    reduce_motion,
                    ..Environment::default()
                },
                ui_sets: sets,
                clock,
                ..nsh_engine::EngineConfig::new(bundle)
            })
            .unwrap();
            app.wait_for("text:Slots none").unwrap();
            streams(&mut app, 1, 0);
            app
        }

        fn send(app: &mut nsh_testing::Headless, command: JsonValue) {
            app.send_host_event("computer", command).unwrap();
        }

        fn stage(
            app: &mut nsh_testing::Headless,
            session: &str,
            binding: &str,
            revision: u64,
            ids: &[&str],
            active: Option<&str>,
            target_revision: u64,
        ) {
            let targets: Vec<_> = ids.iter().map(|id| json!({
                "id": id, "title": format!("Target {id}"), "kind": "browser", "revision": target_revision,
            })).collect();
            send(
                app,
                json!({"kind":"stage", "value": {
                    "sessionId": session, "bindingId": binding, "revision": revision,
                    "targets": targets, "activeTargetId": active,
                }}),
            );
        }

        fn streams(app: &mut nsh_testing::Headless, control: usize, frames: usize) {
            app.wait_for(&format!(
                "text:/^Streams {control}.{frames} closed [0-9]+$/"
            ))
            .unwrap();
        }

        fn pixels(app: &mut nsh_testing::Headless, value: &str) {
            app.wait_for(&format!("text:Pixels {value}")).unwrap();
        }

        fn notice(app: &mut nsh_testing::Headless, sequence: &[u64]) {
            send(
                app,
                json!({"kind":"notice", "targetId":"a", "sequences": sequence}),
            );
        }

        fn resolve(
            app: &mut nsh_testing::Headless,
            index: usize,
            sequence: u64,
            revision: u64,
            marker: &str,
        ) {
            send(
                app,
                json!({"kind":"resolve", "index":index, "sequence":sequence, "revision":revision, "marker":marker}),
            );
        }

        fn decode(app: &mut nsh_testing::Headless, id: &str, value: bool) {
            send(app, json!({"kind":"decode", "targetId":id, "value":value}));
        }

        fn load(app: &mut nsh_testing::Headless, id: &str, index: usize, width: u32, height: u32) {
            send(
                app,
                json!({"kind":"notice", "targetId":id, "sequences":[1]}),
            );
            app.wait_for(&format!("text:/^Reads {} maxBusy /", index + 1))
                .unwrap();
            send(
                app,
                json!({"kind":"resolve", "index":index, "sequence":1, "revision":1,
                "marker":format!("image-{id}"), "width":width, "height":height}),
            );
            app.wait_for(&format!("text:/^Pixels .*{id}:image-{id}/"))
                .unwrap();
        }

        #[test]
        fn a_presentation_action_reads_new_window_geometry_before_the_settle_deadline() {
            use nsh_core::{
                Bounds, EventKind, EventPayload,
                desktop::{WindowMode, WindowPlacement, WindowState},
                geometry::{point, size},
            };
            let mut app = start_with_clock(
                true,
                nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH),
            );
            let button = app.screen().id("label:Read native placement").unwrap();
            for x in [10., 350.] {
                let bounds = Bounds::new(point(px(x as f32), px(20.)), size(px(900.), px(720.)));
                let mut state =
                    WindowState::new(bounds, WindowPlacement::new(WindowMode::Normal, bounds));
                let mut native = nsh_core::desktop::NativeDesktopBounds::default();
                native.x = (x as f32).into();
                native.y = 20_f32.into();
                native.width = 900_f32.into();
                native.height = 720_f32.into();
                state.native_content_bounds = Some(native);
                let main = app
                    .screen()
                    .commands()
                    .iter()
                    .rev()
                    .find_map(|(id, command)| match command {
                        nsh_core::Command::Desktop(cmd) => match cmd.as_ref() {
                            nsh_core::desktop::DesktopCommand::OpenWindow(open)
                                if open.options.id == "main" =>
                            {
                                Some(*id)
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .expect("implicit main window should be open");
                let control = app.engine().control();
                control.dispatch_event(
                    main,
                    EventKind::Window,
                    EventPayload::Window(Box::new(nsh_core::desktop::WindowEvent::State(
                        Box::new(state),
                    ))),
                );
                control.dispatch_event(button, EventKind::Press, EventPayload::None);
                app.wait_for(&format!("text:Placement {x}")).unwrap();
            }
        }

        #[test]
        fn stage_rear_selects_and_front_presents_current_target_without_changing_pin() {
            let mut app = start();
            stage(
                &mut app,
                "session-1",
                "binding",
                1,
                &["a", "b"],
                Some("a"),
                1,
            );
            streams(&mut app, 1, 1);
            for (index, id) in ["a", "b"].into_iter().enumerate() {
                load(&mut app, id, index, 1200, 800);
                decode(&mut app, id, true);
            }
            app.hover("label:Target a").unwrap();
            app.press("label:Pin target").unwrap();
            app.press("label:Target b").unwrap();
            app.wait_for("text:Selected b pinned true").unwrap();
            app.wait_for("text:Frame b presented true image-b").unwrap();
            app.wait_for("text:Presented none").unwrap();
            streams(&mut app, 1, 1);
            app.press("label:Target b").unwrap();
            app.wait_for("text:Presented none").unwrap();
            app.wait_for("text:Fault none").unwrap();
            load(&mut app, "b", 2, 1200, 800);
            decode(&mut app, "b", true);
            app.press("label:Target b").unwrap();
            app.wait_for("text:Presented b@1:binding:feed-2").unwrap();
            app.wait_for("text:Selected b pinned true").unwrap();
            send(
                &mut app,
                json!({"kind":"notice", "targetId":"b", "sequences":[2]}),
            );
            send(
                &mut app,
                json!({"kind":"resolve", "index":3, "sequence":2, "revision":1,
                "marker":"updated-b", "width":1200, "height":800}),
            );
            app.wait_for("text:Frame b presented true updated-b")
                .unwrap();
            app.wait_for("text:Selected b pinned true").unwrap();
            app.wait_for("text:Lifetimes a:1/0,b:1/0").unwrap();
            app.press("label:Target b").unwrap();
            app.wait_for("text:Presented b@1:binding:feed-2,b@1:binding:feed-2")
                .unwrap();
            app.wait_for("text:Selected b pinned true").unwrap();
            streams(&mut app, 1, 1);
            app.wait_for("text:Reads 4 maxBusy 1 after 0,0,0,1")
                .unwrap();
            app.wait_for("text:Fault none").unwrap();
        }

        #[test]
        fn stage_presentations_require_fresh_frames_after_target_binding_source_and_visibility_boundaries()
         {
            for boundary in ["removal", "revision", "binding", "source", "visibility"] {
                let mut app = start();
                stage(&mut app, "session-1", "binding", 1, &["a"], Some("a"), 1);
                streams(&mut app, 1, 1);
                load(&mut app, "a", 0, 800, 1200);
                decode(&mut app, "a", true);
                app.wait_for("text:Frame a presented true image-a").unwrap();
                app.press("label:Target a").unwrap();
                app.wait_for("text:Presented a@1:binding:feed-1").unwrap();
                match boundary {
                    "removal" => stage(&mut app, "session-1", "binding", 2, &[], None, 1),
                    "revision" => stage(&mut app, "session-1", "binding", 2, &["a"], Some("a"), 2),
                    "binding" => stage(
                        &mut app,
                        "session-1",
                        "new-binding",
                        1,
                        &["a"],
                        Some("a"),
                        1,
                    ),
                    "source" => send(&mut app, json!({"kind":"source", "sessionId":"session-2"})),
                    "visibility" => send(&mut app, json!({"kind":"visible", "value":false})),
                    _ => unreachable!(),
                }
                pixels(&mut app, "none");
                assert!(
                    app.press("label:Target a").is_err(),
                    "{boundary} exposed a retired target action"
                );
                app.wait_for("text:Presented a@1:binding:feed-1").unwrap();
                if boundary == "removal" {
                    stage(&mut app, "session-1", "binding", 3, &["a"], Some("a"), 1);
                    load(&mut app, "a", 1, 800, 1200);
                    decode(&mut app, "a", true);
                    app.wait_for("text:Frame a presented true image-a").unwrap();
                    app.wait_for("text:Presented a@1:binding:feed-1").unwrap();
                    app.press("label:Target a").unwrap();
                    app.wait_for("text:Presented a@1:binding:feed-1,a@1:binding:feed-2")
                        .unwrap();
                }
            }
        }

        #[test]
        fn stage_blurs_decoded_frames_on_entrance_and_clears_the_filter() {
            use nsh_core::transition::{Live, restyle};
            use std::sync::{Arc, Mutex};
            let radius = |style: &nsh_core::ViewStyle| {
                style
                    .effects
                    .as_ref()
                    .map_or(0., |effects| nsh_core::blur_radius(&effects.filters).0)
            };
            for cached_ready in [false, true] {
                let mut app = start_with_reduce_motion(false);
                send(
                    &mut app,
                    json!({"kind":"cached-ready", "value":cached_ready}),
                );
                let samples = Arc::new(Mutex::new(Vec::new()));
                let observed = samples.clone();
                app.observe(move |_, batch| {
                    for item in &batch.items {
                        if let nsh_core::MountItem::ViewStyle { id, style } = item {
                            observed.lock().unwrap().push((*id, style.clone()));
                        }
                    }
                });
                stage(&mut app, "session-1", "binding", 1, &["a"], Some("a"), 1);
                streams(&mut app, 1, 1);
                load(&mut app, "a", 0, 800, 600);
                decode(&mut app, "a", true);
                app.next_frame(std::time::Duration::from_secs(1)).unwrap();
                let samples = samples.lock().unwrap();
                let (card, initial) = samples
                    .iter()
                    .find(|(_, style)| radius(style) == 18.)
                    .expect("entrance starts blurred");
                let mut target = samples
                    .iter()
                    .rev()
                    .find(|(id, style)| id == card && radius(style) == 0.)
                    .expect("ready screenshot clears the same layer")
                    .1
                    .clone();
                // Native backends receive styles, then sample this transition themselves.
                let mut live = Live::default();
                live.restyle(restyle(initial, &mut target, false).expect("entrance must animate"));
                let mut frame = nsh_core::Bounds::default();
                live.step(0., &mut frame, &mut target);
                live.step(140., &mut frame, &mut target);
                assert!(radius(&target) > 0. && radius(&target) < 18.);
                assert!(live.step(280., &mut frame, &mut target).finished);
                assert_eq!(radius(&target), 0.);
            }
        }

        #[test]
        fn stage_auto_shows_stable_targets_and_user_pin_follow_hide_do_not_send_input() {
            let mut app = start();
            assert!(!app.shows("Computer"));
            stage(&mut app, "session-1", "binding", 1, &["a"], Some("a"), 1);
            app.wait_for("text:Slots a").unwrap();
            app.wait_for("text:Selected a pinned false").unwrap();
            streams(&mut app, 1, 1);
            load(&mut app, "a", 0, 800, 600);
            assert!(!app.shows("Frame a presented true image-a"));
            decode(&mut app, "a", true);
            app.wait_for("text:Frame a presented true image-a").unwrap();

            stage(
                &mut app,
                "session-1",
                "binding",
                2,
                &["c", "a", "b", "d", "e", "f"],
                Some("a"),
                1,
            );
            app.wait_for("text:Slots a,c,b,d,e").unwrap();
            assert!(!app.shows("Target f"));
            // Adding targets must retain the existing authorized front while they decode.
            pixels(&mut app, "a:image-a");
            app.wait_for("text:Frame a presented true image-a").unwrap();
            for (index, id) in ["c", "b", "d", "e"].into_iter().enumerate() {
                load(&mut app, id, index + 1, 800, 600);
                decode(&mut app, id, true);
            }
            app.hover("label:Target a").unwrap();
            app.press("label:Pin target").unwrap();
            stage(
                &mut app,
                "session-1",
                "binding",
                3,
                &["e", "d", "c", "b", "a", "f"],
                Some("b"),
                1,
            );
            app.wait_for("text:Slots a,c,b,d,e").unwrap();
            app.wait_for("text:Selected a pinned true").unwrap();
            app.wait_for("text:Lifetimes a:1/0,c:1/0,b:1/0,d:1/0,e:1/0")
                .unwrap();
            app.press("label:Target c").unwrap();
            app.wait_for("text:Selected c pinned true").unwrap();
            app.press("label:Follow agent").unwrap();
            app.wait_for("text:Selected b pinned false").unwrap();
            stage(
                &mut app,
                "session-1",
                "binding",
                4,
                &["f", "e", "d", "c", "b", "a"],
                Some("f"),
                1,
            );
            app.wait_for("text:Slots a,c,b,d,f").unwrap();
            app.wait_for("text:Selected f pinned false").unwrap();
            load(&mut app, "f", 5, 800, 600);
            decode(&mut app, "f", true);
            app.wait_for("text:Frame f presented true image-f").unwrap();
            notice(&mut app, &[2]);
            app.hover("label:Target f").unwrap();
            app.press("label:Hide live view").unwrap();
            streams(&mut app, 1, 0);
            pixels(&mut app, "none");
            assert!(!app.shows("Frame f presented true image-f"));
            resolve(&mut app, 6, 2, 1, "late-hidden");
            pixels(&mut app, "none");
            app.press("label:Show live view").unwrap();
            streams(&mut app, 1, 1);
            app.wait_for("text:Fault none").unwrap();
        }

        #[test]
        fn stage_latest_frames_are_bounded_and_revocation_source_visibility_and_owner_fence_late_work()
         {
            let mut app = start();
            stage(
                &mut app,
                "session-1",
                "binding",
                1,
                &["a", "b"],
                Some("a"),
                1,
            );
            streams(&mut app, 1, 1);
            notice(&mut app, &[1]);
            app.wait_for("text:Reads 1 maxBusy 1 after 0").unwrap();
            notice(&mut app, &[2, 3, 9]);
            app.wait_for("text:Reads 1 maxBusy 1 after 0").unwrap();
            resolve(&mut app, 0, 1, 1, "first");
            app.wait_for("text:Reads 2 maxBusy 1 after 0,1").unwrap();
            pixels(&mut app, "a:first");
            resolve(&mut app, 1, 9, 1, "latest");
            pixels(&mut app, "a:latest");
            app.wait_for("text:Reads 2 maxBusy 1 after 0,1").unwrap();

            // Selection is priority, not a new pixel owner: do not flash white.
            send(&mut app, json!({"kind":"select", "targetId":"b"}));
            app.wait_for("text:Selected b pinned false").unwrap();
            pixels(&mut app, "a:latest");
            notice(&mut app, &[1]); // Pending read from the now-revoked feed.
            app.wait_for("text:Reads 3 maxBusy 1 after 0,1,0").unwrap();
            // R1: same control revision and binding, but an empty revocation snapshot.
            stage(&mut app, "session-1", "binding", 1, &[], None, 1);
            app.wait_for("text:Slots none").unwrap();
            pixels(&mut app, "none");
            streams(&mut app, 1, 0);
            resolve(&mut app, 2, 1, 1, "revoked");
            pixels(&mut app, "none");

            stage(&mut app, "session-1", "binding", 2, &["a"], Some("a"), 1);
            streams(&mut app, 1, 1);
            notice(&mut app, &[1]);
            resolve(&mut app, 3, 1, 1, "origin-one");
            pixels(&mut app, "a:origin-one");
            notice(&mut app, &[2]);
            stage(&mut app, "session-1", "binding", 3, &["a"], Some("a"), 2);
            pixels(&mut app, "none");
            resolve(&mut app, 4, 2, 1, "late-origin-one");
            pixels(&mut app, "none");
            // Even a response on the new feed cannot display the old origin.
            notice(&mut app, &[1]);
            resolve(&mut app, 5, 1, 1, "wrong-origin");
            pixels(&mut app, "none");
            notice(&mut app, &[2]);
            resolve(&mut app, 6, 2, 2, "origin-two");
            pixels(&mut app, "a:origin-two");

            notice(&mut app, &[3]);
            send(&mut app, json!({"kind":"source", "sessionId":"session-1"}));
            app.wait_for("text:Slots none").unwrap();
            pixels(&mut app, "none");
            streams(&mut app, 1, 0);
            resolve(&mut app, 7, 3, 2, "old-host");
            pixels(&mut app, "none");
            stage(
                &mut app,
                "session-1",
                "new-binding",
                1,
                &["a"],
                Some("a"),
                1,
            );
            notice(&mut app, &[1]);
            send(&mut app, json!({"kind":"source", "sessionId":"session-2"}));
            resolve(&mut app, 8, 1, 1, "old-session");
            pixels(&mut app, "none");
            stage(&mut app, "session-2", "binding-2", 1, &["a"], Some("a"), 1);
            notice(&mut app, &[1]);
            send(&mut app, json!({"kind":"visible", "value":false}));
            streams(&mut app, 0, 0);
            pixels(&mut app, "none");
            resolve(&mut app, 9, 1, 1, "hidden");
            pixels(&mut app, "none");

            // Subscription admission can complete after hiding; it must be closed too.
            send(&mut app, json!({"kind":"visible", "value":true}));
            streams(&mut app, 1, 0);
            send(&mut app, json!({"kind":"hold", "method":"watchFrames"}));
            stage(&mut app, "session-2", "binding-2", 1, &["a"], Some("a"), 1);
            send(&mut app, json!({"kind":"visible", "value":false}));
            send(&mut app, json!({"kind":"release"}));
            streams(&mut app, 0, 0);
            send(&mut app, json!({"kind":"hold", "method":"watchStage"}));
            send(&mut app, json!({"kind":"visible", "value":true}));
            send(&mut app, json!({"kind":"source", "sessionId":"session-3"}));
            send(&mut app, json!({"kind":"release"}));
            streams(&mut app, 1, 0);

            stage(&mut app, "session-3", "binding-3", 1, &["a"], Some("a"), 1);
            notice(&mut app, &[1]);
            send(&mut app, json!({"kind":"mounted", "value":false}));
            streams(&mut app, 0, 0);
            app.wait_for("text:Unmounted").unwrap();
            resolve(&mut app, 10, 1, 1, "unmounted");
            send(&mut app, json!({"kind":"mounted", "value":true}));
            streams(&mut app, 1, 0);
            pixels(&mut app, "none");
            app.wait_for("text:Fault none").unwrap();
        }

        #[test]
        fn stage_requires_decode_but_pending_targets_do_not_block_healthy_frames() {
            let mut app = start();
            stage(
                &mut app,
                "session-1",
                "binding",
                1,
                &["a", "b", "c", "d", "e"],
                Some("a"),
                1,
            );
            streams(&mut app, 1, 1);
            for (index, id) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
                load(&mut app, id, index, 800, 600);
            }
            assert!(!app.shows("Frame a presented true image-a"));
            decode(&mut app, "a", true);
            app.wait_for("text:Frame a presented true image-a").unwrap();
            for id in ["b", "c", "d", "e"] {
                assert!(!app.shows(&format!("Frame {id} presented true image-{id}")));
                decode(&mut app, id, true);
                app.wait_for(&format!("text:Frame {id} presented false image-{id}"))
                    .unwrap();
            }
        }

        #[test]
        fn stage_selection_waits_for_decode_and_metadata_does_not_dispose_authorized_frames() {
            let mut app = start();
            stage(&mut app, "session-1", "binding", 1, &["a"], Some("a"), 1);
            streams(&mut app, 1, 1);
            load(&mut app, "a", 0, 800, 600);
            decode(&mut app, "a", true);
            app.wait_for("text:Frame a presented true image-a").unwrap();
            stage(
                &mut app,
                "session-1",
                "binding",
                2,
                &["a", "b"],
                Some("b"),
                1,
            );
            app.wait_for("text:Selected b pinned false").unwrap();
            pixels(&mut app, "a:image-a");
            app.wait_for("text:Frame a presented true image-a").unwrap();
            load(&mut app, "b", 1, 800, 600);
            app.wait_for("text:Frame a presented true image-a").unwrap();
            assert!(!app.shows("Frame b presented true image-b"));
            decode(&mut app, "b", true);
            app.wait_for("text:Frame b presented true image-b").unwrap();
            stage(
                &mut app,
                "session-1",
                "binding",
                3,
                &["b", "a"],
                Some("b"),
                1,
            );
            app.wait_for("text:Lifetimes a:1/0,b:1/0").unwrap();
            // A newer encoded frame must not blank the already-decoded authorized target.
            send(
                &mut app,
                json!({"kind":"notice", "targetId":"b", "sequences":[2]}),
            );
            resolve(&mut app, 2, 2, 1, "b-next");
            app.wait_for("text:Frame b presented true b-next").unwrap();
            stage(
                &mut app,
                "session-1",
                "binding",
                4,
                &["a", "b"],
                Some("b"),
                2,
            );
            pixels(&mut app, "none");
            assert!(!app.shows("Frame b presented true b-next"));
            app.wait_for("text:Lifetimes a:1/1,b:1/1").unwrap();
        }

        fn measured(app: &mut nsh_testing::Headless) -> Vec<(String, f64, f64, f64, f64)> {
            send(app, json!({"kind":"measure"}));
            app.wait_for("text:/^Bounds \\[/").unwrap();
            let text = app
                .screen()
                .texts()
                .into_iter()
                .find(|text| text.starts_with("Bounds ["))
                .unwrap();
            serde_json::from_str(text.strip_prefix("Bounds ").unwrap()).unwrap()
        }

        #[test]
        fn stage_tracks_the_session_content_corner_when_the_pane_moves_and_resizes() {
            for (source_width, source_height) in [(1200, 800), (800, 1200)] {
                for count in [1, 5] {
                    let mut app = start();
                    app.set_viewport(Size::new(px(1600.), px(1200.))).unwrap();
                    let ids = ["a", "b", "c", "d", "e"];
                    stage(
                        &mut app,
                        "session-1",
                        "binding",
                        1,
                        &ids[..count],
                        Some("a"),
                        1,
                    );
                    streams(&mut app, 1, 1);
                    for (index, id) in ids[..count].iter().enumerate() {
                        load(&mut app, id, index, source_width, source_height);
                        decode(&mut app, id, true);
                    }
                    if count == 5 {
                        app.hover("label:Target a").unwrap();
                        app.press("label:Pin target").unwrap();
                    }
                    for (left, top, width, height, long_edge) in [
                        (240., 120., 550., 500., 240.),
                        (100., 40., 780., 650., 327.6),
                        (80., 20., 1480., 1000., 480.),
                        (140., 80., 700., 420., 252.),
                        (240., 120., 550., 500., 240.),
                        (240., 120., 550., 280., if count == 5 { 136. } else { 192. }),
                    ] {
                        send(
                            &mut app,
                            json!({"kind":"pane", "left":left, "top":top, "width":width, "height":height}),
                        );
                        let cards = measured(&mut app);
                        assert_eq!(cards.len(), count);
                        let front = cards.iter().find(|card| card.0 == "a").unwrap();
                        assert!(
                            (front.1 + front.3 - (left + width - 24.)).abs() < 0.6,
                            "{front:?}"
                        );
                        assert!((front.2 - (top + 24.)).abs() < 0.6, "{front:?}");
                        assert!(
                            (front.3.max(front.4) - long_edge).abs() < 0.6,
                            "resize must change the card: {front:?}, expected {long_edge}"
                        );
                        for card in &cards {
                            assert!(
                                (card.3 / card.4 - source_width as f64 / source_height as f64)
                                    .abs()
                                    < 0.01
                            );
                            assert!(
                                card.1 >= left
                                    && card.2 >= top
                                    && card.1 + card.3 <= left + width
                                    && card.2 + card.4 <= top + height,
                                "card escaped its pane: {card:?}"
                            );
                        }
                        app.wait_for("text:Frame a presented true image-a").unwrap();
                        app.wait_for(&format!("text:Selected a pinned {}", count == 5))
                            .unwrap();
                        app.wait_for("text:Streams 1/1 closed 0").unwrap();
                        let lifetimes = ids[..count]
                            .iter()
                            .map(|id| format!("{id}:1/0"))
                            .collect::<Vec<_>>()
                            .join(",");
                        app.wait_for(&format!("text:Lifetimes {lifetimes}"))
                            .unwrap();
                    }
                    assert!(
                        !app.screen().commands().iter().any(|(_, command)| matches!(command, nsh_core::Command::Desktop(value) if matches!(value.as_ref(), nsh_core::desktop::DesktopCommand::OpenWindow(open) if open.options.id != "main")))
                    );
                }
            }
        }

        #[test]
        fn stage_docks_at_all_four_corners_and_keeps_the_chosen_corner_on_resize_hide_and_cancel() {
            use nsh_core::{EventKind, EventPayload, geometry::point};
            let mut app = start();
            stage(
                &mut app,
                "session-1",
                "binding",
                1,
                &["a", "b"],
                Some("a"),
                1,
            );
            streams(&mut app, 1, 1);
            load(&mut app, "a", 0, 1200, 800);
            decode(&mut app, "a", true);
            load(&mut app, "b", 1, 800, 1200);
            decode(&mut app, "b", true);
            app.hover("label:Target a").unwrap();
            app.press("label:Pin target").unwrap();
            let anchored =
                |app: &nsh_testing::Headless, left: bool, bottom: bool, width: f32, height: f32| {
                    let screen = app.screen();
                    let id = screen.id("label:Computer").unwrap();
                    let node = screen
                        .layout_nodes()
                        .into_iter()
                        .find(|node| node.id == id)
                        .unwrap();
                    let bounds = node.bounds;
                    let horizontal = if left {
                        bounds.origin.x.0 - 140.
                    } else {
                        140. + width - bounds.origin.x.0 - bounds.size.width.0
                    };
                    let vertical = if bottom {
                        80. + height - bounds.origin.y.0 - bounds.size.height.0
                    } else {
                        bounds.origin.y.0 - 80.
                    };
                    assert!(
                        (horizontal - 8.).abs() < 0.6 && (vertical - 8.).abs() < 0.6,
                        "corner did not stay anchored: {bounds:?}, left={left}, bottom={bottom}"
                    );
                };
            anchored(&app, false, false, 700., 600.);
            for (dx, dy, left, bottom) in [
                (-500., 0., true, false),
                (0., 450., true, true),
                (500., 0., false, true),
                (0., -450., false, false),
                (-500., 450., true, true),
            ] {
                app.drag_and_hold(
                    "label:Target b",
                    point(px(dx), px(dy)),
                    nsh_testing::DragOptions::default(),
                )
                .unwrap();
                app.drop_held().unwrap();
                anchored(&app, left, bottom, 700., 600.);
                app.wait_for("text:Selected a pinned true").unwrap();
                app.wait_for("text:Presented none").unwrap();
                let screen = app.screen();
                let nodes = screen.layout_nodes();
                let bounds = |label| {
                    let id = screen.id(label).unwrap();
                    nodes.iter().find(|node| node.id == id).unwrap().bounds
                };
                let card = bounds("label:Target a");
                for label in ["label:Unpin target", "label:Hide live view"] {
                    let control = bounds(label);
                    assert!(
                        control.origin.x.0 >= card.origin.x.0 - 0.6
                            && control.origin.y.0 >= card.origin.y.0 - 0.6
                            && control.origin.x.0 + control.size.width.0
                                <= card.origin.x.0 + card.size.width.0 + 0.6
                            && control.origin.y.0 + control.size.height.0
                                <= card.origin.y.0 + card.size.height.0 + 0.6,
                        "{label} escaped the front card after docking: {control:?} in {card:?}"
                    );
                }
            }
            send(
                &mut app,
                json!({"kind":"pane","left":140,"top":80,"width":600,"height":520}),
            );
            anchored(&app, true, true, 600., 520.);
            let node = app.screen().id("label:Computer").unwrap();
            app.engine().control().dispatch_event(
                node,
                EventKind::PanEnd,
                EventPayload::PanCancelled {
                    origin: point(px(0.), px(0.)),
                    translation: point(px(500.), px(-450.)),
                    velocity_x: 0.,
                    velocity_y: 0.,
                    value_x: None,
                    value_y: None,
                },
            );
            app.next_frame(std::time::Duration::from_millis(16))
                .unwrap();
            anchored(&app, true, true, 600., 520.);
            app.press("label:Hide live view").unwrap();
            app.press("label:Show live view").unwrap();
            streams(&mut app, 1, 1);
            load(&mut app, "a", 2, 1200, 800);
            decode(&mut app, "a", true);
            load(&mut app, "b", 3, 800, 1200);
            decode(&mut app, "b", true);
            anchored(&app, true, true, 600., 520.);
            app.wait_for("text:Selected a pinned true").unwrap();
            app.wait_for("text:Presented none").unwrap();
            app.wait_for("text:Fault none").unwrap();
        }

        #[test]
        fn stage_drag_holds_its_offset_until_release_then_returns_home_without_selecting() {
            use nsh_core::{MountItem, animation::Animator, geometry::point};
            use std::sync::{Arc, Mutex};
            for (reduced, pinned) in [(false, false), (true, false), (false, true)] {
                let mut app = start_with_clock(
                    reduced,
                    nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH),
                );
                send(&mut app, json!({"kind":"mounted", "value":false}));
                let samples = Arc::new(Mutex::new(Vec::<MountItem>::new()));
                let observed = samples.clone();
                app.observe(move |_, batch| {
                    observed.lock().unwrap().extend(batch.items.iter().cloned())
                });
                send(&mut app, json!({"kind":"mounted", "value":true}));
                stage(
                    &mut app,
                    "session-1",
                    "binding",
                    1,
                    &["a", "b"],
                    Some("a"),
                    1,
                );
                streams(&mut app, 1, 1);
                load(&mut app, "a", 0, 800, 600);
                decode(&mut app, "a", true);
                app.wait_for("text:Frame a presented true image-a").unwrap();
                load(&mut app, "b", 1, 800, 600);
                decode(&mut app, "b", true);
                app.wait_for("text:Frame b presented false image-b")
                    .unwrap();
                if pinned {
                    app.hover("label:Target a").unwrap();
                    app.press("label:Pin target").unwrap();
                }
                app.wait_for(&format!("text:Selected a pinned {pinned}"))
                    .unwrap();
                let node = app.screen().id("label:Computer").unwrap();
                let mut native = Animator::default();
                let mut consumed = 0;
                let apply = |native: &mut Animator, consumed: &mut usize| {
                    let items = samples.lock().unwrap();
                    for item in &items[*consumed..] {
                        native.apply(item);
                    }
                    *consumed = items.len();
                };
                apply(&mut native, &mut consumed);
                native.tick(0.);
                // The renderer drives the same native pan bindings as the headless pointer.
                native.pan_began(node);
                native.pan_moved(node, point(px(-120.), px(60.)));
                app.drag_and_hold(
                    "label:Target b",
                    point(px(-120.), px(60.)),
                    nsh_testing::DragOptions::default(),
                )
                .unwrap();
                apply(&mut native, &mut consumed);
                native.tick(1.);
                assert_eq!(native.pan_values(node), (Some(-120.), Some(60.)));
                app.run_for(std::time::Duration::from_millis(500)).unwrap();
                apply(&mut native, &mut consumed);
                native.tick(2.);
                assert_eq!(native.pan_values(node), (Some(-120.), Some(60.)));
                app.drop_held().unwrap();
                apply(&mut native, &mut consumed);
                native.tick(2.);
                if !reduced {
                    native.tick(2.1);
                    let (x, y) = native.pan_values(node);
                    assert!(x.unwrap() > -120. && x.unwrap() < 0.);
                    assert!(y.unwrap() > 0. && y.unwrap() < 60.);
                    native.tick(4.);
                }
                let (x, y) = native.pan_values(node);
                assert!(x.unwrap().abs() < 0.01 && y.unwrap().abs() < 0.01);
                app.wait_for(&format!("text:Selected a pinned {pinned}"))
                    .unwrap();
                app.press("label:Target b").unwrap();
                app.wait_for(&format!("text:Selected b pinned {pinned}"))
                    .unwrap();
                app.wait_for("text:Fault none").unwrap();
            }
        }

        #[test]
        fn stage_long_title_toolbar_stays_inside_the_front_card_when_hovered_and_pinned() {
            for (width, height) in [(1200, 800), (800, 1200)] {
                let mut app = start();
                app.set_viewport(Size::new(px(1600.), px(1200.))).unwrap();
                let ids = ["a", "b", "c", "d", "e"];
                let title = |id: &str| {
                    format!(
                        "http://127.0.0.1:51128/fixture#owned=stage-long-title-3adaef0fdfce4beeb2bce62e0d43801a&target={id}"
                    )
                };
                let targets: Vec<_> = ids
                    .iter()
                    .map(|id| {
                        json!({
                            "id": id, "title": title(id), "kind": "browser", "revision": 1,
                        })
                    })
                    .collect();
                send(
                    &mut app,
                    json!({"kind":"stage", "value": {
                        "sessionId":"session-1", "bindingId":"binding", "revision":1,
                        "targets":targets, "activeTargetId":"a",
                    }}),
                );
                streams(&mut app, 1, 1);
                for (index, id) in ids.iter().enumerate() {
                    load(&mut app, id, index, width, height);
                    decode(&mut app, id, true);
                }
                app.wait_for("text:Frame a presented true image-a").unwrap();
                app.hover(&format!("label:{}", title("a"))).unwrap();

                let check = |app: &mut nsh_testing::Headless, pinned: bool| {
                    let front = measured(app)
                        .into_iter()
                        .find(|card| card.0 == "a")
                        .unwrap();
                    let screen = app.screen();
                    let nodes = screen.layout_nodes();
                    let pin = screen
                        .id(if pinned {
                            "label:Unpin target"
                        } else {
                            "label:Pin target"
                        })
                        .unwrap();
                    let hide = screen.id("label:Hide live view").unwrap();
                    let pin_node = nodes.iter().find(|node| node.id == pin).unwrap();
                    let toolbar = nodes
                        .iter()
                        .find(|node| node.id == pin_node.parent)
                        .unwrap();
                    let title_node = nodes
                        .iter()
                        .find(|node| {
                            node.parent == toolbar.id
                                && node
                                    .text
                                    .as_ref()
                                    .is_some_and(|text| text.text.text == title("a"))
                        })
                        .unwrap();
                    if front.3 >= 240. {
                        let title_width = title_node.text.as_ref().unwrap().content.size.width.0;
                        assert!(
                            title_width > 40.,
                            "wide cards must leave readable title space: {title_node:?}, toolbar={toolbar:?}"
                        );
                    }
                    let mut visible = vec![toolbar.id, title_node.id, pin, hide];
                    if pinned {
                        visible.push(screen.id("label:Follow agent").unwrap());
                    }
                    for id in visible {
                        let node = nodes.iter().find(|node| node.id == id).unwrap();
                        let left = f64::from(node.bounds.origin.x.0);
                        let right = left + f64::from(node.bounds.size.width.0);
                        let top = f64::from(node.bounds.origin.y.0);
                        let bottom = top + f64::from(node.bounds.size.height.0);
                        if id != toolbar.id {
                            let bar_left = f64::from(toolbar.bounds.origin.x.0);
                            let bar_top = f64::from(toolbar.bounds.origin.y.0);
                            assert!(
                                left >= bar_left - 0.6
                                    && right
                                        <= bar_left + f64::from(toolbar.bounds.size.width.0) + 0.6
                                    && top >= bar_top - 0.6
                                    && bottom
                                        <= bar_top + f64::from(toolbar.bounds.size.height.0) + 0.6,
                                "control escaped toolbar background: {node:?}, toolbar={toolbar:?}"
                            );
                        }
                        assert!(
                            left >= front.1 - 0.6
                                && right <= front.1 + front.3 + 0.6
                                && top >= front.2 - 0.6
                                && bottom <= front.2 + front.4 + 0.6,
                            "toolbar and its controls must fit the front card: {node:?}, front={front:?}, toolbar={toolbar:?}"
                        );
                    }
                    let toolbar_right =
                        f64::from(toolbar.bounds.origin.x.0 + toolbar.bounds.size.width.0);
                    assert!((toolbar_right - (front.1 + front.3 - 8.)).abs() < 0.6);
                };
                for (width, height) in [(550, 500), (1150, 900), (700, 600), (550, 280)] {
                    send(
                        &mut app,
                        json!({"kind":"pane", "left":140, "top":80, "width":width, "height":height}),
                    );
                    app.hover(&format!("label:{}", title("a"))).unwrap();
                    check(&mut app, false);
                }
                app.press("label:Pin target").unwrap();
                app.wait_for("label:Unpin target").unwrap();
                app.wait_for("label:Follow agent").unwrap();
                for (width, height) in [(550, 500), (1150, 900), (700, 600), (550, 280)] {
                    send(
                        &mut app,
                        json!({"kind":"pane", "left":140, "top":80, "width":width, "height":height}),
                    );
                    check(&mut app, true);
                }
                app.press("label:Follow agent").unwrap();
                app.wait_for("text:Selected a pinned false").unwrap();
                app.press("label:Hide live view").unwrap();
                streams(&mut app, 1, 0);
            }
        }

        #[test]
        fn stage_portrait_landscape_and_two_to_five_cards_use_real_proportional_bounds() {
            for (width, height) in [(1200, 800), (800, 1200)] {
                let mut app = start();
                let ids = ["a", "b", "c", "d", "e"];
                for count in 1..=5 {
                    stage(
                        &mut app,
                        "session-1",
                        "binding",
                        count as u64,
                        &ids[..count],
                        Some("a"),
                        1,
                    );
                    streams(&mut app, 1, 1);
                    load(&mut app, ids[count - 1], count - 1, width, height);
                    decode(&mut app, ids[count - 1], true);
                    app.wait_for("text:Frame a presented true image-a").unwrap();
                    let cards = measured(&mut app);
                    assert_eq!(cards.len(), count, "all cards must remain native children");
                    let front = cards.iter().find(|card| card.0 == "a").unwrap();
                    for (depth, id) in ids[..count].iter().enumerate() {
                        let card = cards.iter().find(|card| card.0 == *id).unwrap();
                        let long = card.3.max(card.4);
                        assert!(
                            (293.5..=294.5).contains(&long),
                            "{id} became a thumbnail: {card:?}"
                        );
                        assert!(
                            (card.3 / card.4 - width as f64 / height as f64).abs() < 0.01,
                            "distorted aspect ratio: {card:?}"
                        );
                        assert!(
                            (card.3 - front.3).abs() < 0.6 && (card.4 - front.4).abs() < 0.6,
                            "back cards must not shrink: {cards:?}"
                        );
                        assert!(
                            (card.1 - front.1 + depth as f64 * 18.0).abs() < 0.6,
                            "wrong horizontal stack offset: {cards:?}"
                        );
                        assert!(
                            (card.2 - front.2 - depth as f64 * 14.0).abs() < 0.6,
                            "wrong vertical stack offset: {cards:?}"
                        );
                    }
                }
            }
        }

        #[test]
        fn stage_faults_expose_reason_and_explicit_retry_but_empty_and_normal_close_are_not_errors()
        {
            let mut app = start();
            assert_eq!(app.screen().count("label:Computer").unwrap(), 0);
            assert!(!app.shows("Live view unavailable"));
            stage(&mut app, "session-1", "binding", 1, &[], None, 1);
            assert_eq!(app.screen().count("label:Computer").unwrap(), 0);
            send(&mut app, json!({"kind":"end", "method":"watchStage"}));
            streams(&mut app, 0, 0);
            app.wait_for("text:Fault none").unwrap();
            assert!(!app.shows("Live view unavailable"));

            send(&mut app, json!({"kind":"source", "sessionId":"session-2"}));
            streams(&mut app, 1, 0);
            send(
                &mut app,
                json!({"kind":"failure", "method":"watchStage", "reason":"Control permission denied: owner revoked"}),
            );
            app.wait_for("text:Live view unavailable").unwrap();
            app.wait_for("text:Control permission denied: owner revoked")
                .unwrap();
            streams(&mut app, 0, 0);
            app.press("label:Retry live view").unwrap();
            streams(&mut app, 1, 0);
            assert!(!app.shows("Live view unavailable"));
            stage(&mut app, "session-2", "binding-2", 1, &["a"], Some("a"), 1);
            streams(&mut app, 1, 1);
            notice(&mut app, &[1]);
            send(
                &mut app,
                json!({"kind":"unavailable", "index":0, "reason":"Screen capture denied: target a"}),
            );
            app.wait_for("text:Screen capture denied: target a")
                .unwrap();
            app.press("label:Retry live view").unwrap();
            streams(&mut app, 1, 0);
            stage(&mut app, "session-2", "binding-2", 2, &["a"], Some("a"), 1);
            streams(&mut app, 1, 1);
            load(&mut app, "a", 1, 800, 600);
            decode(&mut app, "a", true);
            app.wait_for("text:Frame a presented true image-a").unwrap();
            assert!(!app.shows("Live view unavailable"));
            send(&mut app, json!({"kind":"end", "method":"watchFrames"}));
            streams(&mut app, 1, 0);
            pixels(&mut app, "none");
            assert!(!app.shows("Live view unavailable"));
            send(&mut app, json!({"kind":"end", "method":"watchStage"}));
            streams(&mut app, 0, 0);
            assert_eq!(app.screen().count("label:Computer").unwrap(), 0);
            assert!(!app.shows("Live view unavailable"));

            send(&mut app, json!({"kind":"source", "sessionId":"session-3"}));
            stage(&mut app, "session-3", "binding-3", 1, &["a"], Some("a"), 1);
            streams(&mut app, 1, 1);
            load(&mut app, "a", 2, 800, 600);
            decode(&mut app, "a", true);
            app.wait_for("text:Frame a presented true image-a").unwrap();
            send(
                &mut app,
                json!({"kind":"failure", "method":"presentTarget", "reason":"Window presentation refused"}),
            );
            app.press("label:Target a").unwrap();
            app.wait_for("text:Window presentation refused").unwrap();
            stage(&mut app, "session-3", "binding-3", 2, &[], None, 1);
            streams(&mut app, 1, 0);
            assert_eq!(app.screen().count("label:Computer").unwrap(), 0);
            assert!(!app.shows("Live view unavailable"));
            assert!(!app.shows("Window presentation refused"));
        }
    }

    #[test]
    fn model_select_switches_in_place_and_cascades_reasoning_effort() {
        let mut app = fixture("model-select.tsx");
        app.set_viewport(Size::new(px(640.0), px(480.0))).unwrap();
        app.wait_for("label:Choose model and effort").unwrap();
        app.press("label:Choose model and effort").unwrap();
        app.wait_for("label:Search models and sources").unwrap();
        app.wait_for("label:Manage models").unwrap();
        app.wait_for("text:Unsupported").unwrap();

        let bounds_of = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .bounds
        };
        let search_before = bounds_of(&app, "label:Search models and sources");
        let manage_before = bounds_of(&app, "label:Manage models");

        app.press_key("f6").unwrap();
        app.press("label:Use Reasoning model · OpenAI").unwrap();
        assert!(
            !app.screen()
                .enabled("label:Use Plain model · DeepSeek")
                .unwrap()
        );
        assert!(
            !app.screen()
                .enabled("label:Choose reasoning effort")
                .unwrap()
        );
        assert!(!app.screen().enabled("label:Manage models").unwrap());
        assert!(!app.screen().matches("text:Saving selection…").unwrap());

        app.press_key("f7").unwrap();
        assert!(
            app.screen()
                .matches("label:Search models and sources")
                .unwrap()
        );
        app.wait_for("text:Reasoning model · medium").unwrap();
        assert!(
            app.screen()
                .enabled("label:Choose reasoning effort")
                .unwrap()
        );
        assert_eq!(
            bounds_of(&app, "label:Search models and sources"),
            search_before
        );
        assert_eq!(bounds_of(&app, "label:Manage models"), manage_before);

        app.press("label:Choose reasoning effort").unwrap();
        app.wait_for("label:Use effort high").unwrap();
        app.press("label:Use effort high").unwrap();
        app.wait_for("text:Reasoning model · high").unwrap();
        assert!(!app.screen().matches("label:Use effort high").unwrap());
        assert!(
            app.screen()
                .matches("label:Search models and sources")
                .unwrap()
        );

        app.press("label:Use Plain model · DeepSeek").unwrap();
        app.wait_for("text:Unsupported").unwrap();
        assert!(
            !app.screen()
                .enabled("label:Choose reasoning effort")
                .unwrap()
        );
        assert!(
            app.screen()
                .matches("label:Search models and sources")
                .unwrap()
        );
        assert_eq!(bounds_of(&app, "label:Manage models"), manage_before);

        assert!(!app.screen().matches("text:Speed").unwrap());
        app.press("label:Use Sol · ChatGPT").unwrap();
        app.wait_for("label:Ultrafast").unwrap();
        app.press("label:Ultrafast").unwrap();
        app.wait_for("text:Sol · Ultrafast").unwrap();
        app.press("label:Choose reasoning effort").unwrap();
        app.press("label:Use effort high").unwrap();
        app.wait_for("text:Sol · high · Ultrafast").unwrap();
        app.press("label:Fast").unwrap();
        app.wait_for("text:Sol · high · Fast").unwrap();
        app.press("label:Default").unwrap();
        app.wait_for("text:Sol · high").unwrap();
        app.press("label:Use Plain model · DeepSeek").unwrap();
        app.wait_for("text:Unsupported").unwrap();
        assert!(!app.screen().matches("text:Speed").unwrap());

        app.press("label:Manage models").unwrap();
        app.wait_for("text:Managed:1").unwrap();
        assert!(
            !app.screen()
                .matches("label:Search models and sources")
                .unwrap()
        );
    }

    fn press_all(app: &mut nsh_testing::Headless, seq: &str) {
        for s in seq.split('|') {
            if let Some(q) = s.strip_prefix('?') {
                app.wait_for(q).unwrap();
            } else if let Some(q) = s.strip_prefix('!') {
                assert!(!app.screen().matches(q).unwrap(), "unexpected {q}");
            } else if let Some(k) = s.strip_prefix('^') {
                app.press_key(k).unwrap();
            } else if let Some(q) = s.strip_prefix('~') {
                app.wait_for("label:Search providers").unwrap();
                app.clear("label:Search providers").unwrap();
                app.type_text("label:Search providers", q).unwrap();
            } else {
                app.wait_for(s).unwrap();
                app.press(s).unwrap();
            }
        }
    }

    #[test]
    fn model_select_tells_an_empty_catalog_from_a_search_without_matches() {
        let mut app = fixture("model-select.tsx");
        app.set_viewport(Size::new(px(640.0), px(480.0))).unwrap();
        app.send_host_event(
            "fixture.publish",
            serde_json::json!({ "choices": [], "refreshing": false }),
        )
        .unwrap();
        app.wait_for("label:Choose model and effort").unwrap();
        app.press("label:Choose model and effort").unwrap();
        app.wait_for("text:No models added yet.").unwrap();
        assert!(!app.shows("No models match this search."));

        app.type_text("label:Search models and sources", "zzz")
            .unwrap();
        app.wait_for("text:No models match this search.").unwrap();
        assert!(!app.shows("No models added yet."));
    }

    #[test]
    fn models_settings_brand_marks_rasterize_at_menu_size() {
        #[derive(serde::Deserialize)]
        struct Mark {
            template: bool,
            svg: String,
        }
        fn luminance(color: [f64; 3]) -> f64 {
            let [r, g, b] = color.map(|value| {
                let c = value / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        let marks: std::collections::BTreeMap<String, Mark> =
            serde_json::from_str(include_str!("../app/brandMarks.json")).unwrap();
        for (name, mark) in marks {
            let raster = nsh_core::svg::rasterize(mark.svg.as_bytes(), 16)
                .unwrap_or_else(|err| panic!("{name}: {err}"));
            for (background, foreground) in [
                ([245.0, 245.0, 246.0], [28.0, 29.0, 31.0]),
                ([32.0, 33.0, 35.0], [240.0, 241.0, 243.0]),
            ] {
                let surface = luminance(background) + 0.05;
                let visible = raster
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|rgba| {
                        let alpha = f64::from(rgba[3]) / 255.0;
                        let color = std::array::from_fn(|i| {
                            let paint = if mark.template {
                                foreground[i] * alpha
                            } else {
                                f64::from(rgba[i])
                            };
                            paint + background[i] * (1.0 - alpha)
                        });
                        let ink = luminance(color) + 0.05;
                        ink.max(surface) / ink.min(surface) >= 3.0
                    })
                    .count();
                assert!(
                    visible >= 8,
                    "{name}: only {visible} contrasting pixels on {background:?}"
                );
            }
        }
    }

    #[test]
    fn models_settings_unifies_sources_without_inline_layout_jumps() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1040.0), px(900.0))).unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Checking external agents…").unwrap();

        app.press_key("f7").unwrap();
        app.wait_for("role:switch[Codex]").unwrap();
        app.wait_for("text:0.42.0 · 5 models available").unwrap();
        assert!(!app.screen().matches("role:switch[Claude Code]").unwrap());
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[Codex]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::True)
        );
        for selector in ["label:Edit connection OpenAI", "role:switch[Codex]"] {
            let screen = app.screen();
            let center_y = screen
                .layout(selector)
                .unwrap()
                .unwrap()
                .bounds
                .center()
                .y
                .0;
            assert!(
                screen.layout_nodes().iter().any(|node| {
                    node.kind == nsh_core::ViewKind::Image
                        && node.bounds.size == Size::new(px(18.0), px(18.0))
                        && (node.bounds.center().y.0 - center_y).abs() < 1.0
                }),
                "missing brand image alongside {selector}"
            );
        }
        assert!(
            !app.screen()
                .matches("label:Checking external agents…")
                .unwrap()
        );
        assert!(!app.screen().matches("text:Details").unwrap());

        let y_of = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .bounds
                .origin
                .y
        };
        let codex_y = y_of(&app, "role:switch[Codex]");

        app.press_key("f6").unwrap();
        app.set_environment("background", |env| {
            env.lifecycle = nsh_core::platform::Lifecycle::Background;
        })
        .unwrap();
        app.set_environment("active", |env| {
            env.lifecycle = nsh_core::platform::Lifecycle::Active;
        })
        .unwrap();
        assert!(app.screen().matches("role:switch[Codex]").unwrap());
        assert!(app.screen().enabled("role:switch[Codex]").unwrap());
        assert!(
            !app.screen()
                .matches("label:Checking external agents…")
                .unwrap()
        );
        assert_eq!(y_of(&app, "role:switch[Codex]"), codex_y);

        app.press_key("f7").unwrap();
        assert!(app.settle());
        assert!(app.screen().enabled("role:switch[Codex]").unwrap());
        assert_eq!(y_of(&app, "role:switch[Codex]"), codex_y);

        press_all(
            &mut app,
            "label:Add connection|label:Connect Anthropic|role:tab[Claude Code]|role:switch[Claude Code]",
        );
        app.wait_for("text:Confirm permissions and enable").unwrap();
        press_all(
            &mut app,
            "label:Cancel enabling external agents|label:Back from connection settings|label:Back from connection settings",
        );
        app.wait_for("label:Edit connection OpenAI").unwrap();

        app.press("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Edit model gpt-4.1").unwrap();
        let model_row_y = y_of(&app, "label:Edit model gpt-4.1");
        app.type_text("label:API key", "sk-test").unwrap();
        app.wait_for("text:Save or discard the connection changes before editing models.")
            .unwrap();
        assert_eq!(y_of(&app, "label:Edit model gpt-4.1"), model_row_y);
        app.press("label:Back to app").unwrap();
        app.wait_for("role:alertdialog[Discard unsaved changes?]")
            .unwrap();
        app.press_key("escape").unwrap();
        app.next_frame(std::time::Duration::from_secs(1)).unwrap();
        app.press_key("x").unwrap();
        assert_eq!(
            app.screen().input_text("label:API key").unwrap(),
            Some("sk-testx")
        );
        app.press("label:Discard changes and reload").unwrap();
        app.wait_for("label:Edit model gpt-4.1").unwrap();

        app.press("label:Edit model gpt-4.1").unwrap();
        app.wait_for("role:switch[Use provider reasoning efforts]")
            .unwrap();
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[Use provider reasoning efforts]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::True)
        );
        assert!(!app.screen().matches("label:Support effort high").unwrap());
        app.press("role:switch[Use provider reasoning efforts]")
            .unwrap();
        app.wait_for("label:Support effort high").unwrap();
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[Use provider reasoning efforts]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::False)
        );
        assert!(app.screen().enabled("label:Support effort high").unwrap());
        app.wait_for("text:Save").unwrap();

        app.press_key("f8").unwrap();
        app.wait_for("text:Discard unsaved changes?").unwrap();
        app.press("text:Discard changes").unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        app.wait_for("role:switch[Codex]").unwrap();
    }

    #[test]
    fn add_model_form_validates_duplicates_shorthand_limits_and_compaction_suggestion() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1040.0), px(900.0))).unwrap();
        app.press_key("f7").unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        app.press("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Add model manually").unwrap();
        app.press("label:Add model manually").unwrap();
        app.wait_for("label:Model ID").unwrap();

        // Duplicate model ID surfaces inline and disables Save immediately.
        app.type_text("label:Model ID", "gpt-4.1").unwrap();
        app.wait_for("text:This model already exists on this connection.")
            .unwrap();
        assert!(!app.screen().enabled("label:Save model").unwrap());

        // Switching to a fresh model ID clears the duplicate error.
        app.clear("label:Model ID").unwrap();
        app.type_text("label:Model ID", "custom-v1").unwrap();
        app.settle();
        assert!(
            !app.screen()
                .matches("text:This model already exists on this connection.")
                .unwrap()
        );
        assert!(app.screen().enabled("label:Save model").unwrap());

        // Shorthand 200k shows resolved token count and offers 90% compaction suggestion.
        app.type_text("label:Context window (tokens)", "200k")
            .unwrap();
        app.wait_for("text:200,000 tokens").unwrap();
        app.wait_for("text:Use 90% (180,000)").unwrap();

        // Input limit exceeding context window surfaces inline and disables Save.
        app.type_text("label:Input limit (tokens)", "250k").unwrap();
        app.wait_for("text:Input limit cannot exceed context window.")
            .unwrap();
        assert!(!app.screen().enabled("label:Save model").unwrap());

        // Fixing input limit clears the conflict and updates the 90% suggestion.
        app.clear("label:Input limit (tokens)").unwrap();
        app.type_text("label:Input limit (tokens)", "180k").unwrap();
        app.wait_for("text:180,000 tokens").unwrap();
        app.wait_for("text:Use 90% (162,000)").unwrap();
        assert!(app.screen().enabled("label:Save model").unwrap());

        // Compaction threshold exceeding capacity surfaces inline and disables Save.
        app.type_text("label:Compaction threshold (tokens)", "190k")
            .unwrap();
        app.wait_for("text:Compaction threshold cannot exceed input capacity.")
            .unwrap();
        assert!(!app.screen().enabled("label:Save model").unwrap());

        // Clearing compaction threshold and clicking the 90% suggestion populates 162000,
        // restores focus to the compaction threshold input, and saves.
        app.clear("label:Compaction threshold (tokens)").unwrap();
        app.wait_for("text:Use 90% (162,000)").unwrap();
        let compaction_id = app
            .screen()
            .id("label:Compaction threshold (tokens)")
            .unwrap();
        let command_count = app.screen().commands().len();
        app.press("label:Use 90% compaction threshold (162,000 tokens)")
            .unwrap();
        assert!(
            app.screen().commands()[command_count..]
                .iter()
                .any(|(id, command)| *id == compaction_id
                    && matches!(command, nsh_core::Command::Focus))
        );
        assert_eq!(
            app.screen()
                .input_text("label:Compaction threshold (tokens)")
                .unwrap(),
            Some("162000")
        );
        assert!(app.screen().enabled("label:Save model").unwrap());
        app.press("label:Save model").unwrap();
        app.wait_for("label:Edit model custom-v1").unwrap();

        // Editing an existing model with blank compaction threshold stably shows Use 90%
        // after resolveModel completes (no flash-then-disappear) and raising contextWindow
        // immediately recalculates the 90% suggestion without stale inputLimit clamping.
        app.press("label:Edit model gpt-4.1").unwrap();
        app.wait_for("text:Use 90% (115,200)").unwrap();
        app.settle();
        assert!(app.screen().matches("text:Use 90% (115,200)").unwrap());
        app.type_text("label:Context window (tokens)", "64k")
            .unwrap();
        app.wait_for("text:Use 90% (57,600)").unwrap();
        app.clear("label:Context window (tokens)").unwrap();
        app.type_text("label:Context window (tokens)", "200k")
            .unwrap();
        app.wait_for("text:Use 90% (180,000)").unwrap();
        app.press("label:Use 90% compaction threshold (180,000 tokens)")
            .unwrap();
        assert_eq!(
            app.screen()
                .input_text("label:Compaction threshold (tokens)")
                .unwrap(),
            Some("180000")
        );
    }

    #[test]
    fn settings_switches_confine_press_targets_to_the_switch_control() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1040.0), px(900.0))).unwrap();
        app.press_key("f7").unwrap();
        app.wait_for("role:switch[Codex]").unwrap();
        app.wait_for("text:0.42.0 · 5 models available").unwrap();
        assert!(!app.screen().matches("role:switch[Claude Code]").unwrap());
        assert_eq!(
            app.screen()
                .press_target("text:0.42.0 · 5 models available")
                .unwrap(),
            None
        );

        let bounds_of = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .bounds
        };

        press_all(
            &mut app,
            "label:Add connection|label:Connect Anthropic|role:tab[Claude Code]",
        );
        app.wait_for("role:switch[Claude Code]").unwrap();
        let claude_switch = bounds_of(&app, "role:switch[Claude Code]");
        let claude_label = bounds_of(&app, "text:Disabled");
        assert!(
            claude_label.origin.x + claude_label.size.width + px(6.0) <= claude_switch.origin.x
        );
        assert_eq!(app.screen().press_target("text:Disabled").unwrap(), None);
        assert!(app.press("text:Disabled").is_err());
        assert!(
            !app.screen()
                .matches("text:Confirm permissions and enable")
                .unwrap()
        );

        app.press("role:switch[Claude Code]").unwrap();
        app.wait_for("role:alertdialog[Enable Claude Code]")
            .unwrap();
        app.wait_for("text:Confirm permissions and enable").unwrap();
        assert!(
            app.screen()
                .matches("role:checkbox[I understand and accept the external agent permissions]")
                .unwrap()
        );
        assert!(
            app.screen()
                .press_target("text:I understand and accept these permissions")
                .unwrap()
                .is_some()
        );
        press_all(
            &mut app,
            "label:Cancel enabling external agents|label:Back from connection settings|label:Back from connection settings",
        );
        app.wait_for("label:Edit connection OpenAI").unwrap();

        // Standard settings switches keep a stable accessible name while their native checked
        // state toggles.
        app.press("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Edit model gpt-4.1").unwrap();
        app.press("label:Edit model gpt-4.1").unwrap();
        app.wait_for("role:switch[Use provider reasoning efforts]")
            .unwrap();
        assert_eq!(
            app.screen()
                .press_target("text:Use provider reasoning efforts")
                .unwrap(),
            None
        );
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[Use provider reasoning efforts]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::True)
        );
        app.press("role:switch[Use provider reasoning efforts]")
            .unwrap();
        app.wait_for("label:Support effort high").unwrap();
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[Use provider reasoning efforts]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::False)
        );

        // Terminal idiom also exposes and activates the switch without turning the row text into
        // a press target.
        let mut tui = headless_fixture_in(
            "tests/fixtures/models-settings.tsx",
            Size::new(px(640.0), px(384.0)),
            nsh_core::platform::Idiom::Terminal,
        );
        tui.wait_for("text:Checking external agents…").unwrap();
        tui.press_key("f7").unwrap();
        tui.wait_for("role:switch[Codex]").unwrap();
        assert!(!tui.screen().matches("role:switch[Claude Code]").unwrap());
        press_all(
            &mut tui,
            "label:Add connection|label:Connect Anthropic|label:Connection method|text:Claude Code",
        );
        tui.wait_for("role:switch[Claude Code]").unwrap();
        assert_eq!(tui.screen().press_target("text:Disabled").unwrap(), None);
        tui.press("role:switch[Claude Code]").unwrap();
        tui.wait_for("text:Confirm permissions and enable").unwrap();
    }

    #[test]
    fn models_settings_renders_each_error_once_without_cross_section_retry() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1040.0), px(900.0))).unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Checking external agents…").unwrap();

        // Fail externalAgents read: error and Retry must appear once, scoped to external agents.
        app.press_key("f9").unwrap();
        app.press_key("f7").unwrap();
        app.wait_for("text:External runtime probe failed").unwrap();
        assert_eq!(
            app.screen()
                .count("text:External runtime probe failed")
                .unwrap(),
            1
        );
        assert_eq!(app.screen().count("text:Retry").unwrap(), 1);
        assert!(
            !app.screen()
                .matches("text:/Could not check external agents/")
                .unwrap()
        );

        // Clicking Retry must reload externalAgents rather than connections.
        app.press_key("f9").unwrap();
        app.press("text:Retry").unwrap();
        app.wait_for("role:switch[Codex]").unwrap();
        assert_eq!(
            app.screen()
                .count("text:External runtime probe failed")
                .unwrap(),
            0
        );

        // Host configureBatch conflict clears basis; section owns message and Retry to reload.
        app.press_key("f11").unwrap();
        app.press("role:switch[Codex]").unwrap();
        app.wait_for("text:/These settings changed elsewhere/")
            .unwrap();
        assert_eq!(
            app.screen()
                .count("text:/These settings changed elsewhere/")
                .unwrap(),
            1
        );
        assert_eq!(app.screen().count("text:Retry").unwrap(), 1);
        app.press_key("f11").unwrap();
        app.press("text:Retry").unwrap();
        app.wait_for("role:switch[Codex]").unwrap();
        assert_eq!(
            app.screen()
                .count("text:/These settings changed elsewhere/")
                .unwrap(),
            0
        );

        // Retrying externalAgents read failure must not wipe an active connections error in the header.
        app.press_key("f12").unwrap();
        app.press_key("f9").unwrap();
        app.press_key("f8").unwrap();
        app.wait_for("text:/Connection catalog unavailable/")
            .unwrap();
        app.wait_for("text:External runtime probe failed").unwrap();
        assert_eq!(app.screen().count("text:Retry").unwrap(), 2);
        app.press_key("f9").unwrap();
        app.press("text:Retry >> nth=0").unwrap();
        app.wait_for("role:switch[Codex]").unwrap();
        assert_eq!(
            app.screen()
                .count("text:/Connection catalog unavailable/")
                .unwrap(),
            1
        );
        app.press_key("f12").unwrap();
        app.press("text:Retry").unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();

        // Fail providers read: ProviderPicker owns the error, not the Settings header.
        app.press_key("f10").unwrap();
        app.press("label:Add connection").unwrap();
        app.wait_for("text:/Provider registry unavailable/")
            .unwrap();
        assert_eq!(
            app.screen()
                .count("text:/Provider registry unavailable/")
                .unwrap(),
            1
        );
    }

    #[test]
    fn quick_settings_navigates_tools_and_commands_and_restores_the_tool() {
        let mut app = fixture("quick-settings.tsx");
        app.wait_for("text:Alpha").unwrap();
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:Beta One").unwrap();
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.press_key("z").unwrap();
        app.wait_for("text:z").unwrap();
        app.press_key("escape").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("text:Gamma").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:Beta Two").unwrap();
    }

    #[test]
    fn launcher_arrows_recall_history_after_the_first_result_and_restore_the_draft() {
        let mut app = fixture("quick-settings.tsx");
        app.set_viewport(Size::new(px(680.0), px(650.0))).unwrap();
        app.press_key("f8").unwrap();
        let input = "label:Search tools or ask Maka";
        app.type_text(input, "Alpha").unwrap();
        assert!(app.screen().selected("label:Open Alpha One Alpha").unwrap());
        app.press_key("down").unwrap();
        assert!(app.screen().selected("label:Open Alpha Two Alpha").unwrap());
        app.press_key("up").unwrap();
        assert!(app.screen().selected("label:Open Alpha One Alpha").unwrap());
        assert_eq!(app.screen().input_text(input).unwrap(), Some("Alpha"));

        app.press_key("up").unwrap();
        assert_eq!(app.screen().input_text(input).unwrap(), Some("remembered"));
        app.wait_for("text:No matches.").unwrap();
        app.press_key("up").unwrap();
        assert_eq!(app.screen().input_text(input).unwrap(), Some("older"));
        app.press_key("down").unwrap();
        assert_eq!(app.screen().input_text(input).unwrap(), Some("remembered"));
        app.press_key("down").unwrap();
        assert_eq!(app.screen().input_text(input).unwrap(), Some("Alpha"));
        app.press_key("down").unwrap();
        assert!(app.screen().selected("label:Open Alpha Two Alpha").unwrap());
        app.press_key("x").unwrap();
        assert_eq!(app.screen().input_text(input).unwrap(), Some("Alphax"));
    }

    #[test]
    fn launcher_keeps_the_search_field_and_updates_its_hint_when_switching_tools() {
        use std::{
            collections::HashMap,
            sync::{Arc, Mutex},
        };

        let mut app = fixture("quick-settings.tsx");
        app.set_viewport(Size::new(px(680.0), px(650.0))).unwrap();
        let hints = Arc::new(Mutex::new(HashMap::new()));
        let seen = hints.clone();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let nsh_core::MountItem::Input { id, config } = item {
                    seen.lock().unwrap().insert(*id, config.placeholder.clone());
                }
            }
        });
        app.press_key("f8").unwrap();
        let home = "label:Search tools or ask Maka";
        let input = app.screen().id(home).unwrap();
        for tool in ["Alpha", "Beta"] {
            app.press_key("mod+a").unwrap();
            app.press_key("backspace").unwrap();
            app.type_text(home, tool).unwrap();
            app.press_key("down").unwrap();
            let row = format!("label:Open {tool} Two {tool}");
            assert!(app.screen().selected(&row).unwrap());
            app.press_key("enter").unwrap();
            let hint = format!("Search {tool} Two");
            let entered = format!("label:{hint}");
            app.wait_for(&entered).unwrap();
            assert_eq!(app.screen().id(&entered).unwrap(), input);
            assert_eq!(hints.lock().unwrap().get(&input), Some(&hint));
            assert_eq!(app.screen().input_text(&entered).unwrap(), Some(""));
            app.press_key("x").unwrap();
            assert_eq!(app.screen().input_text(&entered).unwrap(), Some("x"));
            app.press_key("escape").unwrap();
            assert_eq!(app.screen().id(home).unwrap(), input);
            assert_eq!(
                hints.lock().unwrap().get(&input).map(String::as_str),
                Some("Search tools or ask Maka")
            );
            assert_eq!(app.screen().input_text(home).unwrap(), Some(tool));
            assert!(app.screen().selected(&row).unwrap());
        }
        // A pasted/single-edit prefix into an empty query keeps rest === query() (""),
        // so reusing the input must still clear the native field text.
        app.press_key("mod+a").unwrap();
        app.press_key("backspace").unwrap();
        assert_eq!(app.screen().input_text(home).unwrap(), Some(""));
        app.paste(home, &nsh_core::PasteEvent::new("One ")).unwrap();
        let scoped = "label:Search Alpha One";
        app.wait_for(scoped).unwrap();
        assert_eq!(app.screen().id(scoped).unwrap(), input);
        assert_eq!(app.screen().input_text(scoped).unwrap(), Some(""));
        app.press_key("escape").unwrap();
        assert_eq!(app.screen().id(home).unwrap(), input);
        assert_eq!(app.screen().input_text(home).unwrap(), Some(""));
    }

    #[test]
    fn launcher_filters_selected_actions_and_restores_the_query() {
        let mut app = fixture("quick-settings.tsx");
        app.set_viewport(Size::new(px(680.0), px(650.0))).unwrap();
        app.press_key("f8").unwrap();
        app.wait_for("label:Search tools or ask Maka").unwrap();
        app.type_text("label:Search tools or ask Maka", "Alpha")
            .unwrap();
        app.press_key("down").unwrap();
        app.press_key("mod+k").unwrap();
        app.wait_for("label:Alpha settings").unwrap();
        app.wait_for("label:Search tools or ask Maka").unwrap();
        app.press_key("s").unwrap();
        app.wait_for("label:Alpha settings").unwrap();
        assert!(!app.screen().matches("role:menuitem[Open]").unwrap());
        app.press_key("mod+1").unwrap();
        app.wait_for("label:Search actions").unwrap();
        app.press_key("mod+2").unwrap();
        app.wait_for("text:Alpha plugin preferences").unwrap();
        app.wait_for("text:Alpha One").unwrap();
        app.wait_for("text:Alpha Two").unwrap();
        app.press_key("escape").unwrap();
        app.press_key("mod+k").unwrap();
        app.press_key("down").unwrap();
        app.press_key("up").unwrap();
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:Alpha plugin preferences").unwrap();
        app.press_key("escape").unwrap();
        app.press_key("x").unwrap();
        app.wait_for("text:Alphax").unwrap();
        app.press_key("backspace").unwrap();
        app.press_key("down").unwrap();
        app.press_key("mod+k").unwrap();
        app.compose("label:Search actions", "she").unwrap();
        app.press_key("down").unwrap();
        app.press_key("enter").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("label:Search actions").unwrap();
        app.compose("label:Search actions", "").unwrap();
        app.type_text("label:Search actions", "找不到").unwrap();
        app.wait_for("text:No matches.").unwrap();
        app.press_key("enter").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("text:AlphaTwo").unwrap();
        app.press_key("x").unwrap();
        app.wait_for("text:Alphax").unwrap();
    }

    #[test]
    fn quick_question_menu_keeps_the_followup_draft() {
        let mut app = fixture("quick-settings.tsx");
        app.wait_for("label:Alpha").unwrap();
        app.press_key("f9").unwrap();
        app.wait_for("label:Quick question").unwrap();
        app.type_text("label:Quick question", "draft").unwrap();
        app.press_key("mod+k").unwrap();
        app.wait_for("text:Continue as a conversation").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("text:draft").unwrap();
        app.press_key("mod+k").unwrap();
        app.press("text:Continue as a conversation").unwrap();
        app.wait_for("text:Promoted").unwrap();
    }

    #[test]
    fn web_search_footer_saves_and_discards_in_place() {
        let mut app = fixture("web-search-settings.tsx");
        app.set_viewport(Size::new(px(960.0), px(700.0))).unwrap();
        let toggle = "role:switch[Web tools]";
        let save = "role:button[Save web search settings]";
        let discard = "role:button[Discard changes to Web search settings]";
        app.wait_for(toggle).unwrap();
        app.press(toggle).unwrap();
        app.press(save).unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches(save).unwrap());
        app.press(toggle).unwrap();
        app.press(discard).unwrap();
        assert!(app.settle());
        assert_eq!(
            app.screen().accessibility_state(toggle).unwrap().checked,
            Some(nsh_core::Checked::False)
        );
        assert!(!app.screen().matches(discard).unwrap());
        assert!(!app.screen().matches("role:alertdialog").unwrap());
    }

    #[test]
    fn settings_search_protects_drafts_and_opens_a_result_from_the_keyboard() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1040.0), px(900.0))).unwrap();
        app.wait_for("label:Checking external agents…").unwrap();
        app.press_key("f7").unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        app.press("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Edit model gpt-4.1").unwrap();
        app.press("label:Edit model gpt-4.1").unwrap();
        app.wait_for("role:switch[Use provider reasoning efforts]")
            .unwrap();
        app.press("role:switch[Use provider reasoning efforts]")
            .unwrap();
        app.set_viewport(Size::new(px(1040.0), px(280.0))).unwrap();
        app.type_text("label:Search settings", "外部代理").unwrap();
        app.wait_for("text:Models › External agents").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:Discard unsaved changes?").unwrap();
        app.press("text:Discard changes").unwrap();
        app.wait_for("id:settings-highlight-external-agents")
            .unwrap();
        app.type_text("label:Search settings", "xxxxx").unwrap();
        app.wait_for("text:No matching settings").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("label:Search settings").unwrap();
        assert!(!app.screen().matches("text:No matching settings").unwrap());
    }

    #[test]
    fn settings_page_shell_navigation_and_terminal_folding() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1120.0), px(900.0))).unwrap();
        app.press_key("f7").unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        assert!(!app.screen().matches("label:Close settings").unwrap());

        // Enter nested model page, verify real ModalDialog Escape closes only the dialog.
        app.press("label:Edit connection OpenAI").unwrap();
        app.wait_for("label:Edit model gpt-4.1").unwrap();
        app.press("label:Edit model gpt-4.1").unwrap();
        app.wait_for("label:Connection default reasoning effort")
            .unwrap();
        app.press("label:Associate catalog model").unwrap();
        app.wait_for("label:Search catalog models").unwrap();
        app.press_key("escape").unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches("label:Search catalog models").unwrap());
        assert!(
            app.screen()
                .matches("label:Connection default reasoning effort")
                .unwrap()
        );

        // Dirty draft: Escape prompts Discard unsaved changes; second Escape keeps editing.
        app.press("role:switch[Use provider reasoning efforts]")
            .unwrap();
        app.wait_for("label:Support effort high").unwrap();
        let effort = app.screen().id("label:Support effort high").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("role:alertdialog[Discard unsaved changes?] >> role:button[Keep editing]")
            .unwrap();
        app.press_key("escape").unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches("role:alertdialog").unwrap());
        app.wait_for("label:Support effort high").unwrap();
        assert_eq!(
            app.screen().id("label:Support effort high").unwrap(),
            effort
        );
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[Use provider reasoning efforts]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::False)
        );

        // Two Tab presses return to the safe action in the two-button dialog.
        app.press_key("escape").unwrap();
        app.wait_for("role:alertdialog[Discard unsaved changes?]")
            .unwrap();
        app.press_key("tab").unwrap();
        app.press_key("tab").unwrap();
        app.press_key("enter").unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches("role:alertdialog").unwrap());
        assert_eq!(
            app.screen().id("label:Support effort high").unwrap(),
            effort
        );

        // Back to app while dirty also protects unsaved edits before leaving Settings.
        app.press("label:Back to app").unwrap();
        app.wait_for("text:Discard unsaved changes?").unwrap();
        app.press("text:Discard changes").unwrap();
        app.wait_for("text:Back in app").unwrap();

        // Reopen: Escape steps back through nested subpage to root, then returns to the app.
        app.press_key("f5").unwrap();
        app.wait_for("label:Back from connection settings").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("label:Edit connection OpenAI").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("text:Back in app").unwrap();

        // Terminal idiom folds navigation above content on narrow viewports and closes on Escape.
        let mut tui = headless_fixture_in(
            "tests/fixtures/models-settings.tsx",
            Size::new(px(640.0), px(384.0)),
            nsh_core::platform::Idiom::Terminal,
        );
        tui.press_key("f7").unwrap();
        tui.wait_for("label:Edit connection OpenAI").unwrap();
        let bounds_of = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .bounds
        };
        let back = bounds_of(&tui, "label:Back to app");
        let section = bounds_of(&tui, "label:Settings section Models");
        let content = bounds_of(&tui, "label:Edit connection OpenAI");
        let search = bounds_of(&tui, "label:Search settings");
        assert!(back.origin.x + back.size.width <= section.origin.x);
        assert!(section.origin.y + section.size.height <= search.origin.y);
        assert!(back.origin.y + back.size.height <= content.origin.y);
        assert!(section.origin.y + section.size.height <= content.origin.y);
        tui.press_key("escape").unwrap();
        tui.wait_for("text:Back in app").unwrap();
    }

    #[test]
    fn sidebar_sort_segmented_control_switches_between_project_and_time_grouping() {
        let mut app = headless_fixture(
            "tests/fixtures/sidebar-sort-segment.tsx",
            Size::new(px(320.0), px(640.0)),
        );
        app.wait_for("role:tablist[Conversation grouping]").unwrap();
        app.wait_for("label:Collapse Alpha").unwrap();
        assert!(app.screen().selected("role:tab[Project]").unwrap());
        assert!(!app.screen().selected("role:tab[Time]").unwrap());
        assert!(!app.screen().matches("text:Recent").unwrap());

        app.press("role:tab[Time]").unwrap();
        app.wait_for("text:Recent").unwrap();
        assert!(app.screen().selected("role:tab[Time]").unwrap());
        assert!(!app.screen().selected("role:tab[Project]").unwrap());
        assert!(!app.screen().matches("label:Collapse Alpha").unwrap());

        // Re-selecting the active segment leaves chronological grouping intact.
        app.press("role:tab[Time]").unwrap();
        app.wait_for("text:Recent").unwrap();
        assert!(app.screen().selected("role:tab[Time]").unwrap());
        assert!(!app.screen().matches("label:Collapse Alpha").unwrap());

        app.press("role:tab[Project]").unwrap();
        app.wait_for("label:Collapse Alpha").unwrap();
        assert!(app.screen().selected("role:tab[Project]").unwrap());
        assert!(!app.screen().selected("role:tab[Time]").unwrap());
        assert!(!app.screen().matches("text:Recent").unwrap());
    }

    #[test]
    fn sidebar_project_context_menu_renames_and_removes_projects() {
        let mut app = headless_fixture(
            "tests/fixtures/sidebar-project-menu.tsx",
            Size::new(px(800.0), px(560.0)),
        );
        let status =
            |app: &mut nsh_testing::Headless, renames: usize, archives: usize, archived: usize| {
                app.wait_for(&format!(
                    "text:renames:{renames} archives:{archives} archivedSessions:{archived}"
                ))
                .unwrap();
            };

        app.wait_for("label:Collapse Alpha").unwrap();
        app.wait_for("label:Collapse Beta").unwrap();
        app.wait_for("label:Collapse worktree").unwrap();
        app.wait_for("text:Pinned alpha").unwrap();
        status(&mut app, 0, 0, 0);

        // 1. Empty registered project removes immediately without confirmation dialog.
        app.right_click("label:Collapse Beta").unwrap();
        app.wait_for("label:Rename project Beta").unwrap();
        app.wait_for("label:Remove project Beta").unwrap();
        app.press("label:Remove project Beta").unwrap();
        status(&mut app, 0, 1, 0);
        assert!(!app.screen().matches("label:Collapse Beta").unwrap());

        // 2. Rename a registered project via context menu + ProjectRenameDialog.
        app.right_click("label:Collapse Alpha").unwrap();
        app.wait_for("label:Rename project Alpha").unwrap();
        app.press("label:Rename project Alpha").unwrap();
        app.wait_for("text:Rename project").unwrap();
        app.type_text("label:Project name", " Prime").unwrap();
        app.press("label:Save project name").unwrap();
        app.wait_for("label:Collapse Alpha Prime").unwrap();
        status(&mut app, 1, 1, 0);

        // 3. Remove registered project with active root + child conversations (excluding pinned).
        app.right_click("label:Collapse Alpha Prime").unwrap();
        app.wait_for("label:Remove project Alpha Prime").unwrap();
        app.press("label:Remove project Alpha Prime").unwrap();
        app.wait_for("text:Remove “Alpha Prime” from sidebar?")
            .unwrap();
        app.wait_for("text:This archives the project and 2 active conversations. Files on disk are not deleted, and you can restore them later.").unwrap();
        app.press("label:Confirm remove project").unwrap();
        status(&mut app, 1, 2, 2);
        assert!(!app.screen().matches("label:Collapse Alpha Prime").unwrap());
        // Pinned conversation stays intact in Pinned section.
        app.wait_for("text:Pinned alpha").unwrap();

        // Unloaded project: group must not expose Remove as a loose path group.
        app.right_click("label:Collapse unloaded").unwrap();
        assert!(
            !app.screen()
                .matches("label:Remove project unloaded")
                .unwrap()
        );
        app.press_key("escape").unwrap();

        // 4. Unregistered path group has no Rename action and archives its folder conversations.
        app.right_click("label:Collapse worktree").unwrap();
        app.wait_for("label:Remove project worktree").unwrap();
        assert!(
            !app.screen()
                .matches("label:Rename project worktree")
                .unwrap()
        );
        app.press("label:Remove project worktree").unwrap();
        app.wait_for("text:Remove “worktree” from sidebar?")
            .unwrap();
        app.wait_for("text:This archives 1 active conversation in this folder so it no longer appears in the sidebar. Files on disk are not deleted, and you can restore conversations from Archived.").unwrap();
        app.press("label:Confirm remove project").unwrap();
        status(&mut app, 1, 2, 3);
        assert!(!app.screen().matches("label:Collapse worktree").unwrap());
    }

    #[test]
    fn subagent_panel_context_menu_supports_session_actions() {
        let mut app = headless_fixture(
            "tests/fixtures/subagent-panel-menu.tsx",
            Size::new(px(800.0), px(560.0)),
        );

        let row_y = |app: &nsh_testing::Headless, selector: &str| -> f32 {
            let screen = app.screen();
            let id = screen.id(selector).unwrap();
            screen
                .layout_nodes()
                .into_iter()
                .find(|n| n.id == id)
                .unwrap()
                .bounds
                .origin
                .y
                .into()
        };

        app.wait_for("label:3 subagents").unwrap();
        app.press("label:3 subagents").unwrap();
        app.wait_for("label:Researcher, Idle").unwrap();
        app.wait_for("label:Reviewer, Idle").unwrap();
        app.wait_for("label:Cleaner, Idle").unwrap();
        // Idle subagents render most-recently-updated first.
        let y_cleaner = row_y(&app, "label:Cleaner, Idle");
        let y_reviewer = row_y(&app, "label:Reviewer, Idle");
        let y_researcher = row_y(&app, "label:Researcher, Idle");
        assert!(
            y_cleaner < y_reviewer && y_reviewer < y_researcher,
            "expected idle subagents newest-first: cleaner={y_cleaner}, reviewer={y_reviewer}, researcher={y_researcher}",
        );

        // 1. Right-click a subagent row and open it to the side; the popover closes.
        app.right_click("label:Researcher, Idle").unwrap();
        app.wait_for("label:Open to the side").unwrap();
        app.wait_for("label:Archive conversation").unwrap();
        app.wait_for("label:Delete conversation").unwrap();
        app.press("label:Open to the side").unwrap();
        app.wait_for("text:beside:s-1 archived: removed: opened:")
            .unwrap();
        assert!(!app.screen().matches("label:Reviewer, Idle").unwrap());

        // 2. Reopen panel: Researcher is already beside, so Open to the side is hidden;
        //    archiving Reviewer removes it live while keeping the panel open for bulk cleanup.
        app.press("label:3 subagents").unwrap();
        app.wait_for("label:Researcher, Idle").unwrap();
        app.right_click("label:Researcher, Idle").unwrap();
        app.wait_for("label:Archive conversation").unwrap();
        assert!(!app.screen().matches("label:Open to the side").unwrap());
        app.press_key("escape").unwrap();

        app.right_click("label:Reviewer, Idle").unwrap();
        app.wait_for("label:Archive conversation").unwrap();
        app.press("label:Archive conversation").unwrap();
        app.wait_for("text:beside:s-1 archived:s-2 removed: opened:")
            .unwrap();
        assert!(!app.screen().matches("label:Reviewer, Idle").unwrap());
        // Popover stays open for immediate follow-up actions.
        app.wait_for("label:Cleaner, Idle").unwrap();

        // 3. Delete Cleaner via the row's trailing actions button + confirmation dialog.
        app.press("label:Actions for Cleaner").unwrap();
        app.wait_for("label:Delete conversation").unwrap();
        app.press("label:Delete conversation").unwrap();
        app.wait_for("text:Delete “Cleaner”?").unwrap();
        assert!(!app.screen().matches("label:Cleaner, Idle").unwrap());
        app.press("label:Confirm delete conversation").unwrap();
        app.wait_for("text:beside:s-1 archived:s-2 removed:s-3 opened:")
            .unwrap();
        app.wait_for("label:1 subagents").unwrap();

        // 4. Side-pane breadcrumb without real split-pane support omits Open to the side,
        //    and hiding the pane closes the open FamilyPopover cleanly.
        app.press("label:Side Researcher").unwrap();
        app.wait_for("label:Researcher, Idle").unwrap();
        app.right_click("label:Researcher, Idle").unwrap();
        app.wait_for("label:Rename conversation").unwrap();
        assert!(!app.screen().matches("label:Open to the side").unwrap());
        app.press_key("escape").unwrap();
        app.wait_for("label:Researcher, Idle").unwrap();
        app.set_viewport(Size::new(px(480.0), px(560.0))).unwrap();
        app.wait_for("text:hidden").unwrap();
        assert!(!app.screen().matches("label:Researcher, Idle").unwrap());

        // 5. Mixed statuses order waiting -> working -> idle with active/idle visual separation.
        app.set_viewport(Size::new(px(800.0), px(560.0))).unwrap();
        app.wait_for("text:visible").unwrap();
        app.press("label:Load mixed statuses").unwrap();
        app.wait_for("label:6 subagents, 2 waiting, 2/6 Working")
            .unwrap();
        app.press("label:6 subagents, 2 waiting, 2/6 Working")
            .unwrap();
        let row_labels = [
            "label:Wait New, Waiting for you",
            "label:Wait Old, Waiting for you",
            "label:Work New, Working",
            "label:Work Old, Working",
            "label:Idle New, Idle",
            "label:Idle Old, Idle",
        ];
        for label in row_labels {
            app.wait_for(label).unwrap();
        }
        let ys: Vec<f32> = row_labels.iter().map(|label| row_y(&app, label)).collect();
        for pair in ys.windows(2) {
            assert!(
                pair[0] < pair[1],
                "expected subagent rows ordered waiting -> working -> idle, got ys={ys:?}",
            );
        }
        let active_gap = ys[3] - ys[2];
        let divider_gap = ys[4] - ys[3];
        assert!(
            divider_gap > active_gap + 4.0,
            "expected hairline divider spacing between working and idle rows: active_gap={active_gap}, divider_gap={divider_gap}",
        );
    }

    #[test]
    fn sidebar_add_project_empty_state_alignment_and_restore_flow() {
        let mut app = headless_fixture(
            "tests/fixtures/sidebar-add-project.tsx",
            Size::new(px(800.0), px(560.0)),
        );
        let approx = |a: f32, b: f32, msg: &str| {
            assert!((a - b).abs() <= 0.5, "{msg}: left={a}, right={b}");
        };
        let status = |app: &mut nsh_testing::Headless, regs: usize, rests: usize, width: usize| {
            app.wait_for(&format!(
                "text:selected:s-active creates:0 selects:0 closes:0 registers:{regs} restores:{rests} width:{width}"
            ))
            .unwrap();
        };
        let press = |app: &mut nsh_testing::Headless, sel: &str| {
            app.wait_for(sel).unwrap();
            app.press(sel).unwrap();
        };
        let pick_folder = |app: &mut nsh_testing::Headless, folder: &str| {
            press(app, "role:button[Add project]");
            press(app, "label:Browse folder work");
            press(app, &format!("label:Browse folder {folder}"));
            press(app, "label:Add this project folder");
        };

        // 1. Empty-state invariant: 0 sessions & 0 projects still show Projects + Add project.
        app.wait_for("text:Projects").unwrap();
        app.wait_for("role:button[Add project]").unwrap();
        app.wait_for("text:No projects yet.").unwrap();
        status(&mut app, 0, 0, 280);

        // 2. Hidden in Time mode and Archived filter mode.
        press(&mut app, "role:tab[Time]");
        app.wait_for("text:No conversations yet.").unwrap();
        assert!(!app.screen().matches("role:button[Add project]").unwrap());
        press(&mut app, "role:tab[Project]");
        app.wait_for("role:button[Add project]").unwrap();
        press(&mut app, "label:Show archived conversations");
        app.wait_for("text:No archived conversations.").unwrap();
        assert!(!app.screen().matches("role:button[Add project]").unwrap());
        press(&mut app, "label:Show active conversations >> nth=0");
        app.wait_for("role:button[Add project]").unwrap();

        // 3. Escape dismisses WorkspacePicker without closing WorkspaceBrowser.
        press(&mut app, "role:button[Add project]");
        app.wait_for("label:Browse folder work").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("role:button[Add project]").unwrap();
        assert!(!app.screen().matches("label:Browse folder work").unwrap());
        status(&mut app, 0, 0, 280);

        // 4. Register a new project via generalized WorkspacePicker (remote fallback).
        pick_folder(&mut app, "alpha");
        app.wait_for("label:Collapse alpha").unwrap();
        app.wait_for("label:New conversation in alpha").unwrap();
        status(&mut app, 1, 0, 280);

        // 5. Seed sessions and verify relational alignment, flush pills, and hairline divider.
        press(&mut app, "label:Seed sessions");
        app.wait_for("text:Pinned task").unwrap();
        app.wait_for("text:Pin sub").unwrap();
        app.wait_for("text:Fix parser").unwrap();
        app.wait_for("text:Sub").unwrap();
        let assert_layout = |app: &nsh_testing::Headless, sidebar_width: f32| {
            let screen = app.screen();
            let nodes = screen.layout_nodes();
            let node = |sel: &str| {
                nodes
                    .iter()
                    .find(|n| n.id == screen.id(sel).unwrap())
                    .unwrap()
            };
            let nx = |sel: &str| node(sel).bounds.origin.x.0;
            let (conv_text, proj_x, alpha_btn) = (
                node("text:Conversations"),
                nx("text:Projects"),
                node("label:Collapse alpha"),
            );
            let alpha_x = nodes
                .iter()
                .find(|n| n.parent == alpha_btn.id && n.kind == nsh_core::ViewKind::Text)
                .unwrap()
                .bounds
                .origin
                .x
                .0;
            let (pin_child_x, alpha_conv_x, child_conv_x) = (
                nx("label:Open conversation Pin sub"),
                nx("text:Fix parser"),
                nx("label:Open conversation Sub"),
            );
            assert!(
                alpha_x > proj_x
                    && pin_child_x > alpha_btn.bounds.origin.x.0
                    && child_conv_x > alpha_conv_x
                    && child_conv_x > pin_child_x
            );

            let conv_row = nodes.iter().find(|n| n.id == conv_text.parent).unwrap();
            let conv_bottom = conv_row.bounds.origin.y.0 + conv_row.bounds.size.height.0;
            let list_top = node("label:Conversations").bounds.origin.y.0;
            let div = nodes
                .iter()
                .find(|n| {
                    n.parent == conv_row.parent
                        && (n.bounds.size.height.0 - 1.0).abs() <= 0.1
                        && n.bounds.origin.y.0 >= conv_bottom
                        && n.bounds.origin.y.0 <= list_top
                })
                .expect("expected 1px hairline divider");
            let top_gap = div.bounds.origin.y.0 - conv_bottom;
            let bot_gap = list_top - (div.bounds.origin.y.0 + div.bounds.size.height.0);
            assert!(top_gap > 0.0, "Divider must sit below Conversations row");
            for (a, b, msg) in [
                (nx("text:Pinned"), proj_x, "Pinned x"),
                (nx("text:Pinned task"), proj_x, "Pinned task x"),
                (alpha_conv_x, alpha_x, "Child conv title x"),
                (
                    nx("label:Open conversation Fix parser"),
                    alpha_btn.bounds.origin.x.0,
                    "Flush",
                ),
                (
                    nx("role:button[Add project]"),
                    nx("label:New conversation in alpha"),
                    "Trailing",
                ),
                (div.bounds.origin.x.0, 0.0, "Divider x=0"),
                (div.bounds.size.width.0, sidebar_width, "Divider width"),
                (top_gap, bot_gap, "Divider symmetric clearance"),
            ] {
                approx(a, b, msg);
            }
        };
        assert_layout(&app, 280.0);
        press(&mut app, "label:Narrow sidebar");
        status(&mut app, 1, 0, 192);
        assert_layout(&app, 192.0);
        press(&mut app, "label:Narrow sidebar");
        status(&mut app, 1, 0, 280);

        // 5b. Projects vs Recent section switching across en / zh-CN / zh-TW.
        press(&mut app, "role:tab[Time]");
        app.wait_for("text:Recent").unwrap();
        for s in [
            "text:Today",
            "text:Yesterday",
            "text:Earlier",
            "role:button[Add project]",
        ] {
            assert!(!app.screen().matches(s).unwrap());
        }
        let s = app.screen();
        let nodes = s.layout_nodes();
        let x_of = |sel| {
            nodes
                .iter()
                .find(|n| n.id == s.id(sel).unwrap())
                .unwrap()
                .bounds
                .origin
                .x
                .0
        };
        approx(x_of("text:Fix parser"), x_of("text:Recent"), "Recent x");
        for (locale, shown, tab, after) in [
            ("zh-CN", "text:最近", "role:tab[项目]", "text:项目"),
            ("zh-TW", "text:專案", "role:tab[時間]", "text:最近"),
            ("en", "text:Recent", "role:tab[Project]", "text:Projects"),
        ] {
            press(&mut app, "label:Cycle locale");
            app.wait_for(&format!("text:locale:{locale}")).unwrap();
            app.wait_for(shown).unwrap();
            press(&mut app, tab);
            app.wait_for(after).unwrap();
        }

        // 6. Already-active project is idempotent and uncollapses a collapsed group.
        press(&mut app, "label:Collapse alpha");
        app.wait_for("label:Expand alpha").unwrap();
        pick_folder(&mut app, "alpha");
        app.wait_for("label:Collapse alpha").unwrap();
        status(&mut app, 1, 0, 280);

        // 7. Archived project prompts Restore ModalDialog; Escape & Cancel skip, Restore restores.
        for dismiss in [None, Some("role:button[Cancel]")] {
            pick_folder(&mut app, "legacy");
            app.wait_for("text:Restore “Legacy”?").unwrap();
            match dismiss {
                Some(sel) => press(&mut app, sel),
                None => app.press_key("escape").unwrap(),
            }
            app.wait_for("role:button[Add project]").unwrap();
            assert!(!app.screen().matches("text:Restore “Legacy”?").unwrap());
            status(&mut app, 1, 0, 280);
        }
        pick_folder(&mut app, "legacy");
        app.wait_for("text:Restore “Legacy”?").unwrap();
        press(&mut app, "role:button[Restore]");
        app.wait_for("label:Collapse Legacy").unwrap();
        status(&mut app, 1, 1, 280);
    }

    #[test]
    fn provider_catalog_grouping_flat_search_and_empty_shortlist_navigation() {
        let mut app = fixture("models-settings.tsx");
        app.set_viewport(Size::new(px(1120.0), px(900.0))).unwrap();
        press_all(
            &mut app,
            "?label:Add connection|^f3|?text:Popular|?label:Connect OpenAI|?text:API key · ChatGPT sign-in · Codex|?text:API key · Claude Code|?text:API key · Antigravity|!text:External agents|!label:Connect ChatGPT Subscription|!text:Browse all providers|!label:Connect Alibaba Cloud",
        );
        app.type_text("label:Search settings", "External agents")
            .unwrap();
        press_all(
            &mut app,
            "^enter|?id:settings-highlight-external-agents|^f2|label:Connect OpenAI|?text:Opening…",
        );
        for lc in [
            nsh_core::platform::Lifecycle::Background,
            nsh_core::platform::Lifecycle::Active,
        ] {
            app.set_environment("lc", |e| e.lifecycle = lc).unwrap();
        }
        press_all(&mut app, "^f2|?role:tablist[Connection method]");
        app.type_text("label:API key", "sk-hidden").unwrap();
        press_all(
            &mut app,
            "role:tab[ChatGPT sign-in]|?text:Account restriction risk|text:Advanced|!label:Base URL|^escape|role:tab[API key]",
        );
        assert_eq!(app.screen().input_text("label:API key").unwrap(), Some(""));
        let tabs_id = app.screen().id("role:tablist[Connection method]").unwrap();
        press_all(
            &mut app,
            "role:tab[Codex]|?role:switch[Codex]|?text:Disabled|!label:API key|!label:Save connection",
        );
        assert_eq!(
            app.screen().id("role:tablist[Connection method]").unwrap(),
            tabs_id
        );
        let codex_callout = app
            .screen()
            .layout("text:/native full-access mode/")
            .unwrap()
            .unwrap()
            .bounds;
        let codex_switch = app
            .screen()
            .layout("role:switch[Codex]")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            codex_switch.origin.y - (codex_callout.origin.y + codex_callout.size.height) < px(60.0),
            "unexpected ghost gap between warning callout and Codex card"
        );
        press_all(
            &mut app,
            "^f11|role:switch[Codex]|?role:alertdialog[Enable Codex]|role:checkbox[I understand and accept the external agent permissions]|text:Confirm permissions and enable|?text:Retry|?role:tab[Codex]|^f11|text:Retry|?role:switch[Codex]|role:tab[ChatGPT sign-in]|?text:Account restriction risk|?text:OpenAI|!label:Save connection|text:Save and sign in|?role:alertdialog[ChatGPT sign-in]|?role:checkbox[I understand the account risk]",
        );
        assert!(
            !app.screen()
                .enabled("role:alertdialog[ChatGPT sign-in] >> text:Save and sign in")
                .unwrap()
        );
        app.press("role:checkbox[I understand the account risk]")
            .unwrap();
        assert!(
            app.screen()
                .enabled("role:alertdialog[ChatGPT sign-in] >> text:Save and sign in")
                .unwrap()
        );
        press_all(
            &mut app,
            "^escape|!role:alertdialog[ChatGPT sign-in]|?text:Account restriction risk|^escape|?text:Popular|!label:Search providers|label:Add connection|?label:Search providers|?text:Popular|?text:Custom & local|?text:All providers|?label:Connect OpenAI Chat Completions|?text:Local runtime · Cloud API key|?label:Connect Alibaba Cloud|!label:Connect Ollama Cloud|!text:Alibaba Coding Plan|!text:MiniMax 中国站",
        );
        assert!(!app.screen().selected("label:Connect OpenAI").unwrap());
        press_all(
            &mut app,
            "label:Connect Alibaba Cloud|?label:Endpoint & plan",
        );
        app.type_text("label:API key", "sk-keep-me").unwrap();
        press_all(
            &mut app,
            "label:Endpoint & plan|text:Coding Plan (China)|?text:Alibaba Cloud",
        );
        assert_eq!(
            app.screen().input_text("label:API key").unwrap(),
            Some("sk-keep-me")
        );
        press_all(
            &mut app,
            "label:Back from connection settings|text:Discard changes|~qwen|?label:Connect Alibaba Cloud|!text:Popular|!text:Custom & local|!text:All providers|~chatgpt|label:Connect OpenAI|?text:Account restriction risk|label:Back from connection settings|~claude code|label:Connect Anthropic|role:switch[Claude Code]|?role:alertdialog[Enable Claude Code]|role:checkbox[I understand and accept the external agent permissions]|text:Confirm permissions and enable|?text:External agents|?role:switch[Claude Code]|!text:Popular|label:Add connection|?label:Search providers|?text:Connected|~zzzz-missing|?text:No matching providers.",
        );
        let sid = app.screen().id("label:Search providers").unwrap();
        let before = app.screen().commands().len();
        press_all(&mut app, "label:Clear search|?text:Popular");
        assert!(
            app.screen().commands()[before..]
                .iter()
                .any(|(id, c)| *id == sid && matches!(c, nsh_core::Command::Focus))
        );
        press_all(&mut app, "label:Connect Anthropic|?label:API key");
    }

    #[test]
    fn sidebar_relative_time_shares_trailing_slot_without_layout_shift() {
        let mut registry = crate::bindings::ui_registry();
        registry.value("host", || Instance::new(CompletionHost));
        let sets = vec![nsh_base::registry(), registry];
        let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
            entry: std::path::Path::new("tests/fixtures/sidebar-relative-time.tsx")
                .canonicalize()
                .unwrap(),
            minify: false,
            split: false,
            ui_sets: sets
                .iter()
                .flat_map(nsh_core::element::Registry::sets)
                .map(Into::into)
                .collect(),
            asset_root_from: Some(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."),
            ),
            ..Default::default()
        })
        .unwrap();
        let clock = nsh_core::time::Clock::manual(
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_760_000_040),
        );
        let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig {
            viewport: Size::new(px(192.0), px(680.0)),
            environment: Environment {
                os: Os::MacOs,
                ..Environment::default()
            },
            clock,
            ui_sets: sets,
            ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
        })
        .unwrap();
        let bounds_of = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .bounds
        };
        let assert_no_overlap =
            |app: &nsh_testing::Headless, preceding_sel: &str, time_label: &str| {
                let preceding = bounds_of(app, preceding_sel);
                let time = bounds_of(app, &format!("text:{time_label}"));
                assert!(time.size.width.0 > 0.0, "{time_label} has zero width");
                assert!(
                    preceding.origin.x.0 + preceding.size.width.0 < time.origin.x.0,
                    "{time_label} overlaps {preceding_sel}: preceding={preceding:?}, time={time:?}"
                );
            };

        let title_caption = "Pinned caption alignment check";
        let title_59m = "Investigate trailing timestamp alignment on narrow desktop sidebar rows";
        let title_11mo = "Audit eleven month relative timestamp width and truncation boundary";
        let open_caption = format!("label:Open conversation {title_caption}");
        let open_59m = format!("label:Open conversation {title_59m}");
        let open_11mo = format!("label:Open conversation {title_11mo}");
        let more_59m_sel = format!("label:Actions for {title_59m}");
        let open_selected = "label:Open conversation Selected annual roadmap review";

        app.wait_for("text:now").unwrap();
        app.wait_for("text:5m").unwrap();
        app.wait_for("text:59m").unwrap();
        app.wait_for("text:11mo").unwrap();
        app.wait_for("text:alpha-repo").unwrap();

        // Trailing-slot mutual exclusion: working, unread, selected, and bubbled waiting rows suppress timestamps.
        assert!(!app.screen().shows("17d"));
        assert!(!app.screen().shows("2h"));
        assert!(!app.screen().shows("1y"));
        assert!(!app.screen().shows("4h"));
        assert!(app.screen().matches("label:Working").unwrap());
        assert!(app.screen().shows("Waiting for you"));

        // Every project-grouped row reserves the exact same indented title slot regardless of
        // trailing state, keeps readable width alongside #7242's project/nested indentation at
        // 192pt, and keeps timestamps clear of both titles and desktopCaption() on one right edge.
        let text_pinned_idle = bounds_of(&app, &format!("text:{title_caption}"));
        let text_59m_idle = bounds_of(&app, &format!("text:{title_59m}"));
        let open_59m_idle = bounds_of(&app, &open_59m);
        let open_bubble_idle = bounds_of(&app, "label:Open conversation Waiting helper task");
        let text_caption_idle = bounds_of(&app, "text:alpha-repo");
        assert!(text_pinned_idle.origin.x < text_59m_idle.origin.x);
        assert!(open_59m_idle.origin.x < open_bubble_idle.origin.x);
        assert!(text_59m_idle.size.width.0 > 0.0);
        for selector in [
            format!("text:{title_11mo}"),
            "text:Unread release checklist review".into(),
            "text:Running integration suite now".into(),
            "text:Selected annual roadmap review".into(),
        ] {
            let bounds = bounds_of(&app, &selector);
            assert_eq!(bounds.origin.x, text_59m_idle.origin.x);
            assert_eq!(bounds.size.width, text_59m_idle.size.width);
        }
        assert_no_overlap(&app, &format!("text:{title_59m}"), "59m");
        assert_no_overlap(&app, &format!("text:{title_11mo}"), "11mo");
        assert_no_overlap(&app, "text:alpha-repo", "5m");
        let right_59m = {
            let b = bounds_of(&app, "text:59m");
            b.origin.x.0 + b.size.width.0
        };
        let right_11mo = {
            let b = bounds_of(&app, "text:11mo");
            b.origin.x.0 + b.size.width.0
        };
        assert_eq!(right_59m, right_11mo);

        // Hovering swaps timestamp to More with zero horizontal shift on titles and desktopCaption().
        app.hover(&open_caption).unwrap();
        assert!(!app.screen().shows("5m"));
        assert_eq!(bounds_of(&app, "text:alpha-repo"), text_caption_idle);

        app.hover(&open_59m).unwrap();
        app.wait_for("text:5m").unwrap();
        assert!(!app.screen().shows("59m"));
        assert_eq!(bounds_of(&app, &format!("text:{title_59m}")), text_59m_idle);

        // Keyboard focus-within reveals More and hides the timestamp across both row Tab stops.
        app.hover("label:New conversation").unwrap();
        app.wait_for("text:59m").unwrap();
        let more_opacity = |app: &nsh_testing::Headless| {
            app.screen()
                .view_style(&more_59m_sel)
                .unwrap()
                .unwrap()
                .opacity
        };
        assert_eq!(more_opacity(&app), 0.0);
        let mut reached = false;
        for _ in 0..32 {
            app.press_key("tab").unwrap();
            if more_opacity(&app) == 1.0 {
                reached = true;
                break;
            }
        }
        assert!(reached, "Tab never reached {more_59m_sel}");
        assert!(!app.screen().shows("59m"));
        assert_eq!(bounds_of(&app, &format!("text:{title_59m}")), text_59m_idle);
        app.press_key("tab").unwrap();
        assert_eq!(more_opacity(&app), 1.0);
        assert!(!app.screen().shows("59m"));
        app.press_key("tab").unwrap();
        assert_eq!(more_opacity(&app), 0.0);
        app.wait_for("text:59m").unwrap();

        // Transitioning a row through unread -> working -> idle keeps title bounds invariant.
        for patch in [
            serde_json::json!({ "id": "idle-59m", "hasUnread": true }),
            serde_json::json!({ "id": "idle-59m", "activity": "working" }),
        ] {
            app.send_host_event("set-row-state", patch).unwrap();
            assert!(app.settle());
            assert!(!app.screen().shows("59m"));
            assert_eq!(bounds_of(&app, &format!("text:{title_59m}")), text_59m_idle);
        }
        app.send_host_event(
            "set-row-state",
            serde_json::json!({ "id": "idle-59m", "activity": "idle", "hasUnread": false }),
        )
        .unwrap();
        app.wait_for("text:59m").unwrap();
        assert_eq!(bounds_of(&app, &format!("text:{title_59m}")), text_59m_idle);

        // Selection swaps the trailing slot between rows, and JSON catalogs localize < 1m labels.
        app.press("label:Open conversation Fresh quick check")
            .unwrap();
        app.wait_for("text:1y").unwrap();
        assert!(!app.screen().shows("now"));
        app.press(open_selected).unwrap();
        app.wait_for("text:now").unwrap();
        let locale_now = [
            ("zh-CN", "刚刚"),
            ("zh-TW", "剛剛"),
            ("ja", "今"),
            ("ko", "방금"),
            ("de", "jetzt"),
            ("es", "ahora"),
            ("fr", "<1m"),
            ("it", "ora"),
            ("pt-BR", "agora"),
            ("ru", "сейч."),
            ("en", "now"),
        ];
        for (locale, expected) in locale_now {
            app.send_host_event("locale", serde_json::json!(locale))
                .unwrap();
            app.wait_for(&format!("text:{expected}")).unwrap();
            assert_no_overlap(&app, "text:Fresh quick check", expected);
        }

        // Enlarged text scales (in-app 1.3x and OS accessibility 1.5x) keep trailing timestamps
        // clear of titles and captions with zero hover shift.
        for (name, scale) in [("large-text", 1.3_f32), ("os-accessibility-text", 1.5_f32)] {
            app.set_environment(name, |env| env.font_scale = scale)
                .unwrap();
            assert!(app.settle());
            for (locale, expected) in locale_now {
                app.send_host_event("locale", serde_json::json!(locale))
                    .unwrap();
                app.wait_for(&format!("text:{expected}")).unwrap();
                assert_no_overlap(&app, "text:Fresh quick check", expected);
            }
            let text_11mo_scaled = bounds_of(&app, &format!("text:{title_11mo}"));
            assert!(text_11mo_scaled.size.width.0 > 0.0);
            assert_no_overlap(&app, &format!("text:{title_11mo}"), "11mo");
            assert_no_overlap(&app, "text:alpha-repo", "5m");
            app.hover(&open_11mo).unwrap();
            assert!(!app.screen().shows("11mo"));
            assert_eq!(
                bounds_of(&app, &format!("text:{title_11mo}")),
                text_11mo_scaled
            );
            app.hover("label:New conversation").unwrap();
        }
        app.set_environment("default-text", |env| env.font_scale = 1.0)
            .unwrap();
        assert!(app.settle());

        // Single shared clock ticks on minute boundaries in active and visible-unfocused
        // (Inactive) windows, pauses in Background, and catches up on return.
        app.fast_forward(std::time::Duration::from_secs(60))
            .unwrap();
        app.wait_for("text:1m").unwrap();
        app.wait_for("text:6m").unwrap();
        app.wait_for("text:1h").unwrap();

        app.set_environment("inactive", |env| {
            env.lifecycle = nsh_core::platform::Lifecycle::Inactive;
        })
        .unwrap();
        app.fast_forward(std::time::Duration::from_secs(60))
            .unwrap();
        app.wait_for("text:2m").unwrap();
        app.wait_for("text:7m").unwrap();

        app.set_environment("background", |env| {
            env.lifecycle = nsh_core::platform::Lifecycle::Background;
        })
        .unwrap();
        app.fast_forward(std::time::Duration::from_secs(300))
            .unwrap();
        assert!(app.screen().shows("7m"));
        assert!(!app.screen().shows("12m"));

        app.set_environment("active", |env| {
            env.lifecycle = nsh_core::platform::Lifecycle::Active;
        })
        .unwrap();
        app.wait_for("text:12m").unwrap();
    }

    #[test]
    fn connection_models_stage_batches_and_bound_large_catalogs() {
        let viewport = Size::new(px(1040.0), px(900.0));
        let mut app = fixture("connection-models.tsx");
        app.set_viewport(viewport).unwrap();
        app.wait_for("label:Edit connection OpenRouter").unwrap();
        app.press("label:Edit connection OpenRouter").unwrap();
        app.wait_for("text:3 of 15 enabled").unwrap();
        app.wait_for("label:Search models").unwrap();
        app.wait_for("label:Advanced connection settings").unwrap();
        app.wait_for("text:Delete connection").unwrap();

        let bounds_of = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .bounds
        };
        let search = bounds_of(&app, "label:Search models");
        let models_list = bounds_of(&app, "label:Models");
        let advanced = bounds_of(&app, "label:Advanced connection settings");
        let delete = bounds_of(&app, "text:Delete connection");
        assert!(search.origin.y + search.size.height <= models_list.origin.y);
        assert!(models_list.origin.y + models_list.size.height <= advanced.origin.y);
        assert!(delete.origin.y + delete.size.height <= viewport.height);

        // Changing query while keeping >8 matches resets the mounted <List> scroll position to top.
        let scroll_reset_count = |app: &nsh_testing::Headless| {
            app.screen()
                .commands()
                .iter()
                .filter(|(_, cmd)| {
                    matches!(
                        cmd,
                        nsh_core::Command::ScrollTo {
                            y,
                            animated: false,
                            ..
                        } if y.0 == 0.0
                    )
                })
                .count()
        };
        let scroll_before = scroll_reset_count(&app);
        app.type_text("label:Search models", "openai").unwrap();
        app.wait_for("text:3 of 15 enabled · 14 matching").unwrap();
        assert!(scroll_reset_count(&app) > scroll_before);
        app.press_key("escape").unwrap();
        app.wait_for("text:3 of 15 enabled").unwrap();

        // Filtering to zero matches shows Clear search, resets cleanly, and restores search focus.
        app.type_text("label:Search models", "no-such-model")
            .unwrap();
        app.wait_for("text:No matching models.").unwrap();
        let search_id = app.screen().id("label:Search models").unwrap();
        let focus_count = |app: &nsh_testing::Headless| {
            app.screen()
                .commands()
                .iter()
                .filter(|(id, cmd)| *id == search_id && matches!(cmd, nsh_core::Command::Focus))
                .count()
        };
        let focus_before = focus_count(&app);
        app.press("label:Clear search").unwrap();
        app.wait_for("text:3 of 15 enabled").unwrap();
        app.wait_for("role:switch[openai/model-01]").unwrap();
        assert!(focus_count(&app) > focus_before);

        // Multi-model toggles stage locally with zero mutations; Cancel reverts immediately.
        app.press("role:switch[openai/model-01]").unwrap();
        app.press("role:switch[openai/model-03]").unwrap();
        app.wait_for("text:Unsaved model selection changes.")
            .unwrap();
        assert!(app.screen().matches("text:updates:0").unwrap());
        app.press("label:Discard model selection changes").unwrap();
        assert!(app.settle());
        assert!(
            !app.screen()
                .matches("text:Unsaved model selection changes.")
                .unwrap()
        );
        assert_eq!(
            app.screen()
                .accessibility_state("role:switch[openai/model-01]")
                .unwrap()
                .checked,
            Some(nsh_core::Checked::True)
        );

        // Batch Disable all + Back/Escape discard guard keeps edits when cancelled.
        app.press("label:Disable all").unwrap();
        app.wait_for("text:0 of 15 enabled").unwrap();
        app.press("label:Back from connection settings").unwrap();
        app.wait_for("role:alertdialog[Discard unsaved changes?]")
            .unwrap();
        app.press("text:Keep editing").unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches("role:alertdialog").unwrap());
        app.wait_for("text:0 of 15 enabled").unwrap();
        // First Escape blurs the restored search input; next Escape prompts discard; final Escape keeps editing.
        app.press_key("escape").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for("role:alertdialog[Discard unsaved changes?]")
            .unwrap();
        app.press_key("escape").unwrap();
        assert!(app.settle());
        assert!(!app.screen().matches("role:alertdialog").unwrap());
        app.wait_for("text:0 of 15 enabled").unwrap();

        // Advanced page explains staged model selection changes when only models are dirty.
        app.press("label:Advanced connection settings").unwrap();
        app.wait_for("text:Advanced request JSON").unwrap();
        app.wait_for("text:Unsaved model selection changes.")
            .unwrap();
        app.wait_for("label:Discard model selection changes")
            .unwrap();
        app.press("label:Back from connection settings").unwrap();
        app.wait_for("label:Search models").unwrap();

        // Enable all, uncheck a discovered model and the manual model, commit in 1 update.
        app.press("label:Enable all").unwrap();
        app.wait_for("text:15 of 15 enabled").unwrap();
        app.press("role:switch[openai/model-01]").unwrap();
        app.wait_for("text:14 of 15 enabled").unwrap();
        app.type_text("label:Search models", "custom/local-model")
            .unwrap();
        app.wait_for("text:14 of 15 enabled · 1 matching").unwrap();
        app.press("label:Disable matching").unwrap();
        app.wait_for("text:13 of 15 enabled · 1 matching").unwrap();
        assert!(app.screen().matches("text:updates:0").unwrap());

        app.press("label:Save connection").unwrap();
        app.wait_for("text:updates:1;enabled:13;manualKept:true")
            .unwrap();
        assert!(
            !app.screen()
                .matches("text:Unsaved model selection changes.")
                .unwrap()
        );

        // Stale-revision failure on models-only save swaps Cancel to Discard changes (reload) and recovers.
        app.press("label:Simulate external update").unwrap();
        app.press("role:switch[custom/local-model]").unwrap();
        app.wait_for("label:Discard model selection changes")
            .unwrap();
        app.press("label:Save connection").unwrap();
        app.wait_for("text:These settings changed elsewhere. Reload before saving again.")
            .unwrap();
        app.wait_for("label:Discard changes and reload").unwrap();
        assert!(
            !app.screen()
                .matches("label:Discard model selection changes")
                .unwrap()
        );
        app.press("label:Discard changes and reload").unwrap();
        assert!(app.settle());
        assert!(
            !app.screen()
                .matches("text:These settings changed elsewhere. Reload before saving again.")
                .unwrap()
        );
        app.press("role:switch[custom/local-model]").unwrap();
        app.press("label:Save connection").unwrap();
        app.wait_for("text:updates:2;enabled:14;manualKept:true")
            .unwrap();

        // Terminal idiom stays usable and supports search + batch staging.
        let mut tui = headless_fixture_in(
            "tests/fixtures/connection-models.tsx",
            Size::new(px(640.0), px(480.0)),
            nsh_core::platform::Idiom::Terminal,
        );
        tui.wait_for("label:Edit connection OpenRouter").unwrap();
        tui.press("label:Edit connection OpenRouter").unwrap();
        tui.wait_for("text:3 of 15 enabled").unwrap();
        tui.press("label:Disable all").unwrap();
        tui.wait_for("text:0 of 15 enabled").unwrap();
        tui.press("label:Save connection").unwrap();
        tui.wait_for("text:updates:1;enabled:0;manualKept:true")
            .unwrap();
    }

    #[test]
    fn connection_create_ux_declutters_form_toggles_reveal_and_submits_on_enter() {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        let mut app = headless_fixture(
            "tests/fixtures/connection-create.tsx",
            Size::new(px(900.0), px(760.0)),
        );
        type ObservedInputs = Arc<Mutex<HashMap<nsh_core::NodeId, (bool, bool, String)>>>;
        let inputs: ObservedInputs = Arc::new(Mutex::new(HashMap::new()));
        let seen = inputs.clone();
        app.observe(move |_, batch| {
            let mut map = seen.lock().unwrap();
            for item in &batch.items {
                if let nsh_core::MountItem::Input { id, config } = item {
                    map.insert(
                        *id,
                        (config.secure, config.auto_focus, config.placeholder.clone()),
                    );
                }
            }
        });
        let input_state = |app: &nsh_testing::Headless, selector: &str| {
            let id = app.screen().id(selector).unwrap();
            inputs.lock().unwrap().get(&id).cloned().unwrap()
        };

        // 1. Existing connection (edit-mode): shows Connection enabled and does not steal focus.
        app.wait_for("label:Edit connection Existing OpenAI")
            .unwrap();
        app.press("label:Edit connection Existing OpenAI").unwrap();
        app.wait_for("role:switch[Connection enabled]").unwrap();
        let (secure, auto_focus, _) = input_state(&app, "label:API key");
        assert!(secure, "API key starts masked in edit-mode");
        assert!(!auto_focus, "edit-mode must not steal focus to API key");
        let (_, base_auto_focus, base_placeholder) = input_state(&app, "label:Base URL");
        assert!(
            !base_auto_focus,
            "edit-mode must not steal focus to Base URL"
        );
        assert_eq!(base_placeholder, "https://api.openai.com/v1");

        // Pressing Enter in clean edit-mode does not trigger a redundant save.
        app.submit("label:API key").unwrap();
        assert!(app.settle());
        assert!(app.screen().shows("stats:0:0:0"));

        // 2. Plan-mode provider (create-mode): keeps main SettingsSection visible for Endpoint & plan
        // even when no API key or custom endpoint input is present, while hiding Connection enabled.
        app.press_key("f5").unwrap();
        app.wait_for("label:Connect OpenCode").unwrap();
        app.press("label:Connect OpenCode").unwrap();
        app.wait_for("label:Endpoint & plan").unwrap();
        assert!(
            !app.screen()
                .matches("role:switch[Connection enabled]")
                .unwrap(),
            "create-mode must hide Connection enabled on plan-mode providers"
        );

        // 3. Custom-endpoint-only provider (create-mode): auto-focuses Base URL with https://… placeholder
        // and submits on Enter.
        app.press_key("f5").unwrap();
        app.wait_for("label:Connect Local Endpoint").unwrap();
        app.press("label:Connect Local Endpoint").unwrap();
        app.wait_for("label:Base URL").unwrap();
        assert!(
            !app.screen()
                .matches("role:switch[Connection enabled]")
                .unwrap()
        );
        let (_, local_base_focus, local_placeholder) = input_state(&app, "label:Base URL");
        assert!(
            local_base_focus,
            "custom-endpoint-only provider auto-focuses Base URL in create-mode"
        );
        assert_eq!(local_placeholder, "https://…");
        app.type_text("label:Base URL", "https://local.example/v1")
            .unwrap();
        app.submit("label:Base URL").unwrap();
        app.wait_for("text:stats:1:0:0").unwrap();
        app.wait_for("role:switch[Connection enabled]").unwrap();

        // 4. Multi-method API-key + OAuth provider (create-mode): auto-focuses API key on initial open,
        // hides empty section on OAuth-only variant, does NOT yank focus when switching tabs back to API key,
        // and reveal toggle + Enter save work cleanly.
        app.press_key("f5").unwrap();
        app.wait_for("label:Connect OpenAI").unwrap();
        app.press("label:Connect OpenAI").unwrap();
        app.wait_for("label:API key").unwrap();
        assert!(
            !app.screen()
                .matches("role:switch[Connection enabled]")
                .unwrap(),
            "create-mode must hide Connection enabled"
        );
        let (create_secure, create_focus, _) = input_state(&app, "label:API key");
        assert!(create_secure, "API key starts masked");
        assert!(
            create_focus,
            "create-mode auto-focuses API key on initial open"
        );
        let (_, openai_base_focus, _) = input_state(&app, "label:Base URL");
        assert!(
            !openai_base_focus,
            "Base URL does not steal auto-focus when API key is present"
        );

        // Switching to the interactive OAuth-only tab hides Connection enabled with no empty section.
        app.press("role:tab[ChatGPT sign-in]").unwrap();
        app.wait_for("text:Not signed in").unwrap();
        app.wait_for("label:Advanced connection settings").unwrap();
        assert!(
            !app.screen()
                .matches("role:switch[Connection enabled]")
                .unwrap(),
            "create-mode must hide Connection enabled on OAuth variant"
        );
        assert!(
            !app.screen().matches("label:API key").unwrap(),
            "OAuth-only variant has no API key input"
        );
        let account_bottom = {
            let id = app.screen().id("text:Not signed in").unwrap();
            let bounds = app
                .screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.id == id)
                .unwrap()
                .bounds;
            bounds.origin.y + bounds.size.height
        };
        let advanced_top = {
            let id = app
                .screen()
                .id("label:Advanced connection settings")
                .unwrap();
            app.screen()
                .layout_nodes()
                .into_iter()
                .find(|n| n.id == id)
                .unwrap()
                .bounds
                .origin
                .y
        };
        let empty_between = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter(|n| {
                n.bounds.origin.y >= account_bottom
                    && n.bounds.origin.y <= advanced_top
                    && n.bounds.size.height == px(0.0)
            })
            .count();
        assert_eq!(
            empty_between, 0,
            "interactive-only create-mode must not render an empty SettingsSection"
        );

        // Switching Connection method tabs back to API key must NOT steal focus from <Tabs>.
        app.press("role:tab[API key]").unwrap();
        app.wait_for("label:API key").unwrap();
        let (reopened_secure, reopened_focus, _) = input_state(&app, "label:API key");
        assert!(reopened_secure, "API key starts masked after tab switch");
        assert!(
            !reopened_focus,
            "switching Connection method tabs back to API key must not yank focus from Tabs"
        );

        // Clicking Reveal on an empty field works; clearing while focused stays revealed;
        // blurring while empty re-masks.
        app.wait_for("label:Reveal API key").unwrap();
        assert!(!app.screen().selected("label:Reveal API key").unwrap());
        app.press("label:Reveal API key").unwrap();
        app.wait_for("label:Hide API key").unwrap();
        assert!(app.screen().selected("label:Hide API key").unwrap());
        assert!(
            !input_state(&app, "label:API key").0,
            "reveal unmasks empty input"
        );
        app.type_text("label:API key", "sk-typo").unwrap();
        app.press_key("mod+a").unwrap();
        app.press_key("backspace").unwrap();
        assert!(app.settle());
        assert!(
            app.screen().matches("label:Hide API key").unwrap()
                && !input_state(&app, "label:API key").0,
            "clearing a revealed masked field while focused must not re-mask mid-edit"
        );
        app.type_text("label:Base URL", "").unwrap();
        app.wait_for("label:Reveal API key").unwrap();
        assert!(
            input_state(&app, "label:API key").0,
            "blurring an empty revealed field re-masks it"
        );

        // Type API key, toggle reveal on -> off -> on, then submit via Enter.
        app.type_text("label:API key", "sk-live-secret").unwrap();
        app.press("label:Reveal API key").unwrap();
        app.wait_for("label:Hide API key").unwrap();
        assert!(
            !input_state(&app, "label:API key").0,
            "reveal unmasks input"
        );

        app.press("label:Hide API key").unwrap();
        app.wait_for("label:Reveal API key").unwrap();
        assert!(input_state(&app, "label:API key").0, "hide re-masks input");

        app.press("label:Reveal API key").unwrap();
        app.wait_for("label:Hide API key").unwrap();
        assert!(!input_state(&app, "label:API key").0);

        // Press Enter in API key to save the new connection; reveal resets and Connection enabled appears.
        app.submit("label:API key").unwrap();
        app.wait_for("text:stats:2:0:1").unwrap();
        app.wait_for("role:switch[Connection enabled]").unwrap();
        app.wait_for("label:Reveal API key").unwrap();
        assert!(
            input_state(&app, "label:API key").0,
            "reveal toggle must reset to masked after save"
        );

        // 5. ConnectionAdvanced: Enter submits Connection name (edit-mode) and Connection ID (create-mode).
        app.press("label:Advanced connection settings").unwrap();
        app.wait_for("label:Connection name").unwrap();
        assert!(
            app.submit("label:Connection ID").is_err(),
            "readonly Connection ID in edit-mode must not submit"
        );
        app.type_text("label:Connection name", " Updated").unwrap();
        app.submit("label:Connection name").unwrap();
        app.wait_for("text:stats:2:1:1").unwrap();

        app.press_key("f5").unwrap();
        app.wait_for("label:Connect Local Endpoint").unwrap();
        app.press("label:Connect Local Endpoint").unwrap();
        app.wait_for("label:Advanced connection settings").unwrap();
        app.press("label:Advanced connection settings").unwrap();
        app.wait_for("label:Connection ID").unwrap();
        app.type_text("label:Connection ID", "-custom").unwrap();
        app.submit("label:Connection ID").unwrap();
        app.wait_for("text:stats:3:1:1").unwrap();
    }

    #[test]
    fn usage_limits_layouts_popover_and_settings_below() {
        let mut app = headless_fixture_in(
            "tests/fixtures/usage-limits.tsx",
            Size::new(px(640.0), px(960.0)),
            nsh_core::platform::Idiom::Desktop,
        );
        let bounds = |app: &nsh_testing::Headless, sel: &str| {
            app.screen().layout(sel).unwrap().unwrap().bounds
        };
        let near = |a: Points, b: Points, tol: f32| (a.0 - b.0).abs() <= tol;
        let bar_for_pct = |app: &nsh_testing::Headless, pct_sel: &str| {
            let pct_id = app.screen().id(pct_sel).unwrap();
            let nodes = app.screen().layout_nodes();
            let pct_pos = nodes.iter().position(|n| n.id == pct_id).unwrap();
            let grid_id = nodes[pct_pos].parent;
            nodes[..pct_pos]
                .iter()
                .rev()
                .find(|n| n.parent == grid_id)
                .unwrap()
                .bounds
        };
        app.wait_for("text:Gemini Models").unwrap();

        let (group, five_h, pct_88, reset_2h) = (
            bounds(&app, "text:Gemini Models"),
            bounds(&app, "text:5 hr >> nth=0"),
            bounds(&app, "text:88%"),
            bounds(&app, "text:2h"),
        );
        let bar = bar_for_pct(&app, "text:88%");
        assert!(near(bar.size.width, px(180.0), 1.5));
        assert!(near(reset_2h.size.width, px(72.0), 1.5));
        assert!(group.origin.y < five_h.origin.y);
        assert!(near(group.origin.x, five_h.origin.x, 1.5));
        assert!(near(five_h.origin.y, reset_2h.origin.y, 1.5));
        assert!(five_h.origin.x < pct_88.origin.x && pct_88.origin.x < reset_2h.origin.x);
        assert!(near(
            bounds(&app, "text:Weekly").origin.x,
            five_h.origin.x,
            1.5
        ));
        let long_label = bounds(&app, "text:/^Enterprise Team/");
        assert!(long_label.size.width.0 <= 141.0);
        assert!(near(
            bounds(&app, "text:75%").origin.x,
            pct_88.origin.x,
            1.5
        ));
        assert!(near(
            bounds(&app, "text:Disabled").right(),
            reset_2h.right(),
            2.0
        ));
        assert!(near(
            bounds(&app, "text:-$12.5").right(),
            reset_2h.right(),
            2.0
        ));
        assert!(near(bounds(&app, "text:$5").right(), reset_2h.right(), 2.0));

        // Summary flex row: unclipped long values and wide label room aligned to the reset column.
        let long_credits = app
            .screen()
            .layout("text:1,234,567.89 credits")
            .unwrap()
            .unwrap();
        assert!(!long_credits.clipped);
        assert!(long_credits.bounds.size.width.0 > 128.0);
        assert!(near(long_credits.bounds.right(), reset_2h.right(), 2.0));
        let long_summary_label = bounds(&app, "text:/^Organizational Prepaid/");
        assert!(long_summary_label.size.width.0 > 340.0);
        let nine = app.screen().layout("text:$9").unwrap().unwrap();
        assert!(!nine.clipped);
        assert!(near(nine.bounds.right(), reset_2h.right(), 2.0));

        // Skeleton aligns with loaded columns and stays steady when data resolves.
        let skel_id = app
            .screen()
            .id("role:progressbar[Loading usage limits…]")
            .unwrap();
        let skel_cells: Vec<_> = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter(|n| n.parent == skel_id)
            .collect();
        assert_eq!(skel_cells.len(), 8);
        assert!(near(skel_cells[1].bounds.origin.x, bar.origin.x, 1.5));
        assert!(near(skel_cells[1].bounds.size.width, bar.size.width, 1.5));
        assert!(near(skel_cells[2].bounds.right(), pct_88.right(), 1.5));
        assert!(near(skel_cells[3].bounds.right(), reset_2h.right(), 1.5));

        app.press("role:button[Resolve usage]").unwrap();
        app.wait_for("text:60%").unwrap();
        let loaded_bar = bar_for_pct(&app, "text:60%");
        let loaded_pct = bounds(&app, "text:60%");
        let loaded_reset = bounds(&app, "text:4h");
        assert!(near(
            loaded_bar.origin.x,
            skel_cells[1].bounds.origin.x,
            1.5
        ));
        assert!(near(
            loaded_bar.size.width,
            skel_cells[1].bounds.size.width,
            1.5
        ));
        assert!(near(loaded_pct.right(), skel_cells[2].bounds.right(), 1.5));
        assert!(near(
            loaded_reset.right(),
            skel_cells[3].bounds.right(),
            1.5
        ));

        // SettingsRow / SettingsSwitch: top-aligned leading, flush no-leading Switch, click-through & preserved controls.
        let provider = bounds(&app, "text:Provider");
        assert!(near(
            bounds(&app, "label:Brand mark").center().y,
            provider.center().y,
            12.0
        ));
        assert!(near(group.origin.x, provider.origin.x, 1.5));
        let plain_x = bounds(&app, "text:Plain row").origin.x;
        assert!(near(
            bounds(&app, "text:Plain switch").origin.x,
            plain_x,
            1.5
        ));
        assert!(near(
            bounds(&app, "text:Plain credits").origin.x,
            plain_x,
            1.5
        ));

        app.hover("text:2h").unwrap();
        app.wait_for("text:/^Resets /").unwrap();
        app.press("text:2h").unwrap();
        app.press("text:/6k.*10k tokens/").unwrap();
        app.wait_for("text:Presses: 2").unwrap();

        let switch_id = app.screen().id("role:switch[Agent]").unwrap();
        let expanded_switch = bounds(&app, "id:agent-switch-row");
        app.press("role:switch[Agent]").unwrap();
        assert_eq!(app.screen().id("role:switch[Agent]").unwrap(), switch_id);
        assert!(bounds(&app, "id:agent-switch-row").size.height < expanded_switch.size.height);

        // Wide desktop viewport keeps bar capped at 180px and summary rows aligned to the reset column.
        let mut wide = headless_fixture_in(
            "tests/fixtures/usage-limits.tsx",
            Size::new(px(900.0), px(960.0)),
            nsh_core::platform::Idiom::Desktop,
        );
        wide.wait_for("text:Gemini Models").unwrap();
        assert!(near(
            bar_for_pct(&wide, "text:88%").size.width,
            px(180.0),
            1.5
        ));
        let wide_reset = bounds(&wide, "text:2h");
        assert!(near(
            bounds(&wide, "text:$5").right(),
            wide_reset.right(),
            2.0
        ));
        assert!(near(
            bounds(&wide, "text:$9").right(),
            wide_reset.right(),
            2.0
        ));

        // Narrow desktop viewport shrinks bar gracefully without clipping inside SettingsSection.
        let mut narrow = headless_fixture_in(
            "tests/fixtures/usage-limits.tsx",
            Size::new(px(460.0), px(960.0)),
            nsh_core::platform::Idiom::Desktop,
        );
        narrow.wait_for("text:Gemini Models").unwrap();
        let narrow_bar = bar_for_pct(&narrow, "text:88%");
        assert!(narrow_bar.size.width.0 >= 47.5 && narrow_bar.size.width.0 < 179.0);
        let narrow_section = bounds(&narrow, "id:usage-section");
        let narrow_pct = narrow.screen().layout("text:88%").unwrap().unwrap();
        let narrow_reset = narrow.screen().layout("text:2h").unwrap().unwrap();
        assert!(!narrow_pct.clipped && !narrow_reset.clipped);
        assert!(narrow_reset.bounds.right().0 <= narrow_section.right().0 + 0.5);

        // Real 12-row ComposerUsageLimits in 480px viewport fits inside available room above trigger.
        let mut popover_app = headless_fixture_in(
            "tests/fixtures/usage-limits.tsx",
            Size::new(px(640.0), px(480.0)),
            nsh_core::platform::Idiom::Desktop,
        );
        popover_app.wait_for("text:Gemini Models").unwrap();
        popover_app.press("role:button[Popover]").unwrap();
        popover_app.wait_for("text:7d 30%").unwrap();
        let trigger = bounds(&popover_app, "text:7d 30%");
        popover_app.press("text:7d 30%").unwrap();
        popover_app.wait_for("text:Model Group 1").unwrap();
        assert!(bounds(&popover_app, "text:Antigravity").origin.y.0 >= 0.0);
        assert!(bounds(&popover_app, "text:Model Group 1").bottom().0 < trigger.origin.y.0);
        assert!(
            popover_app
                .screen()
                .layout("text:Model Group 6")
                .unwrap()
                .unwrap()
                .clipped
        );

        // 80-column terminal: single-line rows, quantity, disabled, long-label truncation, and balance.
        let mut tui = headless_fixture_in(
            "tests/fixtures/usage-limits.tsx",
            Size::new(px(640.0), px(480.0)),
            nsh_core::platform::Idiom::Terminal,
        );
        tui.wait_for("text:88%").unwrap();
        assert!(
            !tui.screen()
                .layout("text:/6k.*10k tokens/")
                .unwrap()
                .unwrap()
                .clipped
        );
        assert!(
            !tui.screen()
                .layout("text:Disabled")
                .unwrap()
                .unwrap()
                .clipped
        );
        assert!(bounds(&tui, "text:Purchased credits").size.width.0 >= 100.0);
        let t_long = tui.screen().layout("text:23h 59m").unwrap().unwrap();
        assert!(!t_long.clipped && t_long.bounds.right().0 <= 640.0);
    }

    #[test]
    fn message_context_menu_copies_selection_across_chat_room_and_bot_replies() {
        const ASSISTANT_TEXT: &str = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron";
        const USER_TEXT: &str = "User first second third fourth";
        const ROOM_PLAIN_TEXT: &str = "Room one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";
        const ROOM_AGENT_PLAIN: &str = "Agent bold mercury venus earth mars jupiter saturn uranus neptune pluto ceres eris haumea makemake mercury venus earth mars jupiter saturn uranus neptune";
        const BOT_TEXT: &str = "Bot apple banana cherry date elderberry fig grape honeydew kiwi lemon mango nectarine orange papaya quince raspberry strawberry tangerine";

        let assert_excerpt =
            |copied: &str, expected_body: &str, other_bodies: &[&str], label: &str| {
                assert!(
                    !copied.trim().is_empty()
                        && expected_body.contains(copied)
                        && copied.len() < expected_body.len()
                        && other_bodies.iter().all(|other| !other.contains(copied)),
                    "{label}: expected fresh partial excerpt from target message, got {copied:?}"
                );
            };

        let mut app = headless_fixture(
            "tests/fixtures/selection-context-copy.tsx",
            Size::new(px(800.0), px(900.0)),
        );
        app.wait_for("text:/Alpha beta gamma/").unwrap();
        app.wait_for("text:User first second third fourth").unwrap();
        app.wait_for("text:/Room one two three/").unwrap();
        app.wait_for("text:/Agent bold mercury/").unwrap();
        app.wait_for("text:/Bot apple banana/").unwrap();

        // Without a selection, Room right-click offers only Copy message and copies the full body.
        app.right_click("text:/Room one two three/").unwrap();
        assert!(
            !app.screen()
                .matches("role:menuitem[Copy selection]")
                .unwrap()
        );
        app.press("role:menuitem[Copy message]").unwrap();
        assert_eq!(app.screen().clipboard(), Some(ROOM_PLAIN_TEXT));

        // Selecting part of a Room human plain message exposes Copy selection and copies only that excerpt,
        // while right-clicking an unselected sibling message must not expose Copy selection.
        app.drag(
            "text:/Room one two three/",
            nsh_core::geometry::point(px(-120.0), px(0.0)),
            Default::default(),
        )
        .unwrap();
        app.right_click("text:/Agent bold mercury/").unwrap();
        assert!(
            !app.screen()
                .matches("role:menuitem[Copy selection]")
                .unwrap()
        );
        app.press_key("escape").unwrap();

        // Click menu items through the pointer drag(0, 0) path so desktop selection_down
        // clears live selection on mouse-down before onSelect runs, exercising holdForMenu.
        let click_copy_selection = |app: &mut nsh_testing::Headless| {
            app.drag(
                "role:menuitem[Copy selection]",
                nsh_core::geometry::point(px(0.0), px(0.0)),
                Default::default(),
            )
            .unwrap();
        };

        app.right_click("text:/Room one two three/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        assert!(app.screen().matches("role:menuitem[Copy message]").unwrap());
        click_copy_selection(&mut app);
        let room_plain_sel = app.screen().clipboard().unwrap_or("").to_owned();
        assert_excerpt(
            &room_plain_sel,
            ROOM_PLAIN_TEXT,
            &[ROOM_AGENT_PLAIN, BOT_TEXT, ASSISTANT_TEXT, USER_TEXT],
            "room plain",
        );

        // Selecting part of a Room agent Markdown message exposes Copy selection and copies only its excerpt.
        app.drag(
            "text:/Agent bold mercury/",
            nsh_core::geometry::point(px(-120.0), px(0.0)),
            Default::default(),
        )
        .unwrap();
        app.right_click("text:/Agent bold mercury/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        click_copy_selection(&mut app);
        let room_md_sel = app.screen().clipboard().unwrap_or("").to_owned();
        assert_excerpt(
            &room_md_sel,
            ROOM_AGENT_PLAIN,
            &[ROOM_PLAIN_TEXT, BOT_TEXT, ASSISTANT_TEXT, USER_TEXT],
            "room markdown",
        );

        // BotReply exposes separate Copy selection (excerpt) and Copy message (full text) items.
        app.drag(
            "text:/Bot apple banana/",
            nsh_core::geometry::point(px(-120.0), px(0.0)),
            Default::default(),
        )
        .unwrap();
        app.right_click("text:/Bot apple banana/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        assert!(app.screen().matches("role:menuitem[Copy message]").unwrap());
        click_copy_selection(&mut app);
        let bot_sel = app.screen().clipboard().unwrap_or("").to_owned();
        assert_excerpt(
            &bot_sel,
            BOT_TEXT,
            &[ROOM_PLAIN_TEXT, ROOM_AGENT_PLAIN, ASSISTANT_TEXT, USER_TEXT],
            "bot reply",
        );
        app.right_click("text:/Bot apple banana/").unwrap();
        app.press("role:menuitem[Copy message]").unwrap();
        assert_eq!(app.screen().clipboard(), Some(BOT_TEXT));

        // Standard MessageRow (assistant Markdown and user plain) keeps Copy selection working.
        app.drag(
            "text:/Alpha beta gamma/",
            nsh_core::geometry::point(px(-120.0), px(0.0)),
            Default::default(),
        )
        .unwrap();
        app.right_click("text:/Alpha beta gamma/").unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        click_copy_selection(&mut app);
        let assistant_sel = app.screen().clipboard().unwrap_or("").to_owned();
        assert_excerpt(
            &assistant_sel,
            ASSISTANT_TEXT,
            &[ROOM_PLAIN_TEXT, ROOM_AGENT_PLAIN, BOT_TEXT, USER_TEXT],
            "assistant message",
        );

        app.drag(
            "text:User first second third fourth",
            nsh_core::geometry::point(px(-80.0), px(0.0)),
            Default::default(),
        )
        .unwrap();
        app.right_click("text:User first second third fourth")
            .unwrap();
        app.wait_for("role:menuitem[Copy selection]").unwrap();
        click_copy_selection(&mut app);
        let user_sel = app.screen().clipboard().unwrap_or("").to_owned();
        assert_excerpt(
            &user_sel,
            USER_TEXT,
            &[ROOM_PLAIN_TEXT, ROOM_AGENT_PLAIN, BOT_TEXT, ASSISTANT_TEXT],
            "user message",
        );
    }
}

#[cfg(test)]
mod automations_tests;
#[cfg(test)]
mod composer_hero_tests;

#[cfg(test)]
mod composer_notices_tests;

#[cfg(test)]
mod deferred_workspaces_tests;

#[cfg(test)]
mod desktop_residency_tests;

#[cfg(test)]
mod role_settings_tests;
#[cfg(test)]
mod room_members_tests;

#[cfg(test)]
mod spec_view_tests;
