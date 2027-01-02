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

#![cfg(all(not(target_os = "ios"), not(target_os = "android")))]

use maka_mobile_core::engine_config;
use nsh_core::{ApproxTextEngine, Points, Size, TextEngine};
use nsh_engine::HostChannel;
use nsh_testing::Headless;
use serde_json::json;
use std::path::Path;

fn start_form_with_env(
    path: &str,
    channel: HostChannel,
    runtime: &tokio::runtime::Runtime,
    os: nsh_core::platform::Os,
    language: &str,
    reduce_motion: bool,
) -> Headless {
    let out = tempfile::tempdir().unwrap();
    let fixture = maka_ui_build::compile_cached_with_modules(
        Path::new(path),
        out.path(),
        Some(Path::new("../../..")),
        "fixture",
        vec![
            nsh_extra::registry().into(),
            nsh_system_controls::registry().into(),
        ],
    )
    .unwrap();
    let mut config = engine_config(channel, runtime.handle().clone());
    let mut bundle = maka_mobile_core::mobile_bundle();
    // This desktop fixture emulates iOS, whose bundle grants this additional call.
    bundle
        .policy
        .declared
        .as_mut()
        .unwrap()
        .host
        .push("ios.diagnostics".into());
    bundle.code = nsh_engine::BundleCode::Source(std::fs::read_to_string(fixture.module).unwrap());
    config.app = bundle.into();
    config.viewport = Size::new(Points(402.0), Points(874.0));
    config.environment.os = os;
    config.environment.reduce_motion = reduce_motion;
    config.environment.rtl = language == "ar";
    config.pinned.languages = nsh_core::platform::Languages::parse([language]);
    Headless::start(config).unwrap()
}

fn start_form(path: &str, channel: HostChannel, runtime: &tokio::runtime::Runtime) -> Headless {
    start_form_with_env(
        path,
        channel,
        runtime,
        nsh_core::platform::Os::Ios,
        "en",
        false,
    )
}

#[test]
fn spec_form_preserves_local_edits_across_stream_updates_and_isolates_historical_cards() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut app = start_form("tests/specForm.tsx", HostChannel::new(), &runtime);
    app.wait_for("text:Pending").unwrap();
    app.type_text("text:Local note", "Remember").unwrap();
    app.press("role:button[Accept]").unwrap();
    app.wait_for("text:Accepted").unwrap();
    app.press("role:button[Append]").unwrap();
    app.wait_for("text:New field").unwrap();
    assert!(app.screen().matches("text:Accepted").unwrap());
    app.press("role:button[Finish]").unwrap();
    app.wait_for("text:End of reply").unwrap();
    assert!(app.screen().matches("text:Accepted").unwrap());
    // The second card shifts to the start of the footer as the first leaves it.
    app.press("role:button[Commit first]").unwrap();
    app.wait_for("text:Pending").unwrap();
    assert!(!app.screen().matches("text:Accepted").unwrap());

    app.press("role:button[History]").unwrap();
    app.wait_for("text:Could not display this interface.")
        .unwrap();
    app.wait_for("text:Accepted").unwrap();
    assert_eq!(
        app.screen().input_text("text:Remember").unwrap(),
        Some("Remember")
    );
    assert!(
        app.shows("Pending"),
        "top-level card inherited the nested edit"
    );
    assert_eq!(app.screen().count("text:Pending").unwrap(), 2);
    // Reuse the history view with byte-identical Markdown from another message.
    app.press("role:button[Other message]").unwrap();
    app.wait_for("text:Pending").unwrap();
    assert!(!app.screen().matches("text:Accepted").unwrap());
    assert!(!app.screen().matches("text:Remember").unwrap());
    app.press("role:button[Back]").unwrap();
    app.wait_for("text:Accepted").unwrap();
    app.press("role:button[Load earlier]").unwrap();
    app.wait_for("text:早些时候").unwrap();
    assert!(app.shows("Accepted"));
    assert_eq!(
        app.screen().input_text("text:Remember").unwrap(),
        Some("Remember")
    );

    app.press("role:button[Baka first]").unwrap();
    app.wait_for("role:button[Baka second]").unwrap();
    app.press("role:button[Accept]").unwrap();
    app.wait_for("text:Accepted").unwrap();
    app.press("role:button[Baka second]").unwrap();
    app.wait_for("text:Pending").unwrap();
    assert!(!app.shows("Accepted"));
    app.type_text("text:Local note", "Second only").unwrap();
    app.press("role:button[Baka back]").unwrap();
    app.wait_for("text:Accepted").unwrap();
    assert!(!app.screen().matches("text:Second only").unwrap());
    app.press("role:button[Baka second]").unwrap();
    app.wait_for("text:Second only").unwrap();
}

#[test]
fn creation_actions_follow_live_form_state() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(json!({
        "revision":1, "devicePeerId":"test-device",
        "hosts":[{"rootId":"studio","hostName":"Studio","peerId":"peer","paired":true,"endpoints":[]}],
        "connections":{"studio":{"status":"connected","connection":{
          "rootId":"studio","generation":1,"hostName":"Studio","session":"test","epoch":"test","transport":"quic","endpoints":["agent"]
        }}}
    }))));
    channel.handle("ios.hostQuery", |mut call| {
        let value = match call.take_data()["method"].as_str().unwrap() {
            "projects" => json!({"kind":"projects","projects":[],"next":null}),
            "directories" => json!({"kind":"roots","roots":[]}),
            method => panic!("unexpected query {method}"),
        };
        call.reply(Ok(json!({"value":value})));
    });
    let events = channel.clone();
    channel.handle("ios.subscribe", move |mut call| {
        let request = call.take_data();
        assert_eq!(request["method"], "watchGoal");
        let mut event =
            json!({"rootId":"studio","subscriptionId":request["subscriptionId"],"generation":1});
        call.reply(Ok(event.clone()));
        event["item"] = json!({"enabled":true,"current":null});
        events.send("ios.subscriptionItem", event).unwrap();
    });
    let (tx, rx) = std::sync::mpsc::channel();
    channel.handle("ios.hostMutate", move |mut call| {
        tx.send(call.take_data()).unwrap();
        call.reply(Ok(json!({"rejected":"Not allowed"})));
    });
    let mut app = start_form("tests/forms.tsx", channel, &runtime);
    app.wait_for("text:Connect your computer to chat and track tasks.")
        .unwrap();
    let manual = "role:button[Paste link or connect manually]";
    app.wait_for(manual).unwrap();
    app.press(manual).unwrap();
    app.press("role:button[Advanced connection]").unwrap();
    app.press("role:button[Join Maka Server manually]").unwrap();
    let help = "Add a project on this computer to get started.";
    app.wait_for(help).unwrap();
    assert!(!app.screen().texts().join(" ").contains("Default workspace"));
    let chat = "role:button[Start Chat]";
    assert!(app.screen().accessibility_state(chat).unwrap().disabled);
    assert_header(&app, chat);
    app.set_environment("AX5", |env| env.font_scale = 53.0 / 17.0)
        .unwrap();
    assert_header(&app, chat);
    assert_text_fits(&app, "Cancel", true);
    assert_text_fits(&app, "Start", true);
    assert_text_fits(&app, help, false);
    app.set_environment("Large", |env| env.font_scale = 1.0)
        .unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.press("role:button[Scan QR code to connect computer]")
        .unwrap();
    app.wait_for("text:What should the agent accomplish?")
        .unwrap();
    app.wait_for_gone("Last synced · Read-only", std::time::Duration::from_secs(3))
        .unwrap();
    app.set_environment("show keyboard", |env| {
        env.keyboard_height = nsh_core::Points(300.0)
    })
    .unwrap();
    let goal = "role:button[Start Goal]";
    assert!(app.screen().accessibility_state(goal).unwrap().disabled);
    app.type_text("text:What should the agent accomplish?", "Test the build")
        .unwrap();
    assert!(!app.screen().accessibility_state(goal).unwrap().disabled);
    assert_header(&app, goal);
    app.press(goal).unwrap();
    app.wait_for("Not allowed").unwrap();
    let request = rx.try_recv().unwrap();
    assert_eq!(request["method"], "changeGoal");
    assert_eq!(request["input"]["objective"], "Test the build");
    assert_eq!(request["input"]["start"], true);
}

fn assert_header(app: &Headless, action: &str) {
    let origin = |selector| {
        app.screen()
            .layout(selector)
            .unwrap()
            .unwrap()
            .bounds
            .origin
    };
    let cancel = origin("role:button[Cancel]");
    let submit = origin(action);
    assert_eq!(cancel.y, submit.y);
    assert!(cancel.x < submit.x);
}

fn assert_text_fits(app: &Headless, label: &str, single_line: bool) {
    let view = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter_map(|node| node.text)
        .find(|view| view.text.text == label)
        .unwrap();
    let size = view.content.size;
    let mut full = (*view.text).clone();
    full.max_lines = 0;
    let needed = ApproxTextEngine.measure(
        &ApproxTextEngine.prepare(&full),
        (!single_line).then_some(size.width),
    );
    assert!(
        needed.width <= size.width + Points(1.0) && needed.height <= size.height + Points(1.0),
        "{label} needs {needed:?}, got {size:?}"
    );
}

#[test]
fn diagnostics_before_pairing_shows_localized_failure_without_raw_details() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| {
        call.reply(Ok(
            json!({"revision":1,"devicePeerId":"fixture","hosts":[],"connections":{}}),
        ));
    });
    channel.handle("ios.diagnostics", |mut call|{
        let request=call.take_data();
        let result=match request["kind"].as_str().unwrap(){
            "list"=>json!({"epoch":0,"policy":{"enabled":false,"hours":24,"mb":5},"volumes":[{"id":"previous","first":1735689600000u64,"bytes":202,"current":false}],"fault":false}),
            "read"=>{
                assert_eq!(request["id"],"previous");
                json!([{"source":"pair","stage":"endpoint","outcome":"localAccessBlocked","ms":20,"at":1735689600000u64,"error":"sensitive detail"}])
            }
            _=>panic!("unexpected diagnostic command")
        };
        call.reply(Ok(result));
    });
    let mut app = start_form("tests/forms.tsx", channel.clone(), &runtime);
    app.wait_for("role:button[Scan QR code to connect computer]")
        .unwrap();
    let entry = "role:button[Diagnostics]";
    app.wait_for(entry).unwrap();
    app.press(entry).unwrap();
    app.wait_for("text:Record connection logs").unwrap();
    app.wait_for("text:0.2 KB").unwrap();
    app.press("text:0.2 KB").unwrap();
    app.wait_for("text:Blocked by computer · Local endpoint")
        .unwrap();
    let text = app.screen().texts().join(" ");
    assert!(!text.contains("localAccessBlocked"));
    assert!(!text.contains("sensitive detail"));
}

// Integration tests link the production bridge, without the desktop unit-test
// opt-in for observing iOS events.
#[cfg(not(target_os = "ios"))]
#[tokio::test]
async fn non_ios_pairing_and_enrollment_do_not_queue_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let channel = HostChannel::new();
    let bridge = maka_mobile_core::bridge::HostBridge::attach(
        channel.clone(),
        dir.path().into(),
        tokio::runtime::Handle::current(),
    )
    .await
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    channel.handle("test.result", move |mut call| {
        tx.send(call.take_data()).unwrap()
    });
    let bundle = nsh_engine::Bundle::source(
        r#"
        import { host } from 'nsh';
        host.on('ios.connectionDiagnostic', event => host.post('test.result', event));
        async function run() {
            const results = await Promise.allSettled([
                host.call('ios.beginPairing', {uri: 'invalid'}),
                host.call('ios.enrollServer', {serverUrl: 'invalid', inviteToken: 'fixture', deviceName: 'test'}),
            ]);
            host.post('test.result', results.map(r => r.status));
        }
        run();
    "#
        .to_owned(),
    )
    .with_capabilities_json(Some(r#"{"host":true}"#))
    .unwrap();
    let mut config = nsh_engine::EngineConfig::new(bundle);
    config.host = channel;
    let _app = Headless::start(config).unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, json!(["rejected", "rejected"]));
    bridge.close().await.unwrap();
}

#[test]
fn spec_select_preserves_disabled_options() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut app = start_form("tests/mobileUiControls.tsx", HostChannel::new(), &runtime);
    app.wait_for("text:alpha").unwrap();
    app.press("text:Alpha").unwrap();
    app.wait_for("text:Blocked Option").unwrap();

    // Disabled option must stay disabled in accessibility and must not update bound state on press.
    assert!(
        !app.screen().enabled("text:Blocked Option").unwrap(),
        "disabled Select option must remain non-interactive"
    );
    let _ = app.press("text:Blocked Option");
    assert!(app.screen().shows("alpha"));
    assert!(!app.screen().shows("blocked"));

    // Selecting an enabled option updates bound state cleanly.
    app.press("text:Beta").unwrap();
    app.wait_for("text:beta").unwrap();
}

#[test]
fn android_switch_respects_rtl_translation_touch_target_and_single_disabled_opacity() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let read_thumb_x = |app: &mut Headless| -> i32 {
        app.press("id:android-thumb-marker").unwrap();
        app.screen()
            .match_texts("id:android-thumb-x")
            .unwrap()
            .into_iter()
            .next()
            .and_then(|s| s.strip_prefix("thumbX:").and_then(|n| n.parse().ok()))
            .expect("thumb pageX should be recorded")
    };

    // RTL (Arabic) on Android: Switch thumb must translate -18pt (left) inside the track.
    let mut rtl_app = start_form_with_env(
        "tests/mobileUiControls.tsx",
        HostChannel::new(),
        &runtime,
        nsh_core::platform::Os::Android,
        "ar",
        true,
    );
    rtl_app.wait_for("text:Switch: off").unwrap();

    // Touch target size >= 44x44 and disabled switch does not double-stack 0.45 opacity.
    let notif_bounds = rtl_app
        .screen()
        .layout("role:switch[Notifications]")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        notif_bounds.size.width.0 >= 44.0 && notif_bounds.size.height.0 >= 44.0,
        "expected >= 44x44 touch target for mobile Switch, got {:?}",
        notif_bounds.size
    );
    // Real SettingSwitch -> GroupRow must not apply row opacity onto its trailing Switch
    // (otherwise Switch track's 0.45 stacks to 0.2025).
    let disabled_row_switch = rtl_app
        .screen()
        .view_style("role:switch[Disabled setting]")
        .unwrap()
        .unwrap();
    assert!(
        (disabled_row_switch.effective_opacity - 1.0).abs() < 0.01,
        "SettingSwitch -> GroupRow must not dim trailing Switch container (got effective_opacity={})",
        disabled_row_switch.effective_opacity
    );
    let disabled_thumb = rtl_app
        .screen()
        .view_style("id:disabled-thumb-marker")
        .unwrap()
        .unwrap();
    assert!(
        (disabled_thumb.effective_opacity - 0.45).abs() < 0.02,
        "disabled Switch effective opacity should be single 0.45, not 0.2025 (got {})",
        disabled_thumb.effective_opacity
    );

    let rtl_before = read_thumb_x(&mut rtl_app);
    rtl_app.press("role:switch[Measured switch]").unwrap();
    rtl_app.wait_for("text:Measured: on").unwrap();
    let rtl_after = read_thumb_x(&mut rtl_app);
    assert_eq!(
        rtl_after - rtl_before,
        -18,
        "expected Android RTL Switch thumb to translate -18pt on check (before={rtl_before}, after={rtl_after})"
    );
    drop(rtl_app);

    // LTR (English) on Android: Switch thumb translates +18pt (right).
    let mut ltr_app = start_form_with_env(
        "tests/mobileUiControls.tsx",
        HostChannel::new(),
        &runtime,
        nsh_core::platform::Os::Android,
        "en",
        true,
    );
    ltr_app.wait_for("text:Switch: off").unwrap();
    let ltr_before = read_thumb_x(&mut ltr_app);
    ltr_app.press("role:switch[Measured switch]").unwrap();
    ltr_app.wait_for("text:Measured: on").unwrap();
    let ltr_after = read_thumb_x(&mut ltr_app);
    assert_eq!(
        ltr_after - ltr_before,
        18,
        "expected Android LTR Switch thumb to translate +18pt on check (before={ltr_before}, after={ltr_after})"
    );
}
