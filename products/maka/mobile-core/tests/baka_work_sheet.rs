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
use nsh_core::{Points, Size};
use nsh_engine::HostChannel;
use nsh_testing::Headless;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn compile_fixture(out: &Path) -> String {
    let fixture = maka_ui_build::compile_cached_with_modules(
        Path::new("tests/bakaWorkSheet.tsx"),
        out,
        Some(Path::new("../../..")),
        "fixture",
        vec![
            nsh_extra::registry().into(),
            nsh_system_controls::registry().into(),
        ],
    )
    .unwrap();
    std::fs::read_to_string(fixture.module).unwrap()
}

#[test]
fn baka_work_sheet_preserves_narrow_pill_title_touch_targets_spacing_and_cross_host_controls() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    let out = tempfile::tempdir().unwrap();
    let mut config = engine_config(channel, runtime.handle().clone());
    let mut bundle = maka_mobile_core::mobile_bundle();
    bundle.code = nsh_engine::BundleCode::Source(compile_fixture(out.path()));
    config.app = bundle.into();
    config.viewport = Size::new(Points(375.0), Points(812.0));
    config.environment.os = nsh_core::platform::Os::Ios;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:baka-tasks").unwrap();
    let pill = app
        .screen()
        .layout("id:baka-tasks")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        pill.size.height >= Points(44.0),
        "pill height {:?} < 44pt",
        pill.size.height
    );
    let title = app
        .screen()
        .layout("id:baka-tasks-title")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        title.size.width >= Points(120.0),
        "narrow 375pt task pill squeezed title width to {:?}",
        title.size.width
    );
    let pill_texts = app.screen().texts().join(" ");
    assert!(pill_texts.contains("Tasks · PR #8912: Fix OAuth refresh race"));
    assert!(pill_texts.contains("1 needs you"));
    assert!(!pill_texts.contains("2 in progress"));

    app.press("id:baka-tasks").unwrap();
    app.wait_for("id:baka-work-sheet").unwrap();
    app.wait_for("id:baka-work-row:work-1").unwrap();

    let row = app
        .screen()
        .layout("id:baka-work-row:work-1")
        .unwrap()
        .unwrap()
        .bounds;
    let reference = app
        .screen()
        .layout("id:baka-reference:work-1")
        .unwrap()
        .unwrap()
        .bounds;
    let menu = app
        .screen()
        .layout("id:baka-work-menu:work-1")
        .unwrap()
        .unwrap()
        .bounds;
    assert!(
        row.size.height >= Points(44.0),
        "row height {:?} < 44pt",
        row.size.height
    );
    assert!(
        reference.size.width >= Points(44.0) && reference.size.height >= Points(44.0),
        "reference target {:?} < 44pt",
        reference.size
    );
    assert!(
        menu.size.width >= Points(44.0) && menu.size.height >= Points(44.0),
        "menu target {:?} < 44pt",
        menu.size
    );
    assert!(
        reference.origin.x - (row.origin.x + row.size.width) >= Points(8.0),
        "row to reference gap too small: row={row:?} ref={reference:?}"
    );
    assert!(
        menu.origin.x - (reference.origin.x + reference.size.width) >= Points(8.0),
        "reference to menu gap too small: ref={reference:?} menu={menu:?}"
    );

    let offline_state = app
        .screen()
        .accessibility_state("id:baka-work-row:work-offline")
        .unwrap();
    assert!(
        offline_state.disabled,
        "offline cross-host work row must be disabled"
    );
    assert!(
        app.screen()
            .texts()
            .join(" ")
            .contains("Office Mini · Offline")
    );

    let done_toggle = "id:baka-work-done-toggle";
    let toggle_bounds = app.screen().layout(done_toggle).unwrap().unwrap().bounds;
    assert!(
        toggle_bounds.size.height >= Points(44.0),
        "Done toggle height {:?} < 44pt",
        toggle_bounds.size.height
    );
    assert_eq!(
        app.screen()
            .accessibility_state(done_toggle)
            .unwrap()
            .expanded,
        Some(false)
    );
    assert!(!app.screen().texts().join(" ").contains("Archived cleanup"));

    app.press(done_toggle).unwrap();
    app.wait_for("text:Archived cleanup").unwrap();
    assert_eq!(
        app.screen()
            .accessibility_state(done_toggle)
            .unwrap()
            .expanded,
        Some(true)
    );

    app.press("id:baka-reference:work-remote").unwrap();
    app.wait_for_gone("id:baka-work-sheet", std::time::Duration::from_secs(3))
        .unwrap();

    // Connected host without an agent endpoint must not win primary selection over Mac Studio.
    app.press("id:switch-content").unwrap();
    app.wait_for("id:baka-work-row:work-remote").unwrap();
    let row = app.screen().id("id:baka-work-row:work-remote").unwrap();
    let (selector, items) = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| node.parent == row)
        .find_map(|node| {
            let selector = format!("view:{}", node.id);
            let menu = app.screen().native_component(&selector).ok()??;
            Some((selector, menu.props.get("items")?.as_array()?.clone()))
        })
        .expect("multi-member task must offer a chooser even with one reachable member");
    let offline = items
        .iter()
        .find(|item| {
            item["label"]
                .as_str()
                .unwrap()
                .contains("Unreachable higher priority member")
        })
        .unwrap();
    assert_eq!(offline["disabled"], true);
    let online = items
        .iter()
        .find(|item| item["label"].as_str().unwrap().contains("Bundle audit"))
        .unwrap();
    assert_ne!(online["disabled"], true);
    app.native_event(&selector, "select", online["id"].clone())
        .unwrap();
    app.wait_for("text:open:host-b:s-remote").unwrap();

    app.press("id:baka-reference:work-remote").unwrap();
    app.wait_for("text:ref:host-b:s-remote:Audit bundle size")
        .unwrap();
}

#[test]
fn baka_work_sheet_explicit_retry_resubscribes_watch_and_recovers_items() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| {
        call.reply(Ok(json!({
            "revision": 1,
            "devicePeerId": "test-device",
            "server": null,
            "hosts": [{
                "rootId": "host-a",
                "hostName": "MacBook Pro",
                "peerId": "peer-a",
                "paired": true,
                "endpoints": []
            }],
            "connections": {
                "host-a": {
                    "status": "connected",
                    "connection": {
                        "rootId": "host-a",
                        "hostName": "MacBook Pro",
                        "epoch": "1",
                        "session": "s1",
                        "generation": 1,
                        "endpoints": ["agent"],
                        "pathSummary": null,
                        "transport": "quic"
                    }
                }
            }
        })))
    });
    channel.handle("ios.hostQuery", |mut call| {
        let method = call.take_data()["method"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let value = match method.as_str() {
            "list" => json!({ "sessions": [], "nextCursor": null, "revision": "1" }),
            "bakaOutbox" => json!({
                "enabled": true,
                "sessionId": "baka-1",
                "activeSessionId": "baka-1",
                "isBaka": true,
                "through": 0,
                "openChoices": [],
                "messages": [],
                "readThrough": 0,
                "preview": "",
                "nextAfter": null
            }),
            "bakaWorkItems" => json!({ "sessionId": "baka-1", "items": [] }),
            "listJoinedRooms" => json!({ "rooms": [] }),
            _ => json!({}),
        };
        call.reply(Ok(json!({ "value": value })));
    });

    let work_watch_attempts = Arc::new(AtomicUsize::new(0));
    let attempts_ref = work_watch_attempts.clone();
    let events = channel.clone();
    channel.handle("ios.subscribe", move |mut call| {
        let request = call.take_data();
        let method = request["method"].as_str().unwrap_or("");
        let sub_id = request["subscriptionId"].as_str().unwrap_or("").to_string();
        if method == "watchBakaWorkItems" {
            let attempt = attempts_ref.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt == 1 {
                call.reply(Err("work watch unavailable".into()));
                return;
            }
            call.reply(Ok(json!({
                "rootId": "host-a",
                "subscriptionId": sub_id,
                "generation": 1
            })));
            events
                .send(
                    "ios.subscriptionItem",
                    json!({
                        "rootId": "host-a",
                        "subscriptionId": sub_id,
                        "generation": 1,
                        "item": {
                            "sessionId": "baka-1",
                            "items": [{
                                "id": "work-recovered",
                                "title": "Recovered work item",
                                "mode": "delegated",
                                "bucket": "in_progress",
                                "statusOverride": null,
                                "members": [{
                                    "rootId": "host-a",
                                    "sessionId": "s-rec",
                                    "title": "Recovered chat",
                                    "adopted": false,
                                    "archived": false,
                                    "working": false,
                                    "waiting": false,
                                    "failed": false,
                                    "preview": "Reconnected",
                                    "updatedAt": 500
                                }],
                                "openChoices": [],
                                "mutedNeedsYou": false,
                                "updatedAt": 500
                            }]
                        }
                    }),
                )
                .unwrap();
            return;
        }
        call.reply(Ok(json!({
            "rootId": "host-a",
            "subscriptionId": sub_id,
            "generation": 1
        })));
    });
    channel.handle("ios.unsubscribe", |call| call.reply(Ok(json!({}))));

    let mut params = serde_json::Map::new();
    params.insert("retryMode".into(), json!(true));
    channel.set_params(params);

    let out = tempfile::tempdir().unwrap();
    let mut config = engine_config(channel, runtime.handle().clone());
    let mut bundle = maka_mobile_core::mobile_bundle();
    bundle.code = nsh_engine::BundleCode::Source(compile_fixture(out.path()));
    config.app = bundle.into();
    config.viewport = Size::new(Points(375.0), Points(812.0));
    config.environment.os = nsh_core::platform::Os::Ios;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:work watch unavailable").unwrap();
    assert_eq!(work_watch_attempts.load(Ordering::SeqCst), 1);

    app.press("role:button[Retry]").unwrap();
    app.wait_for("text:Recovered work item").unwrap();
    app.wait_for_gone(
        "text:work watch unavailable",
        std::time::Duration::from_secs(3),
    )
    .unwrap();
    assert_eq!(work_watch_attempts.load(Ordering::SeqCst), 2);
}
