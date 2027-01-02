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

pub mod attachments;
pub mod bridge;
pub mod dictation_unavailable;
pub mod media;
#[cfg(any(target_os = "ios", test))]
pub mod offline;
pub mod platform;

use nsh_engine::{Bundle, Capabilities, EngineConfig, HostChannel, Limits, Policy};

pub const MOBILE_SHELL_JS: &str = include_str!(concat!(env!("OUT_DIR"), "/mobile-shell.js"));

pub fn mobile_bundle() -> Bundle {
    let mut caps = Capabilities::default();
    caps.clipboard = true;
    caps.picker = true;
    caps.share = true;
    caps.speech = true;
    caps.status_bar = true;
    caps.notifications = true;
    caps.application = true;
    caps.webview = Some(Vec::new());
    let mut open_url = nsh_core::access::OpenUrlGrant::default();
    open_url.schemes.push("https".into());
    caps.open_url = Some(open_url);
    caps.host = bridge::ALLOWED_HOST_CALLS
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    Bundle::source(MOBILE_SHELL_JS.into())
        .with_url_schemes(["maka"])
        .with_policy(Policy {
            declared: Some(caps),
            ..Policy::default()
        })
}

pub fn ui_sets(
    bridge: Option<&bridge::HostBridge>,
    extra_dictation: Option<nsh_core::element::Registry>,
) -> Vec<nsh_core::element::Registry> {
    vec![
        nsh_base::registry(),
        nsh_system_controls::registry(),
        nsh_extra::registry(),
        attachments::registry(bridge.map(bridge::HostBridge::attachment_host)),
        extra_dictation.unwrap_or_else(dictation_unavailable::registry),
    ]
}

pub fn engine_config(host: HostChannel, runtime: tokio::runtime::Handle) -> EngineConfig {
    shell_config(host, runtime, None)
}

pub fn engine_config_with_bridge(
    host: HostChannel,
    runtime: tokio::runtime::Handle,
    bridge: &bridge::HostBridge,
) -> EngineConfig {
    shell_config(host, runtime, Some(bridge))
}

pub fn register_space_web_scheme() {
    if let Ok(scheme) = nsh_core::web_resource::WebUrlScheme::new(
        maka_plugin_core::space_web::SPACE_WEB_SCHEME,
        |request| match maka_plugin_core::space_web::global_space_web_assets()
            .resolve_url(request.url())
        {
            Ok(asset) => request.respond(nsh_core::web_resource::WebResource::new(
                asset.mime_type,
                asset.bytes,
            )),
            Err(_) => request.fail(),
        },
    ) {
        nsh_core::web_resource::register_global_url_scheme(scheme);
    }
}

fn shell_config(
    host: HostChannel,
    runtime: tokio::runtime::Handle,
    bridge: Option<&bridge::HostBridge>,
) -> EngineConfig {
    register_space_web_scheme();
    EngineConfig {
        header_heights: nsh_core::NO_NATIVE_HEADER,
        limits: Limits::standalone(),
        ui_sets: ui_sets(bridge, None),
        runtime: Some(runtime),
        host,
        ..EngineConfig::new(mobile_bundle())
    }
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
#[path = "../tests/fixtures/history_preview.rs"]
mod history_preview;

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
fn preview_fixture(path: &str, host: HostChannel) -> nsh_testing::Headless {
    preview_fixture_platform(path, host, false)
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
fn preview_fixture_platform(path: &str, host: HostChannel, ios: bool) -> nsh_testing::Headless {
    use std::path::Path;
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
    let mut bundle = mobile_bundle();
    let caps = bundle.policy.declared.as_ref().unwrap();
    assert!(caps.fs.read.is_empty());
    assert_eq!(caps.host, bridge::ALLOWED_HOST_CALLS);
    bundle.code = nsh_engine::BundleCode::Source(std::fs::read_to_string(fixture.module).unwrap());
    let mut config = EngineConfig {
        host,
        ui_sets: ui_sets(None, None),
        ..EngineConfig::new(bundle)
    };
    if ios {
        config.environment.os = nsh_core::platform::Os::Ios;
    }
    nsh_testing::Headless::start(config).unwrap()
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
#[test]
fn share_reply_only_sends_final_prose_and_dismisses_quietly() {
    use nsh_testing::DialogAnswer;
    use serde_json::json;
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

    let mut app = preview_fixture("tests/shareReply.tsx", HostChannel::new());
    app.wait_for("text:ready").unwrap();
    app.set_clipboard(Some("sentinel".into()));
    let fake = "nsh-extra/share";
    let reply = "role:button[Share or export full reply…]";
    let image = "Preview full reply as image";
    app.on_dialog(|_| DialogAnswer::Dismiss);
    app.press(reply).unwrap();
    app.wait_for("text:closed 1").unwrap();
    assert_eq!(app.call_fake(fake, "shares", &[]).unwrap(), json!([]));

    // Inspect each document while the system owns the sheet. Opening the
    // next sheet dismisses the previous one in NSH's fake.
    app.call_fake(fake, "hold", &[]).unwrap();
    let plain = "Hello world\n\nlabel\n\nSummary\n\n完毕";
    let batch = "role:button[Batch]";
    let mut paths = Vec::new();
    for (button, action, name, expected) in [
        (
            batch,
            "Export Markdown (.md)",
            "message.md",
            "```\na*b\n- user\n  2) next\n```\n\n**Hello** world\n\nlabel\n\nSummary\n\n完毕",
        ),
        (
            reply,
            "Export Markdown (.md)",
            "message.md",
            "**Hello** world\n\nlabel\n\nSummary\n\n完毕",
        ),
        (reply, "Export plain text (.txt)", "message.txt", plain),
        (
            "role:button[Selection]",
            "Export plain text (.txt)",
            "message.txt",
            "world\n- one\n  + two\n1. three\n4) four\n---\nTitle\n===",
        ),
        (
            "role:button[Selection]",
            "Export Markdown (.md)",
            "message.md",
            "```\nworld\n- one\n  + two\n1. three\n4) four\n---\nTitle\n===\n```",
        ),
    ] {
        app.on_dialog(move |dialog| {
            assert!(dialog.sheet);
            assert_eq!(
                dialog.buttons.iter().any(|b| b.text == image),
                button == reply
            );
            DialogAnswer::Press(action.into())
        });
        app.press(button).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let path = loop {
            let shares = app.call_fake(fake, "shares", &[]).unwrap();
            let request = &shares[paths.len()];
            if let Some(path) = request["files"][0].as_str() {
                assert_eq!(
                    request,
                    &json!({"title":null,"text":null,"url":null,"files":[path],"anchored":false})
                );
                break Path::new(path).to_owned();
            }
            assert!(Instant::now() < deadline, "No file for {action}: {shares}");
            app.wait(Duration::from_millis(10)).unwrap();
        };
        assert_eq!(path.file_name().unwrap(), name);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        paths.push(path);
    }
    app.call_fake(fake, "answer", &[json!({"action":"dismissed"})])
        .unwrap();
    app.on_dialog(|_| DialogAnswer::Press("Share text".into()));
    app.press(reply).unwrap();
    app.wait_for("text:closed 7").unwrap();
    assert_eq!(app.screen().clipboard(), Some("sentinel"));
    let shares = app.call_fake(fake, "shares", &[]).unwrap();
    assert_eq!(
        shares[5],
        json!({"text":plain,"title":null,"url":null,"files":[],"anchored":false})
    );
    for path in paths {
        assert!(!path.parent().unwrap().try_exists().unwrap());
    }

    app.on_dialog(move |dialog| {
        assert!(!dialog.buttons.iter().any(|b| b.text == image));
        DialogAnswer::Dismiss
    });
    app.press(batch).unwrap();
    app.wait_for("text:batch 8: 2").unwrap();
    app.on_dialog(|_| DialogAnswer::Press("Share text".into()));
    app.press(batch).unwrap();
    app.wait_for("text:batch 9: 2").unwrap();
    let shares = app.call_fake(fake, "shares", &[]).unwrap();
    assert_eq!(
        shares[6]["text"],
        format!("a*b\n- user\n  2) next\n\n{plain}")
    );

    app.on_dialog(|_| DialogAnswer::Press("Export Markdown (.md)".into()));
    app.press(batch).unwrap();
    app.wait_for("text:batch 10: 2").unwrap();
    app.call_fake(fake, "answer", &[json!({"action":"shared"})])
        .unwrap();
    app.press(batch).unwrap();
    app.wait_for("text:batch 11: done").unwrap();

    let before_preview = app.call_fake(fake, "shares", &[]).unwrap();
    app.on_dialog(move |_| DialogAnswer::Press(image.into()));
    app.press(reply).unwrap();
    app.wait_for("text:Preview 1: Hello world label Summary 完毕")
        .unwrap();
    app.press("role:button[Single pick]").unwrap();
    app.wait_for("text:Preview 2: Hello world label Summary 完毕")
        .unwrap();
    app.wait_for("text:picked: 1").unwrap();
    assert_eq!(app.call_fake(fake, "shares", &[]).unwrap(), before_preview);
    assert_eq!(app.screen().clipboard(), Some("sentinel"));

    app.press("role:button[Clear]").unwrap();
    app.wait_for("text:0 selected").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.on_dialog(|_| DialogAnswer::Dismiss);
    app.press(batch).unwrap();
    app.wait_for("text:2 selected").unwrap();
    app.press("role:button[Copy]").unwrap();
    app.wait_for_gone("role:button[Copy]", Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some(format!("a*b\n- user\n  2) next\n\n{plain}").as_str())
    );
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
#[test]
fn reply_actions_copy_more_and_toggles_keep_reply_body_mounted() {
    use nsh_core::{
        MountItem, NodeId,
        platform::{CONTEXT_MENU_COMPONENT, MENU_BUTTON_COMPONENT},
    };
    use serde_json::json;
    use std::{
        collections::{BTreeMap, HashMap, HashSet},
        sync::{Arc, Mutex},
        time::Duration,
    };

    type MountedMap = HashMap<NodeId, (Arc<str>, BTreeMap<Arc<str>, serde_json::Value>)>;

    let mut app = preview_fixture("tests/shareReply.tsx", HostChannel::new());
    let mounted: Arc<Mutex<MountedMap>> = Arc::new(Mutex::new(HashMap::new()));
    let into = mounted.clone();
    app.observe(move |_, batch| {
        let mut seen = into.lock().unwrap();
        for item in &batch.items {
            match item {
                MountItem::Component { id, name } => {
                    seen.insert(*id, (Arc::clone(name), BTreeMap::new()));
                }
                MountItem::ComponentProps { id, props } => {
                    if let Some((_, map)) = seen.get_mut(id) {
                        for (name, value) in props {
                            match value {
                                Some(value) => {
                                    map.insert(Arc::clone(name), value.clone());
                                }
                                None => {
                                    map.remove(name);
                                }
                            }
                        }
                    }
                }
                MountItem::Delete { id } => {
                    seen.remove(id);
                }
                _ => {}
            }
        }
    });

    let live_component = |screen: &nsh_testing::Screen,
                          component_name: &str|
     -> Option<(NodeId, BTreeMap<Arc<str>, serde_json::Value>)> {
        let live_ids: HashSet<NodeId> = screen
            .layout_nodes()
            .into_iter()
            .map(|node| node.id)
            .collect();
        let seen = mounted.lock().unwrap();
        let mut matches: Vec<_> = seen
            .iter()
            .filter(|(id, (name, _))| &**name == component_name && live_ids.contains(id))
            .map(|(id, (_, props))| (*id, props.clone()))
            .collect();
        assert!(
            matches.len() <= 1,
            "expected at most one mounted {component_name}, found {}",
            matches.len()
        );
        matches.pop()
    };

    let menu_items = |props: &BTreeMap<Arc<str>, serde_json::Value>| -> Vec<(String, String)> {
        props
            .get("items")
            .and_then(serde_json::Value::as_array)
            .expect("menu items array")
            .iter()
            .map(|item| {
                (
                    item["id"].as_str().expect("menu item id").to_owned(),
                    item["label"].as_str().expect("menu item label").to_owned(),
                )
            })
            .collect()
    };

    app.wait_for("text:ready").unwrap();
    app.wait_for("text:Reply body").unwrap();
    let body_id = app.screen().id("text:Reply body").unwrap();

    let copy_button = "role:button[Copy reply]";
    let share_button = "role:button[Share or export full reply…]";
    let toggle_actions = "role:button[Toggle reply actions]";
    let toggle_sender = "role:button[Toggle sender menu]";

    assert!(app.screen().matches(copy_button).unwrap());
    assert!(app.screen().matches(share_button).unwrap());
    assert!(live_component(app.screen(), CONTEXT_MENU_COMPONENT).is_some());

    // Reply body sits between the sender header and the bottom action row.
    let maka_y = app
        .screen()
        .layout("text:Maka")
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y
        .0;
    let body_y = app
        .screen()
        .layout("text:Reply body")
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y
        .0;
    let copy_y = app
        .screen()
        .layout(copy_button)
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y
        .0;
    assert!(maka_y < body_y && body_y < copy_y);

    // Pressing the bottom Copy reply button populates the clipboard with the reply body rows.
    let expected_clipboard = [
        "prompt",
        "thought",
        "tool",
        "source",
        "commentary",
        "unfinished",
        "**Hello** [world](https://example.invalid/private)\n\n<!-- private -->",
        "![hidden alt](attachment:private)",
        "[label](file:///private/attachment.pdf)",
        "<details><summary>Summary</summary>hidden details</details>",
        "完毕",
    ]
    .join("\n\n");
    app.set_clipboard(None);
    app.press(copy_button).unwrap();
    app.wait_until(
        "clipboard populated by Copy reply",
        Duration::from_secs(2),
        |screen| screen.clipboard() == Some(expected_clipboard.as_str()),
    )
    .unwrap();

    // More omits Copy reply and Share while exposing and dispatching Ask Side Question.
    let (more_id, more_props) =
        live_component(app.screen(), MENU_BUTTON_COMPONENT).expect("More menu button mounted");
    assert_eq!(more_props.get("accessibilityLabel"), Some(&json!("More")));
    let more_items = menu_items(&more_props);
    assert!(!more_items.iter().any(|(id, label)| {
        id.as_str() == "copy"
            || id.starts_with("share:")
            || label.as_str() == "Copy reply"
            || label.contains("Share")
    }));
    assert!(
        more_items.iter().any(|(id, label)| {
            id.as_str() == "ask-side" && label.as_str() == "Ask Side Question"
        })
    );
    app.native_event(&format!("view:{more_id}"), "select", json!("ask-side"))
        .unwrap();
    app.wait_for("text:ask-side").unwrap();

    // Sender context menu retains Copy reply, Share, and Ask Side Question.
    let (_, sender_props) =
        live_component(app.screen(), CONTEXT_MENU_COMPONENT).expect("sender ContextMenu mounted");
    let sender_items = menu_items(&sender_props);
    assert!(
        sender_items
            .iter()
            .any(|(id, label)| { id.as_str() == "copy" && label.as_str() == "Copy reply" })
    );
    assert!(sender_items.iter().any(|(id, label)| {
        id.starts_with("share:") && label.as_str() == "Share or export full reply…"
    }));
    assert!(
        sender_items.iter().any(|(id, label)| {
            id.as_str() == "ask-side" && label.as_str() == "Ask Side Question"
        })
    );

    // Toggling reply actions hides and restores the bottom controls while keeping Reply body mounted.
    app.press(toggle_actions).unwrap();
    app.wait_for_gone(copy_button, Duration::from_secs(2))
        .unwrap();
    assert!(!app.screen().matches(share_button).unwrap());
    assert!(live_component(app.screen(), MENU_BUTTON_COMPONENT).is_none());
    assert!(live_component(app.screen(), CONTEXT_MENU_COMPONENT).is_some());
    assert!(app.shows("Reply body"));
    assert_eq!(app.screen().id("text:Reply body").unwrap(), body_id);

    app.press(toggle_actions).unwrap();
    app.wait_for(copy_button).unwrap();
    assert!(app.screen().matches(share_button).unwrap());
    app.wait_until(
        "More menu button restored",
        Duration::from_secs(2),
        |screen| {
            live_component(screen, MENU_BUTTON_COMPONENT)
                .is_some_and(|(_, props)| props.contains_key("items"))
        },
    )
    .unwrap();
    let (_, restored_more_props) =
        live_component(app.screen(), MENU_BUTTON_COMPONENT).expect("More menu button restored");
    assert_eq!(
        restored_more_props.get("accessibilityLabel"),
        Some(&json!("More"))
    );
    assert!(
        menu_items(&restored_more_props).iter().any(|(id, label)| {
            id.as_str() == "ask-side" && label.as_str() == "Ask Side Question"
        })
    );
    assert_eq!(app.screen().id("text:Reply body").unwrap(), body_id);

    // Toggling sender menu hides and restores the sender ContextMenu while keeping Reply body and bottom actions mounted.
    app.press(toggle_sender).unwrap();
    app.wait_until(
        "sender ContextMenu hidden",
        Duration::from_secs(2),
        |screen| live_component(screen, CONTEXT_MENU_COMPONENT).is_none(),
    )
    .unwrap();
    assert!(app.shows("Maka"));
    assert!(app.shows("Reply body"));
    assert_eq!(app.screen().id("text:Reply body").unwrap(), body_id);
    assert!(app.screen().matches(copy_button).unwrap());
    assert!(app.screen().matches(share_button).unwrap());
    assert!(live_component(app.screen(), MENU_BUTTON_COMPONENT).is_some());

    app.press(toggle_sender).unwrap();
    app.wait_until(
        "sender ContextMenu restored",
        Duration::from_secs(2),
        |screen| {
            live_component(screen, CONTEXT_MENU_COMPONENT)
                .is_some_and(|(_, props)| props.contains_key("items"))
        },
    )
    .unwrap();
    let (_, restored_sender_props) =
        live_component(app.screen(), CONTEXT_MENU_COMPONENT).expect("sender ContextMenu restored");
    assert!(
        menu_items(&restored_sender_props)
            .iter()
            .any(|(id, label)| { id.as_str() == "copy" && label.as_str() == "Copy reply" })
    );
    assert!(app.shows("Maka"));
    assert!(app.shows("Reply body"));
    assert_eq!(app.screen().id("text:Reply body").unwrap(), body_id);

    app.press("role:button[Toggle bottom menu]").unwrap();
    app.wait_for_gone("text:Maka", Duration::from_secs(2))
        .unwrap();
    assert!(app.screen().matches(copy_button).unwrap());
    assert!(live_component(app.screen(), CONTEXT_MENU_COMPONENT).is_some());
    assert_eq!(app.screen().id("text:Reply body").unwrap(), body_id);

    app.press("role:button[Toggle partial reply]").unwrap();
    app.press(toggle_actions).unwrap();
    app.wait_for_gone(copy_button, Duration::from_secs(2))
        .unwrap();
    assert!(live_component(app.screen(), CONTEXT_MENU_COMPONENT).is_none());
    let (_, more_props) = live_component(app.screen(), MENU_BUTTON_COMPONENT).unwrap();
    let copy = more_props["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "copy")
        .unwrap();
    assert_eq!(copy["disabled"], json!(true));
    let after_more = app
        .screen()
        .layout("role:button[Selection]")
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y
        .0;
    app.press(toggle_sender).unwrap();
    app.wait_until(
        "More hidden during selection",
        Duration::from_secs(2),
        |screen| live_component(screen, MENU_BUTTON_COMPONENT).is_none(),
    )
    .unwrap();
    let after_selection = app
        .screen()
        .layout("role:button[Selection]")
        .unwrap()
        .unwrap()
        .bounds
        .origin
        .y
        .0;
    assert_eq!(after_more, after_selection);
    assert_eq!(app.screen().id("text:Reply body").unwrap(), body_id);
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
#[test]
fn menu_only_exposes_verified_bytes_from_the_current_connection() {
    use serde_json::json;
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| {
        let query = call.data().clone();
        send.send(query.clone()).unwrap();
        call.resolve(json!({"value":{
            "source":query["input"]["source"], "kind":"ready", "offset":0,
            "data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=", "totalBytes":68, "mimeType":"image/png",
            "digest":"sha256:6b1048f8a6d40bac0b2954c18fefa40c4ea7a96120fc2e54b7317c0e43c2bbec"
        }}));
    });
    let mut app = preview_fixture("tests/menuPreview.tsx", host);
    app.wait_for("text:cold").unwrap();
    assert!(reads.try_recv().is_err());
    app.press("role:button[Open]").unwrap();
    app.wait_for("text:local ready").unwrap();
    let query = |session: &str, source: serde_json::Value| {
        json!({"rootId":"root","generation":1,"endpoint":"agent","method":"attachmentImage",
            "input":{"sessionId":session,"source":source,"offset":0}})
    };
    let art = json!({"kind":"artifact","id":"art"});
    assert_eq!(
        reads.try_iter().collect::<Vec<_>>(),
        [
            query("chat", json!({"kind":"uploaded","id":"doc"})),
            query("chat", art.clone()),
        ]
    );
    app.press("role:button[Worker]").unwrap();
    app.wait_for("text:verified").unwrap();
    assert_eq!(reads.try_iter().collect::<Vec<_>>(), [query("worker", art)]);
}

#[cfg(all(test, not(target_os = "ios")))]
#[test]
fn document_pages_keep_message_order_and_retry_the_original_history_address() {
    use serde_json::json;
    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/documentPages.tsx", host);
    let room = |index: usize| json!({"kind":"room","messageId":"message","attachmentIndex":index});
    let history = |index: usize| {
        json!({"kind":"history","through":12,"attachmentIndex":index,
        "position":{"kind":"live","sequence":3,"fact":"five","itemIndex":1}})
    };
    let page = |source, corrupt: bool| {
        let call = reads
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            call.data(),
            &json!({
                "rootId":"root","generation":1,"endpoint":"agent","method":"readFileRange",
                "input":{"sessionId":"chat","path":{"attachment":source},"offset":0,"limit":262144}
            })
        );
        assert!(reads.try_recv().is_err(), "parallel document read");
        call.resolve(json!({"value":{
            "kind":"ready","offset":0,"eof":true,"bytesRead":3,
            "dataBase64":if corrupt { "YmFk" } else { "cGRm" }, "totalBytes":3, "mimeType":"application/pdf",
            "version":"sha256:c35b21d6ca39aa7cc3b79a705d989f1a6e88b99ab43988d74048799e3db926a3"
        }}));
    };
    page(room(2), false);
    app.wait_for("text:swiped").unwrap();
    page(room(0), false);
    page(room(3), false);
    app.wait_for("text:disconnected").unwrap();
    page(room(0), false);
    app.press("role:button[Reconnect]").unwrap();
    page(history(0), false);
    page(history(1), true);
    page(history(1), false);
    app.wait_for("text:verified").unwrap();
    app.wait_for("role:button[Quick Look]").unwrap();
    app.press("role:button[Quick Look]").unwrap();
    page(history(0), false);
    app.wait_for("text:paged").unwrap();
    assert!(reads.try_recv().is_err());
}

#[cfg(all(test, not(target_os = "ios"), not(target_os = "android")))]
#[test]
fn gallery_rechecks_remounted_thumbnails_and_pages_past_missing_and_large_images() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde_json::json;

    let host = HostChannel::new();
    let (send, reads) = std::sync::mpsc::channel();
    host.handle("ios.hostQuery", move |call| send.send(call).unwrap());
    let mut app = preview_fixture("tests/galleryPreview.tsx", host);
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=").unwrap();
    let version = "sha256:6b1048f8a6d40bac0b2954c18fefa40c4ea7a96120fc2e54b7317c0e43c2bbec";
    let read = |path: &str, offset: usize| {
        let call = reads
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let input = &call.data()["input"];
        assert_eq!(input["path"]["bytesBase64"], STANDARD.encode(path));
        assert_eq!(input["offset"], offset);
        if offset == 0 {
            assert_eq!(input["limit"], 1);
        } else {
            assert_eq!(input["expectedVersion"], version);
        }
        call
    };
    let page = |offset: usize, data: &[u8], total: usize| {
        json!({"value":{
            "kind":"ready","offset":offset,"eof":offset+data.len()==total,"bytesRead":data.len(),
            "dataBase64":STANDARD.encode(data),"totalBytes":total,"mimeType":"image/png","version":version
        }})
    };
    read("small.png", 0).resolve(page(0, &png[..1], png.len()));
    read("small.png", 1).resolve(page(1, &png[1..], png.len()));
    app.wait_for("text:thumbnail").unwrap();
    app.press("role:button[Toggle]").unwrap();
    app.wait_for_gone("text:thumbnail", std::time::Duration::from_secs(2))
        .unwrap();
    app.press("role:button[Toggle]").unwrap();
    app.wait_for("text:checking").unwrap();
    read("small.png", 0).resolve(page(0, &png[..1], png.len()));
    app.wait_for("text:thumbnail").unwrap();

    app.press("role:button[Open]").unwrap();
    read("missing.png", 0).resolve(json!({"value":{"kind":"missing"}}));
    app.wait_for("text:1:failed").unwrap();
    app.press("role:button[Large]").unwrap();
    read("large.png", 0).resolve(page(0, &png[..1], 33 << 20));
    app.wait_for(&format!("text:2:large.png:{version}"))
        .unwrap();
    app.press("role:button[Small]").unwrap();
    read("small.png", 0).resolve(page(0, &png[..1], png.len()));
    app.wait_for("text:0:ready").unwrap();
    assert!(reads.try_recv().is_err());
}
