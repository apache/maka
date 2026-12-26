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

#[cfg(target_os = "ios")]
mod accessibility;
mod attachments;
pub mod bridge;
#[cfg(target_os = "ios")]
mod catalog_search;
#[cfg(not(target_os = "ios"))]
mod dictation_unavailable;
mod identity;
#[cfg(target_os = "ios")]
mod launch;
mod media;
#[cfg(target_os = "ios")]
mod notification_actions;
#[cfg(target_os = "ios")]
mod paste;
#[cfg(target_os = "ios")]
mod rotors;
#[cfg(any(target_os = "ios", test))]
mod scanner;
#[cfg(target_os = "ios")]
mod symbols;

use nsh_engine::{Bundle, Capabilities, EngineConfig, HostChannel, Limits, Policy};

pub const IOS_SHELL_JS: &str = include_str!(concat!(env!("OUT_DIR"), "/ios-shell.js"));

pub fn ios_bundle() -> Bundle {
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
    Bundle::source(IOS_SHELL_JS.into())
        .with_url_schemes(["maka"])
        .with_policy(Policy {
            declared: Some(caps),
            ..Policy::default()
        })
}

fn ui_sets(bridge: Option<&bridge::HostBridge>) -> Vec<nsh_core::element::Registry> {
    vec![
        nsh_base::registry(),
        nsh_system_controls::registry(),
        nsh_extra::registry(),
        attachments::registry(bridge.map(bridge::HostBridge::attachment_host)),
        #[cfg(target_os = "ios")]
        bridge::dictation::registry(bridge),
        #[cfg(not(target_os = "ios"))]
        dictation_unavailable::registry(),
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
        ui_sets: ui_sets(bridge),
        runtime: Some(runtime),
        host,
        ..EngineConfig::new(ios_bundle())
    }
}

#[cfg(target_os = "ios")]
pub fn run() {
    use nsh_platform_ios::{AppOptions, AppSource, run_app};
    nsh_platform_apple::unified_log::install(Default::default());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("start iOS shell runtime");
    let support_dir = std::env::var_os("MAKA_IOS_SUPPORT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            nsh_engine::support_dir()
                .expect("iOS Application Support")
                .join("Maka")
        });
    notification_actions::install();
    let host = HostChannel::new();
    accessibility::install(host.clone());
    bridge::refresh::install(host.clone(), support_dir.clone(), runtime.handle().clone());
    nsh_platform_ios::set_components(|components| {
        launch::register(components);
        bridge::preview::register(components);
        paste::register(components);
        symbols::register(components);
        scanner::register(components);
        rotors::register(components);
        catalog_search::register(components);
        components.register_file_drop_contents(
            "maka-chat-drop",
            nsh_core::picker::MAX_PICKED,
            attachments::MAX_SIZE,
        );
        nsh_system_controls::__nsh_native_components_ios(components);
    });
    run_app(
        AppSource::Bundle(ios_bundle()),
        AppOptions {
            shortcut_urls: &["maka://new-chat", "maka://scan", "maka://pending"],
            host,
            runtime: Some(runtime.handle().clone()),
            support_dir: Some(support_dir),
            ..AppOptions::default()
        },
    );
}

#[cfg(all(test, not(target_os = "ios")))]
fn preview_fixture(path: &str, host: HostChannel) -> nsh_testing::Headless {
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
    let mut bundle = ios_bundle();
    let caps = bundle.policy.declared.as_ref().unwrap();
    assert!(caps.fs.read.is_empty());
    assert_eq!(caps.host, bridge::ALLOWED_HOST_CALLS);
    bundle.code = nsh_engine::BundleCode::Source(std::fs::read_to_string(fixture.module).unwrap());
    nsh_testing::Headless::start(EngineConfig {
        host,
        ui_sets: ui_sets(None),
        ..EngineConfig::new(bundle)
    })
    .unwrap()
}

#[cfg(all(test, not(target_os = "ios")))]
#[test]
fn quoting_an_excerpt_preserves_the_draft_without_submitting() {
    let host = HostChannel::new();
    let (sent, received) = std::sync::mpsc::channel();
    host.handle("ios.hostMutate", move |mut call| {
        sent.send(call.take_data()).unwrap();
    });
    let mut app = preview_fixture("tests/quoteExcerpt.tsx", host);
    app.wait_for("text:unfinished | ell | original").unwrap();
    assert_eq!(
        received.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    );
}

#[cfg(all(test, not(target_os = "ios")))]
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

#[cfg(all(test, not(target_os = "ios")))]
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
}

#[cfg(all(test, not(target_os = "ios")))]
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
    app.wait_for("text:verified").unwrap();
    assert_eq!(reads.try_iter().collect::<Vec<_>>(), [
        json!({"kind":"uploaded","id":"doc"}), json!({"kind":"artifact","id":"art"})
    ].map(|source| json!({"rootId":"root","generation":1,"endpoint":"agent","method":"attachmentImage",
        "input":{"sessionId":"chat","source":source,"offset":0}})));
}
