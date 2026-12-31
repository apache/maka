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
use nsh_core::platform::{Idiom, Os};
use nsh_engine::HostChannel;
use nsh_testing::Headless;
use serde_json::{Value, json};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

fn snapshot(generation: u64) -> Value {
    json!({
        "revision": generation, "devicePeerId": "test-device",
        "hosts": [{"rootId":"studio", "hostName":"Studio", "peerId":"peer", "paired":true, "endpoints":[]}],
        "connections": {"studio": {"status":"connected", "connection":{
            "rootId":"studio", "generation":generation, "hostName":"Studio",
            "session":"test", "epoch":"test", "transport":"quic", "endpoints":["notes"]
        }}}
    })
}

#[test]
fn reads_notes_on_the_selected_connection_and_only_fetches_images_on_request() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (tx, calls) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        if request["endpoint"] != "notes" {
            call.reply(Err("Endpoint unavailable".into()));
            return;
        }
        let asset = "431ced6916a2a21a156e38701afe55bbd7f88969fbbfc56d7fe099d47f265460.png";
        let value = match request["method"].as_str().unwrap() {
            "search" => {
                let title = if request["input"]["query"] == "travel" { "Packing list" } else { "Data: 2026-06" };
                json!({"notes":[{"id":"trip", "title":title, "updatedAt":1, "matches":[{"line":1,"snippet":"private field"}]}], "totalMatches":1, "truncated":false})
            }
            "read" => json!({"note":{"id":"trip", "title":"Packing list", "content":format!(
                "---\ntags: private field\n---\n# Weekend\n\n> ```maka-spec\n> private field\n> ```\n\n![map](note-asset://{asset})\n\n![tracker](https://example.invalid/pixel)"
            )}}),
            "readAssetChunk" if request["input"]["id"] == asset => json!({
                "id": asset, "mimeType": "image/png", "offset": 0, "totalBytes": 68, "eof": true,
                "dataBase64":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
            }),
            other => panic!("unexpected query {other}"),
        };
        tx.send(request).unwrap();
        call.reply(Ok(json!({"value":value})));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("Data: 2026-06").unwrap();
    app.type_text("text:Search notes", "travel").unwrap();
    app.wait_for("Packing list").unwrap();
    assert!(!app.screen().texts().join(" ").contains("private field"));
    app.press("Packing list").unwrap();
    app.wait_for("Weekend").unwrap();
    app.wait_for("View this block on your computer.").unwrap();
    app.wait_for("Image not loaded").unwrap();
    assert!(!app.screen().texts().join(" ").contains("private field"));
    for request in calls.try_iter() {
        assert_eq!(request["rootId"], "studio");
        assert_eq!(request["generation"], 1);
        assert_ne!(request["method"], "readAssetChunk");
    }
    app.press("Preview map").unwrap();
    app.wait_for("id:note-image-preview").unwrap();
    assert_eq!(calls.try_recv().unwrap()["method"], "readAssetChunk");
    assert!(!app.shows("Share or save"));
    let mut offline = snapshot(2);
    offline["connections"]["studio"] = json!({"status":"offline"});
    app.send_host_event("ios.hostState", offline).unwrap();
    app.wait_for("Connection is unavailable").unwrap();
    assert!(!app.shows("Weekend"));
    let mut no_notes = snapshot(2);
    no_notes["revision"] = json!(3);
    no_notes["connections"]["studio"]["connection"]["endpoints"] = json!([]);
    app.send_host_event("ios.hostState", no_notes).unwrap();
    app.wait_for("Connection is unavailable").unwrap();
    let mut reconnected = snapshot(2);
    reconnected["revision"] = json!(4);
    app.send_host_event("ios.hostState", reconnected).unwrap();
    app.wait_for("Weekend").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut read = false;
    let mut search = false;
    while !read || !search {
        let request = calls
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("reconnected notes requests");
        assert_eq!(request["rootId"], "studio");
        assert_eq!(request["generation"], 2);
        assert_ne!(request["method"], "readAssetChunk");
        match request["method"].as_str() {
            Some("read") => read = true,
            Some("search") => {
                assert_eq!(request["input"]["query"], "travel");
                search = true;
            }
            other => panic!("unexpected notes request: {other:?}"),
        }
    }
    for request in calls.try_iter() {
        assert_eq!(request["rootId"], "studio");
        assert_eq!(request["generation"], 2);
        assert_ne!(request["method"], "readAssetChunk");
    }
}

#[test]
fn chat_note_link_opens_the_reader_without_handling_the_uri_to_the_os() {
    for os in [Os::Ios, Os::Android, Os::Windows] {
        assert_chat_note_link(os);
    }
}

fn assert_chat_note_link(os: Os) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    let mut connected = snapshot(1);
    connected["connections"]["studio"]["connection"]["endpoints"] = json!(["agent", "notes"]);
    channel.handle("ios.bootstrap", move |call| {
        call.reply(Ok(connected.clone()))
    });
    let session = json!({
        "id":"chat-1", "title":"", "kind":"agent", "activity":"idle",
        "parentSessionId":null, "branch":null, "labels":[],
        "dataSource":{"stateDomain":"test","deployment":"test","namespace":[]},
        "permissions":{"access":"read_only","requestPermissions":false},
        "boundaryRevision":1, "binding":{"id":"chat-1","permissionEpoch":1},
        "workspace":{"path":"/tmp/ios"}, "revision":1, "createdAt":1, "updatedAt":1,
        "archived":false, "pinned":false, "hasUnread":false, "tailMessageId":null
    });
    let (read_tx, read_rx) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        let value = match (request["endpoint"].as_str(), request["method"].as_str()) {
            (Some("notes"), Some("read")) => {
                read_tx.send(request.clone()).unwrap();
                json!({"note":{"id":"maka-ios.md","title":"iOS 清单","content":"# iOS 清单\n\nOpened from chat."}})
            }
            (Some("agent"), Some("observe")) => json!({
                "session":session, "lastCompletedTurnId":null, "compacting":null,
                "through":1, "parts":[], "toolSeeds":[]
            }),
            (Some("agent"), Some("history")) => json!({
                "kind":"ready", "through":1, "before":null, "after":null,
                "chunks":[{
                    "role":"assistant", "field":"body", "offset":0,
                    "text":"Read [iOS 清单](note://maka-ios.md)",
                    "messageId":"message-1", "turnId":"turn-1", "finalOutput":true,
                    "position":{"kind":"live","sequence":1,"fact":"fact-1","itemIndex":0},
                    "order":{"path":[1],"itemIndex":0}
                }]
            }),
            (Some("agent"), Some("pendingInteractions")) => {
                json!({"revision":1,"entries":[]})
            }
            (Some("agent"), Some("queue")) => json!({"revision":1,"entries":[]}),
            (Some("agent"), Some("models")) => json!({
                "kind":"ready","revision":"1","choices":[],"refreshing":false,
                "complete":true,"next":null
            }),
            (Some("agent"), Some("joinedRooms")) => json!({"rooms":[]}),
            _ => json!({}),
        };
        call.reply(Ok(json!({"value":value})));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = os;
    if os == Os::Windows {
        config.environment.idiom = Idiom::Desktop;
    }
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.open_with_url("maka://session/chat-1").unwrap();
    app.wait_for("text:iOS 清单").unwrap();
    app.press("text:iOS 清单").unwrap();
    app.wait_for("Opened from chat.").unwrap();
    if os == Os::Windows {
        app.wait_for("role:button[Chat]").unwrap();
    }
    let read = read_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(read["rootId"], "studio");
    assert_eq!(read["generation"], 1);
    assert_eq!(read["input"]["id"], "maka-ios.md");
    assert!(app.screen().opened_urls().is_empty());
    app.back().unwrap();
    app.wait_for("text:iOS 清单").unwrap();
}
