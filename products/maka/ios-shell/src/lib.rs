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
    assert!(reads.try_recv().is_err());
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
