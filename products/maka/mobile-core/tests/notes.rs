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
use nsh_testing::{DialogAnswer, Headless};
use serde_json::{Value, json};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

fn wait_for_dialog(app: &mut Headless) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.pending_dialog().is_none() {
        assert!(Instant::now() < deadline, "dialog did not appear");
        app.wait(Duration::from_millis(10)).unwrap();
    }
}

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
    // MakaCatalogSearch is registered only by maka-ios-shell; test SearchField invariants on Android.
    config.environment.os = Os::Android;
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

#[test]
fn chat_note_link_not_found_offers_view_all_notes() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    let mut connected = snapshot(1);
    connected["connections"]["studio"]["connection"]["endpoints"] = json!(["agent", "notes"]);
    channel.handle("ios.bootstrap", move |call| {
        call.reply(Ok(connected.clone()));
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
    let (tx, rx) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        let value = match (request["endpoint"].as_str(), request["method"].as_str()) {
            (Some("agent"), Some("observe")) => json!({
                "session":session, "lastCompletedTurnId":null, "compacting":null,
                "through":1, "parts":[], "toolSeeds":[]
            }),
            (Some("agent"), Some("history")) => json!({
                "kind":"ready", "through":1, "before":null, "after":null,
                "chunks":[{
                    "role":"assistant", "field":"body", "offset":0,
                    "text":"See [Missing](note://missing.md)",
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
            (Some("notes"), Some(method)) => {
                let _ = tx.send(request.clone());
                match method {
                    "read" => json!({"note": null}),
                    "search" => json!({"notes":[{"id":"alpha.md", "title":"Alpha note", "updatedAt": 1_798_750_000_000u64, "matches":[{"line":1,"snippet":"SECRET_FM"}]}], "folders":["projects"], "totalMatches":1, "truncated":false}),
                    other => panic!("unexpected notes query {other}"),
                }
            }
            _ => json!({}),
        };
        call.reply(Ok(json!({"value": value})));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Android;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.open_with_url("maka://session/chat-1").unwrap();
    app.wait_for("text:Missing").unwrap();
    app.press("text:Missing").unwrap();
    app.wait_for("Note not found").unwrap();
    app.wait_for("text:note://missing.md").unwrap();
    app.press("View all notes").unwrap();
    app.wait_for("Alpha note").unwrap();
    assert!(!app.screen().texts().join(" ").contains("SECRET_FM"));
    assert!(!app.shows("Previous page"));
    assert!(!app.shows("Next page"));
    let reqs: Vec<_> = rx.try_iter().collect();
    assert!(
        reqs.iter()
            .any(|r| r["method"] == "read" && r["input"]["id"] == "missing.md")
    );
    assert!(
        reqs.iter()
            .any(|r| r["method"] == "search" && r["rootId"] == "studio")
    );
    assert!(reqs.iter().all(|r| r["method"] != "readAssetChunk"));
}

#[test]
fn notes_reader_follows_links_and_loads_long_note_outline_without_asset_fetches() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (tx, rx) = mpsc::channel();
    let huge = format!(
        "Prelude body\n\n# Intro\n\n{}\n\n## Details\nBody",
        "a".repeat(270 * 1024)
    );
    let fail_first_long_read = AtomicBool::new(true);
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        tx.send(request.clone()).unwrap();
        let value = match request["method"].as_str().unwrap() {
            "search" => json!({
                "notes": [
                    {"id":"projects/long.md", "title":"Long spec", "updatedAt": 1_798_750_000_000u64, "matches":[{"line":1,"snippet":"SECRET_SNIPPET"}]},
                    {"id":"target.md", "title":"Target note", "updatedAt": 1_798_750_000_000u64}
                ],
                "folders": ["projects"],
                "totalMatches": 2,
                "truncated": false
            }),
            "read" => {
                let input = &request["input"];
                if input["id"] == "projects/long.md" && input["mode"] == "outline" {
                    json!({
                        "note": null,
                        "outline": [
                            {"level": 1, "text": "Intro", "startLine": 3, "endLine": 7},
                            {"level": 2, "text": "Details", "startLine": 8, "endLine": 12}
                        ],
                        "totalLines": 12
                    })
                } else if input["id"] == "projects/long.md" && input.get("startLine").is_some() {
                    let start = input["startLine"].as_u64().unwrap_or(1);
                    let content = if start >= 8 {
                        "Details section linking [Target](note://target.md)"
                    } else if start >= 3 {
                        "Intro section body"
                    } else {
                        "Prelude body"
                    };
                    json!({
                        "note": {
                            "id": "projects/long.md",
                            "title": "Long spec",
                            "uri": "note://projects/long.md",
                            "content": content,
                            "revision": "r1",
                            "updatedAt": 1_798_750_000_000u64
                        },
                        "startLine": input["startLine"],
                        "endLine": input["endLine"]
                    })
                } else if input["id"] == "projects/long.md" {
                    if fail_first_long_read.swap(false, Ordering::Relaxed) {
                        call.reply(Err("injected read failure".into()));
                        return;
                    }
                    json!({
                        "note": {
                            "id": "projects/long.md",
                            "title": "Long spec",
                            "uri": "note://projects/long.md",
                            "content": huge,
                            "revision": "r1",
                            "updatedAt": 1_798_750_000_000u64
                        }
                    })
                } else {
                    json!({
                        "note": {
                            "id": "target.md",
                            "title": "Target note",
                            "uri": "note://target.md",
                            "content": "# Target note\n\nArrived via internal link.",
                            "revision": "r2",
                            "updatedAt": 1_798_750_000_000u64
                        }
                    })
                }
            }
            other => panic!("unexpected query {other}"),
        };
        call.reply(Ok(json!({"value": value})));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("Long spec").unwrap();
    assert!(!app.screen().texts().join(" ").contains("SECRET_SNIPPET"));
    app.press("Long spec").unwrap();
    app.wait_for("Could not load this note.").unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for("This note is long; showing by section.")
        .unwrap();
    app.wait_for("Prelude body").unwrap();
    app.press("role:button[More]").unwrap();
    app.choose_menu_item("Outline").unwrap();
    app.wait_for("Details").unwrap();
    app.press("Details").unwrap();
    app.wait_for("Details section linking Target").unwrap();
    app.wait_for("text:Target").unwrap();
    assert!(app.screen().opened_urls().is_empty());
    app.press("text:Target").unwrap();
    app.wait_for("Arrived via internal link.").unwrap();
    assert!(app.screen().opened_urls().is_empty());
    let reqs: Vec<_> = rx.try_iter().collect();
    assert!(
        reqs.iter()
            .any(|r| r["method"] == "read" && r["input"]["mode"] == "outline")
    );
    assert!(reqs.iter().any(|r| r["method"] == "read"
        && r["input"]["startLine"] == 1
        && r["input"]["endLine"] == 2));
    assert!(
        reqs.iter()
            .any(|r| r["method"] == "read" && r["input"]["startLine"] == 8)
    );
    assert!(
        reqs.iter()
            .any(|r| r["method"] == "read" && r["input"]["id"] == "target.md")
    );
    assert!(reqs.iter().all(|r| r["method"] != "readAssetChunk"));
    assert!(reqs.iter().all(|r| r["method"] != "backlinks"));
}

#[test]
fn notes_folder_filter_preserves_siblings_and_headingless_long_note_renders() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (tx, rx) = mpsc::channel();
    let huge_plain = "plain line
"
    .repeat(26 * 1024);
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        tx.send(request.clone()).unwrap();
        let value = match request["method"].as_str().unwrap() {
            "search" => {
                if request["input"]["folder"] == "projects" {
                    json!({
                        "notes": [],
                        "folders": [],
                        "totalMatches": 0,
                        "truncated": false
                    })
                } else {
                    json!({
                        "notes": [
                            {"id":"plain-long.md", "title":"Plain long", "updatedAt": 1_798_750_000_000u64}
                        ],
                        "folders": ["projects", "journal"],
                        "totalMatches": 1,
                        "truncated": false
                    })
                }
            }
            "read" => {
                let input = &request["input"];
                if input["id"] == "plain-long.md" && input["mode"] == "outline" {
                    json!({
                        "note": null,
                        "outline": [],
                        "totalLines": 500
                    })
                } else if input["id"] == "plain-long.md" && input.get("startLine").is_some() {
                    json!({
                        "note": {
                            "id": "plain-long.md",
                            "title": "Plain long",
                            "uri": "note://plain-long.md",
                            "content": "Rendered headingless chunk body",
                            "revision": "r1",
                            "updatedAt": 1_798_750_000_000u64
                        },
                        "startLine": input["startLine"],
                        "endLine": input["endLine"]
                    })
                } else {
                    json!({
                        "note": {
                            "id": "plain-long.md",
                            "title": "Plain long",
                            "uri": "note://plain-long.md",
                            "content": huge_plain,
                            "revision": "r1",
                            "updatedAt": 1_798_750_000_000u64
                        }
                    })
                }
            }
            other => panic!("unexpected query {other}"),
        };
        call.reply(Ok(json!({"value": value})));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("Plain long").unwrap();
    app.press("role:button[More]").unwrap();
    app.choose_menu_item("projects").unwrap();
    app.wait_for("No notes in this folder").unwrap();
    app.press("role:button[More]").unwrap();
    let menu_text = format!("{:?}", app.menu().unwrap());
    assert!(menu_text.contains("All notes"));
    assert!(menu_text.contains("journal"));
    app.choose_menu_item("All notes").unwrap();
    app.wait_for("Plain long").unwrap();
    app.press("Plain long").unwrap();
    app.wait_for("This note is long; showing by section.")
        .unwrap();
    app.wait_for("Rendered headingless chunk body").unwrap();
    let reqs: Vec<_> = rx.try_iter().collect();
    assert!(reqs.iter().any(|r| r["method"] == "read"
        && r["input"]["startLine"] == 1
        && r["input"]["endLine"] == 400));
    assert!(reqs.iter().all(|r| r["method"] != "readAssetChunk"));
}

#[test]
fn notes_editor_preserves_frontmatter_revision_and_draft_across_generation_change() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (mutate_tx, mutate_rx) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        let value = match request["method"].as_str().unwrap() {
            "search" => json!({
                "notes": [{"id":"trip.md", "title":"Trip plan", "updatedAt": 1_798_750_000_000u64}],
                "folders": [],
                "totalMatches": 1,
                "truncated": false
            }),
            "read" => json!({
                "note": {
                    "id": "trip.md",
                    "title": "Trip plan",
                    "uri": "note://trip.md",
                    "content": "---\ntags: private\n---\n# Trip plan\n\nOriginal body",
                    "revision": "rev-1",
                    "updatedAt": 1_798_750_000_000u64
                }
            }),
            other => panic!("unexpected query {other}"),
        };
        call.reply(Ok(json!({"value": value})));
    });
    channel.handle("ios.hostMutate", move |mut call| {
        let request = call.take_data();
        mutate_tx.send(request.clone()).unwrap();
        let content = request["input"]["content"].as_str().unwrap();
        call.reply(Ok(json!({
            "value": {
                "kind": "updated",
                "note": {
                    "id": "trip.md",
                    "title": "Trip plan",
                    "uri": "note://trip.md",
                    "content": content,
                    "revision": "rev-2",
                    "updatedAt": 1_798_750_000_100u64
                }
            }
        })));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("Trip plan").unwrap();
    app.press("Trip plan").unwrap();
    app.wait_for("Original body").unwrap();
    app.press("role:button[Edit]").unwrap();
    app.wait_for("label:Start writing…").unwrap();
    app.type_text("label:Start writing…", "# Trip plan\n\nUpdated draft")
        .unwrap();

    // Drop offline and reconnect on generation 2: draft must survive and not unmount!
    let mut offline = snapshot(2);
    offline["connections"]["studio"] = json!({"status":"offline"});
    app.send_host_event("ios.hostState", offline).unwrap();
    app.wait_for("Studio is offline · Draft kept on this device")
        .unwrap();
    app.press_key("mod+s").unwrap();
    let mut reconnected = snapshot(2);
    reconnected["revision"] = json!(3);
    app.send_host_event("ios.hostState", reconnected).unwrap();
    app.wait_for("role:button[Done]").unwrap();
    app.wait_for_gone(
        "Studio is offline · Draft kept on this device",
        Duration::from_secs(2),
    )
    .unwrap();
    app.press("role:button[Done]").unwrap();

    let req = mutate_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(req["method"], "edit");
    assert_eq!(req["generation"], 2);
    assert_eq!(req["input"]["id"], "trip.md");
    assert_eq!(req["input"]["expectedRevision"], "rev-1");
    let saved = req["input"]["content"].as_str().unwrap();
    assert!(saved.starts_with("---\ntags: private\n---\n"));
    assert!(saved.contains("Updated draft"));
}

#[test]
fn notes_list_creates_new_note_via_compose_button() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (mutate_tx, mutate_rx) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        let value = match request["method"].as_str().unwrap() {
            "search" => json!({"notes": [], "folders": [], "totalMatches": 0, "truncated": false}),
            "read" => json!({
                "note": {
                    "id": "created.md",
                    "title": "Fresh note",
                    "uri": "note://created.md",
                    "content": "# Fresh note\n\nHello world",
                    "revision": "r1",
                    "updatedAt": 1_798_750_000_000u64
                }
            }),
            other => panic!("unexpected query {other}"),
        };
        call.reply(Ok(json!({"value": value})));
    });
    channel.handle("ios.hostMutate", move |mut call| {
        let request = call.take_data();
        mutate_tx.send(request.clone()).unwrap();
        call.reply(Ok(json!({
            "value": {
                "note": {
                    "id": "created.md",
                    "title": "Fresh note",
                    "uri": "note://created.md",
                    "content": request["input"]["content"],
                    "revision": "r1",
                    "updatedAt": 1_798_750_000_000u64
                }
            }
        })));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("role:button[New note]").unwrap();
    app.open_with_url("maka://chats").unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press_key("mod+n").unwrap();
    app.wait_for("Add Computer").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.open_with_url("maka://settings").unwrap();
    app.wait_for("role:button[New note]").unwrap();
    app.press_key("mod+n").unwrap();
    app.wait_for("text:Start writing…").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("role:button[New note]").unwrap();
    app.press("role:button[New note]").unwrap();
    app.wait_for("text:Start writing…").unwrap();
    app.type_text("text:Start writing…", "# Fresh note\n\nHello world")
        .unwrap();
    app.press("role:button[Done]").unwrap();
    app.wait_for("Hello world").unwrap();
    let req = mutate_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(req["method"], "create");
    assert_eq!(req["input"]["content"], "# Fresh note\n\nHello world");
}

#[test]
fn notes_editor_back_on_empty_new_note_clears_draft_and_yaml_only_frontmatter_joins_safely() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (mutate_tx, mutate_rx) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        let value = match request["method"].as_str().unwrap() {
            "search" => json!({
                "notes": [{"id":"yaml-only.md", "title":"YAML only", "updatedAt": 1_798_750_000_000u64}],
                "folders": [],
                "totalMatches": 1,
                "truncated": false
            }),
            "read" => json!({
                "note": {
                    "id": "yaml-only.md",
                    "title": "YAML only",
                    "uri": "note://yaml-only.md",
                    "content": "---\ntitle: Trip\n---",
                    "revision": "rev-1",
                    "updatedAt": 1_798_750_000_000u64
                }
            }),
            other => panic!("unexpected query {other}"),
        };
        call.reply(Ok(json!({"value": value})));
    });
    channel.handle("ios.hostMutate", move |mut call| {
        let request = call.take_data();
        mutate_tx.send(request.clone()).unwrap();
        call.reply(Ok(json!({
            "value": {
                "kind": "updated",
                "note": {
                    "id": "yaml-only.md",
                    "title": "YAML only",
                    "uri": "note://yaml-only.md",
                    "content": request["input"]["content"],
                    "revision": "rev-2",
                    "updatedAt": 1_798_750_000_100u64
                }
            }
        })));
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("YAML only").unwrap();

    // Open blank new note, press Back immediately: must stay on list and NOT call create.
    app.press("role:button[New note]").unwrap();
    app.wait_for("role:button[Done]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("YAML only").unwrap();
    assert!(mutate_rx.try_recv().is_err());

    // Edit YAML-only note without trailing newline: saved content must keep closing fence intact.
    app.press("YAML only").unwrap();
    app.wait_for("Empty note").unwrap();
    app.press("role:button[Edit]").unwrap();
    app.wait_for("label:Start writing…").unwrap();
    app.type_text("label:Start writing…", "hello").unwrap();
    app.press("role:button[Done]").unwrap();
    let req = mutate_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(req["method"], "edit");
    assert_eq!(req["input"]["content"], "---\ntitle: Trip\n---\nhello");
}

#[test]
fn notes_editor_blocks_leave_while_saving_and_copies_latest_conflict_draft() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot(1))));
    let (mutate_tx, mutate_rx) = mpsc::channel();
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        let value = match request["method"].as_str().unwrap() {
            "search" => json!({
                "notes": [{"id":"trip.md", "title":"Trip plan", "updatedAt": 1_798_750_000_000u64}],
                "folders": [],
                "totalMatches": 1,
                "truncated": false
            }),
            "read" => json!({
                "note": {
                    "id": "trip.md",
                    "title": "Trip plan",
                    "uri": "note://trip.md",
                    "content": "---\ntags: private\n---\n# Trip plan\n\nOriginal body",
                    "revision": "rev-1",
                    "updatedAt": 1_798_750_000_000u64
                }
            }),
            other => panic!("unexpected query {other}"),
        };
        call.reply(Ok(json!({"value": value})));
    });
    channel.handle("ios.hostMutate", move |call| {
        mutate_tx.send(call).unwrap();
    });
    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Windows;
    config.environment.idiom = Idiom::Desktop;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    app.answer_dialogs_myself();
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Notes]").unwrap();
    app.press("role:button[Notes]").unwrap();
    app.wait_for("Trip plan").unwrap();
    app.press("Trip plan").unwrap();
    app.wait_for("Original body").unwrap();
    app.press("role:button[Edit]").unwrap();
    app.wait_for("label:Start writing…").unwrap();
    app.type_text("label:Start writing…", "# Trip plan\n\nBefore request")
        .unwrap();
    app.press("role:button[Done]").unwrap();
    let call = mutate_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    app.type_text("label:Start writing…", "# Trip plan\n\nAfter request")
        .unwrap();

    app.press("role:button[Notes]").unwrap();
    assert!(app.pending_dialog().is_none());
    app.wait_for("label:Start writing…").unwrap();

    call.reply(Ok(json!({
        "value": {
            "kind": "conflict",
            "current": {
                "id": "trip.md",
                "title": "Trip plan",
                "uri": "note://trip.md",
                "content": "Remote latest",
                "revision": "rev-2",
                "updatedAt": 1_798_750_000_100u64
            }
        }
    })));
    wait_for_dialog(&mut app);
    app.answer_dialog(DialogAnswer::Press("Copy draft".into()))
        .unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some(
            "---\ntags: private\n---\n# Trip plan\n\nOriginal body# Trip plan\n\nBefore request# Trip plan\n\nAfter request"
        )
    );
}
