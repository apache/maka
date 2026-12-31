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
#![allow(clippy::type_complexity)]

use maka_mobile_core::engine_config;
use nsh_core::platform::{Languages, Os, TimeZone};
use nsh_engine::HostChannel;
use nsh_testing::{DialogAnswer, Headless};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn snapshot() -> Value {
    json!({
        "revision": 1,
        "devicePeerId": "test-device",
        "hosts": [{"rootId":"studio","hostName":"Studio","peerId":"peer","paired":true,"endpoints":[]}],
        "connections": {"studio": {"status":"connected","connection":{
            "rootId":"studio","generation":1,"hostName":"Studio",
            "session":"test","epoch":"test","transport":"quic","endpoints":["agent"]
        }}}
    })
}

fn task(id: &str, title: &str, status: &str, extra: Value) -> Value {
    let mut value = json!({
        "id": id,
        "revision": 5,
        "title": title,
        "sessionId": "session-ops",
        "sessionTitle": "Ops",
        "workspacePath": "/tmp/ops",
        "schedule": {"kind":"interval","everySeconds":86400,"cadence":"fixed"},
        "timezone": "UTC",
        "startsNewSession": false,
        "script": false,
        "approved": true,
        "status": status,
        "fireCount": 0,
        "createdAt": 1,
        "updatedAt": 2
    });
    for (key, entry) in extra.as_object().unwrap() {
        value[key] = entry.clone();
    }
    value
}

fn ordinary_tasks() -> Vec<Value> {
    vec![
        task(
            "task-active",
            "Daily backup",
            "active",
            json!({"nextFireAt": 1900000000000i64, "lastOutcome": "ok"}),
        ),
        task(
            "task-paused",
            "Paused report",
            "paused",
            json!({"lastOutcome": "ok"}),
        ),
        task(
            "task-done",
            "Broken cleanup",
            "completed",
            json!({
                "lastOutcome": "failed",
                "lastError": "Host rejected delivery",
                "fireCount": 2
            }),
        ),
    ]
}

fn room_tasks() -> Vec<Value> {
    vec![task(
        "task-room",
        "Room digest",
        "active",
        json!({
            "room": true,
            "sessionId": "room-1",
            "sessionTitle": "Design Room",
            "schedule": {"kind":"once","runAt": 1900000000000i64},
            "lastOutcome": "ok"
        }),
    )]
}

fn counts(tasks: &[Value]) -> Value {
    let mut active = 0;
    let mut paused = 0;
    let mut finished = 0;
    for task in tasks {
        match task["status"].as_str().unwrap_or("") {
            "completed" | "expired" => finished += 1,
            "paused" => paused += 1,
            _ => active += 1,
        }
    }
    json!({
        "active": active,
        "paused": paused,
        "finished": finished,
        "clearableFinished": finished,
        "total": tasks.len()
    })
}

fn detail(task: &Value) -> Value {
    json!({
        "revision": task["revision"],
        "timezone": task["timezone"],
        "misfire": "coalesce",
        "approved": true,
        "task": {
            "id": task["id"],
            "title": task["title"],
            "intent": {"kind": "text", "body": "Send the standby report"},
            "schedule": task["schedule"],
            "effect": {"kind": "session"},
            "status": task["status"],
            "nextFireAt": task["nextFireAt"],
            "lastFireAt": task["lastFireAt"],
            "fireCount": task["fireCount"],
            "createdBy": {"kind": "user"},
            "createdAt": task["createdAt"],
            "updatedAt": task["updatedAt"],
            "runs": [],
            "lastError": task["lastError"]
        }
    })
}

struct WatchState {
    ordinary: Vec<Value>,
    ordinary_revision: u64,
    ordinary_first_pending: bool,
    rooms: Vec<Value>,
    room_revision: u64,
    subscriptions: HashMap<String, bool>,
    catalog: Vec<Value>,
    conflict: bool,
}

impl WatchState {
    fn page(tasks: &[Value], revision: u64, next_cursor: Option<&str>) -> Value {
        let mut page = json!({
            "kind": "page",
            "revision": revision,
            "counts": counts(tasks),
            "tasks": tasks
        });
        if let Some(cursor) = next_cursor {
            page["nextCursor"] = json!(cursor);
        }
        page
    }

    fn ordinary_first_page(&self) -> Value {
        Self::page(&self.ordinary[..2], self.ordinary_revision, Some("page-2"))
    }

    fn ordinary_full_page(&self) -> Value {
        Self::page(&self.ordinary, self.ordinary_revision, None)
    }

    fn ordinary_next_page(&self) -> Value {
        Self::page(&self.ordinary[2..], self.ordinary_revision, None)
    }

    fn room_page(&self) -> Value {
        Self::page(&self.rooms, self.room_revision, None)
    }

    fn task(&self, id: &str) -> Option<&Value> {
        self.ordinary
            .iter()
            .chain(self.rooms.iter())
            .find(|task| task["id"] == id)
    }

    fn page_for(&mut self, room: bool) -> Value {
        if room {
            self.room_page()
        } else if self.ordinary_first_pending {
            self.ordinary_first_pending = false;
            self.ordinary_first_page()
        } else {
            self.ordinary_full_page()
        }
    }

    fn catalog_page(&self) -> Value {
        json!({
            "revision": "1",
            "needsYouCount": 0,
            "sessions": self.catalog,
            "before": null,
            "after": null
        })
    }
}

fn wait_until(app: &mut Headless, label: &str, mut condition: impl FnMut(&[String]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let texts = app
            .screen()
            .texts()
            .iter()
            .map(|text| (*text).to_owned())
            .collect::<Vec<_>>();
        if condition(&texts) {
            return;
        }
        assert!(Instant::now() < deadline, "{label}; on screen: {texts:?}");
        app.wait(Duration::from_millis(10)).unwrap();
    }
}

fn wait_for_mutation(
    app: &mut Headless,
    mutations: &Arc<Mutex<Vec<Value>>>,
    index: usize,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(entry) = mutations.lock().unwrap().get(index).cloned() {
            return entry;
        }
        assert!(
            Instant::now() < deadline,
            "schedule mutation #{index} was not sent"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    }
}

fn host_queries(
    channel: &HostChannel,
    queries: Arc<Mutex<Vec<Value>>>,
    state: Arc<Mutex<WatchState>>,
) {
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        queries.lock().unwrap().push(request.clone());
        let input = &request["input"];
        match request["method"].as_str().unwrap_or("") {
            "schedules" => match input["kind"].as_str().unwrap_or("") {
                "list" if input["cursor"] == "page-2" => {
                    let page = state.lock().unwrap().ordinary_next_page();
                    call.reply(Ok(json!({"value": page})));
                }
                "list" => {
                    call.reply(Err(format!("unexpected schedule list query: {input}")));
                }
                "get" => {
                    let id = input["taskId"].as_str().unwrap_or("");
                    let task = state.lock().unwrap().task(id).cloned();
                    match task {
                        Some(task) => call.reply(Ok(
                            json!({"value": {"kind": "task", "detail": detail(&task)}}),
                        )),
                        None => call.reply(Ok(json!({"value": {"kind": "gone"}}))),
                    }
                }
                "preview_schedule" => {
                    call.reply(Ok(
                        json!({"value": {"kind": "schedule_preview", "nextFires": []}}),
                    ));
                }
                _ => call.reply(Ok(json!({"value": {}}))),
            },
            "observe" => {
                let session = state
                    .lock()
                    .unwrap()
                    .catalog
                    .iter()
                    .find(|session| session["id"] == input["sessionId"])
                    .cloned();
                match session {
                    Some(session) => call.reply(Ok(json!({"value": {
                        "session": session,
                        "lastCompletedTurnId": null,
                        "compacting": null,
                        "through": 0,
                        "parts": [],
                        "toolSeeds": []
                    }}))),
                    None => call.reply(Err("test room unavailable".into())),
                }
            }
            "list" => {
                let page = state.lock().unwrap().catalog_page();
                call.reply(Ok(json!({"value": page})));
            }
            "history" => {
                let kind = state
                    .lock()
                    .unwrap()
                    .catalog
                    .iter()
                    .find(|session| session["id"] == input["sessionId"])
                    .and_then(|session| session["kind"].as_str())
                    .unwrap_or("agent")
                    .to_string();
                let page = if kind == "room" {
                    json!({"kind":"room","page":{
                        "items":[],"through":0,"before":null,"after":null,"participants":[]
                    }})
                } else {
                    json!({"kind":"ready","through":0,"chunks":[],
                           "before":null,"after":null})
                };
                call.reply(Ok(json!({"value": page})));
            }
            "roomState" => {
                let session_id = input["sessionId"].as_str().unwrap_or("");
                let exists = state
                    .lock()
                    .unwrap()
                    .catalog
                    .iter()
                    .any(|session| session["id"] == session_id && session["kind"] == "room");
                if exists {
                    call.reply(Ok(json!({"value": {
                        "sessionId": session_id,
                        "topic": "",
                        "members": [],
                        "pinned": []
                    }})));
                } else {
                    call.reply(Err("test room unavailable".into()));
                }
            }
            "models" => call.reply(Ok(json!({"value": {
                "kind": "ready",
                "revision": "1",
                "choices": [],
                "refreshing": false,
                "complete": true,
                "next": null
            }}))),
            "pendingInteractions" => call.reply(Ok(json!({"value": {
                "revision": 1,
                "entries": []
            }}))),
            "queue" => call.reply(Ok(json!({"value": {
                "revision": 1,
                "entries": []
            }}))),
            "bakaOutbox" => call.reply(Ok(json!({"value":{
                "enabled":true,"sessionId":"baka-1","activeSessionId":"baka-1","isBaka":true,
                "through":0,"openChoices":[],"messages":[],"readThrough":0,"preview":"",
                "nextAfter":null
            }}))),
            "bakaWorkItems" => {
                call.reply(Ok(json!({"value":{"sessionId":"baka-1","items":[]}})));
            }
            "joinedRooms" => {
                call.reply(Ok(json!({"value":{"rooms":[]}})));
            }
            _ => {
                call.reply(Ok(json!({"value":{}})));
            }
        }
    });
}

fn watch_handlers(channel: &HostChannel, state: Arc<Mutex<WatchState>>) {
    let events = channel.clone();
    let subscribe_state = state.clone();
    channel.handle("ios.subscribe", move |mut call| {
        let request = call.take_data();
        let subscription_id = request["subscriptionId"].as_str().unwrap().to_string();
        if request["method"] == "catalog" {
            let page = subscribe_state.lock().unwrap().catalog_page();
            call.reply(Ok(json!({
                "rootId": "studio",
                "subscriptionId": subscription_id,
                "generation": 1
            })));
            events
                .send(
                    "ios.subscriptionItem",
                    json!({
                        "rootId": "studio",
                        "subscriptionId": subscription_id,
                        "generation": 1,
                        "item": page
                    }),
                )
                .unwrap();
            return;
        }
        if request["method"] == "watchSchedules" {
            let room = request["input"]["room"].as_bool() == Some(true);
            let page = {
                let mut state = subscribe_state.lock().unwrap();
                state.subscriptions.insert(subscription_id.clone(), room);
                state.page_for(room)
            };
            call.reply(Ok(json!({
                "rootId": "studio",
                "subscriptionId": subscription_id,
                "generation": 1
            })));
            events
                .send(
                    "ios.subscriptionItem",
                    json!({
                        "rootId": "studio",
                        "subscriptionId": subscription_id,
                        "generation": 1,
                        "item": page
                    }),
                )
                .unwrap();
            return;
        }
        call.reply(Ok(json!({
            "rootId": "studio",
            "subscriptionId": subscription_id,
            "generation": 1
        })));
    });

    let unsubscribe_state = state.clone();
    channel.handle("ios.unsubscribe", move |mut call| {
        let request = call.take_data();
        if let Some(id) = request["subscriptionId"].as_str() {
            unsubscribe_state.lock().unwrap().subscriptions.remove(id);
        }
        call.reply(Ok(json!({})));
    });
}

fn mutation_handler(
    channel: &HostChannel,
    state: Arc<Mutex<WatchState>>,
    mutations: Arc<Mutex<Vec<Value>>>,
) {
    let events = channel.clone();
    channel.handle("ios.hostMutate", move |mut call| {
        let request = call.take_data();
        assert_eq!(request["endpoint"], "agent");
        assert_eq!(request["method"], "schedule");
        let change = request["input"].clone();
        mutations.lock().unwrap().push(change.clone());
        let mut state = state.lock().unwrap();
        if state.conflict {
            state.conflict = false;
            call.reply(Ok(json!({"value":{"kind":"conflict","actual":9}})));
            return;
        }
        state.ordinary_revision += 1;
        let revision = state.ordinary_revision;
        let kind = change["kind"].as_str().unwrap_or("");
        let id = change["taskId"].as_str().unwrap_or("");
        if kind == "delete" {
            state.ordinary.retain(|task| task["id"] != id);
        }
        for task in &mut state.ordinary {
            task["revision"] = json!(revision);
            if task["id"] == id {
                match kind {
                    "pause" => {
                        task["status"] = json!("paused");
                        task["nextFireAt"] = Value::Null;
                    }
                    "resume" => {
                        task["status"] = json!("active");
                        task["nextFireAt"] = json!(1900000000000i64);
                    }
                    "delete" => {}
                    other => panic!("unexpected schedule change {other}"),
                }
            }
        }
        let ordinary_page = state.ordinary_full_page();
        let room_page = state.room_page();
        let subscriptions = state
            .subscriptions
            .iter()
            .map(|(id, room)| (id.clone(), *room))
            .collect::<Vec<_>>();
        drop(state);
        call.reply(Ok(json!({
            "value": {"kind":"committed","taskId": id,"revision": revision}
        })));
        for (subscription_id, room) in subscriptions {
            events
                .send(
                    "ios.subscriptionItem",
                    json!({
                        "rootId": "studio",
                        "subscriptionId": subscription_id,
                        "generation": 1,
                        "item": if room { room_page.clone() } else { ordinary_page.clone() }
                    }),
                )
                .unwrap();
        }
    });
}

fn open_automations(app: &mut Headless) {
    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Automations]").unwrap();
    app.press("role:button[Automations]").unwrap();
}

#[test]
fn mobile_automations_load_more_and_manage_ordinary_and_room_schedules() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot())));

    let state = Arc::new(Mutex::new(WatchState {
        ordinary: ordinary_tasks(),
        ordinary_revision: 5,
        ordinary_first_pending: true,
        rooms: room_tasks(),
        room_revision: 3,
        subscriptions: HashMap::new(),
        catalog: vec![],
        conflict: false,
    }));
    watch_handlers(&channel, state.clone());
    let queries = Arc::new(Mutex::new(Vec::<Value>::new()));
    host_queries(&channel, queries.clone(), state.clone());
    let mutations = Arc::new(Mutex::new(Vec::<Value>::new()));
    mutation_handler(&channel, state.clone(), mutations.clone());

    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.pinned.languages = Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    open_automations(&mut app);

    app.wait_for("Daily backup").unwrap();
    app.wait_for("Paused report").unwrap();
    app.wait_for("Room digest").unwrap();
    let texts = app.screen().texts().join(" ");
    assert!(texts.contains("Scheduled messages"), "{texts}");
    assert!(texts.contains("Next run:"), "{texts}");
    assert!(texts.contains("Every 1 days"), "{texts}");
    assert!(texts.contains("Once · "), "{texts}");
    assert!(
        !queries.lock().unwrap().iter().any(|request| {
            request["method"] == "schedules"
                && request["input"]["kind"] == "list"
                && request["input"]["cursor"] == "page-2"
        }),
        "schedule pages should load on demand"
    );

    app.press("role:button[Load more]").unwrap();
    app.wait_for("Broken cleanup").unwrap();
    let page_query = queries
        .lock()
        .unwrap()
        .iter()
        .find(|request| {
            request["method"] == "schedules"
                && request["input"]["kind"] == "list"
                && request["input"]["cursor"] == "page-2"
        })
        .cloned()
        .expect("load more should request the next page");
    assert_eq!(page_query["input"]["expectedRevision"], 5);

    app.press("role:button[Daily backup]").unwrap();
    app.wait_for("text:Send the standby report").unwrap();
    app.wait_for("role:button[Run now]").unwrap();
    app.wait_for("role:button[Edit]").unwrap();
    app.wait_for("role:button[Delete]").unwrap();
    app.press("role:button[Daily backup]").unwrap();
    app.wait_for_gone("text:Send the standby report", Duration::from_secs(3))
        .unwrap();

    app.press("role:button[Paused report]").unwrap();
    app.wait_for("role:button[Delete]").unwrap();
    app.on_dialog(|dialog| {
        assert!(
            dialog.buttons.iter().any(|button| button.text == "Delete"),
            "{:?}",
            dialog.buttons
        );
        DialogAnswer::Press("Delete".into())
    });
    app.press("role:button[Delete]").unwrap();
    let delete = wait_for_mutation(&mut app, &mutations, 0);
    assert_eq!(delete["kind"], "delete");
    assert_eq!(delete["taskId"], "task-paused");
    assert_eq!(delete["revision"], 5);
    app.wait_for_gone("text:Paused report", Duration::from_secs(3))
        .unwrap();

    state.lock().unwrap().conflict = true;
    app.press("role:button[Daily backup]").unwrap();
    app.wait_for("text:Send the standby report").unwrap();
    app.on_dialog(|dialog| {
        assert!(
            dialog.buttons.iter().any(|button| button.text == "Delete"),
            "{:?}",
            dialog.buttons
        );
        DialogAnswer::Press("Delete".into())
    });
    app.press("role:button[Delete]").unwrap();
    let conflict = wait_for_mutation(&mut app, &mutations, 1);
    assert_eq!(conflict["kind"], "delete");
    assert_eq!(conflict["taskId"], "task-active");
    assert_eq!(conflict["revision"], 6);
    app.wait_for("text:This automation changed. Reopen it to edit the latest version.")
        .unwrap();

    queries.lock().unwrap().clear();
    app.press("role:button[Room digest]").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if queries.lock().unwrap().iter().any(|request| {
            request["method"] == "observe" && request["input"]["sessionId"] == "room-1"
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "tapping a Room schedule should open its Room"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    }
}

#[test]
fn mobile_automations_open_with_android_entry_header_action_and_back() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot())));

    let state = Arc::new(Mutex::new(WatchState {
        ordinary: vec![task(
            "task-active",
            "Daily backup",
            "active",
            json!({"nextFireAt": 1900000000000i64, "lastOutcome": "ok"}),
        )],
        ordinary_revision: 5,
        ordinary_first_pending: false,
        rooms: vec![],
        room_revision: 3,
        subscriptions: HashMap::new(),
        catalog: vec![],
        conflict: false,
    }));
    watch_handlers(&channel, state.clone());
    let queries = Arc::new(Mutex::new(Vec::<Value>::new()));
    host_queries(&channel, queries, state.clone());
    let mutations = Arc::new(Mutex::new(Vec::<Value>::new()));
    mutation_handler(&channel, state, mutations.clone());

    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Android;
    config.pinned.languages = Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();
    open_automations(&mut app);
    app.wait_for("Daily backup").unwrap();

    app.press("role:button[Daily backup]").unwrap();
    app.wait_for("text:Send the standby report").unwrap();
    app.wait_for("role:switch[Enabled]").unwrap();
    app.press("role:switch[Enabled]").unwrap();
    let pause = wait_for_mutation(&mut app, &mutations, 0);
    assert_eq!(pause["kind"], "pause");
    assert_eq!(pause["taskId"], "task-active");
    assert_eq!(pause["revision"], 5);
    wait_until(&mut app, "paused task should lose its next run", |texts| {
        !texts.iter().any(|text| text.contains("Next run:"))
    });

    app.press("role:button[Daily backup]").unwrap();
    app.wait_for("text:Send the standby report").unwrap();
    app.wait_for("role:switch[Enabled]").unwrap();
    app.press("role:switch[Enabled]").unwrap();
    let resume = wait_for_mutation(&mut app, &mutations, 1);
    assert_eq!(resume["kind"], "resume");
    assert_eq!(resume["taskId"], "task-active");
    assert_eq!(resume["revision"], 6);
    wait_until(&mut app, "resumed task should show its next run", |texts| {
        texts.iter().any(|text| text.contains("Next run:"))
    });

    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:header[New automation]").unwrap();
    app.press("role:button[Cancel]").unwrap();
    app.wait_for_gone("role:header[New automation]", Duration::from_secs(3))
        .unwrap();

    app.back().unwrap();
    app.wait_for("role:button[Automations]").unwrap();
}

fn catalog_session(id: &str, title: &str, kind: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "kind": kind,
        "activity": "idle",
        "parentSessionId": null,
        "branch": null,
        "labels": [],
        "dataSource": {"stateDomain": "test", "deployment": "test", "namespace": []},
        "permissions": {"access": "read_only", "requestPermissions": false},
        "boundaryRevision": 1,
        "binding": {"id": id, "permissionEpoch": 1},
        "workspace": {"path": "/tmp/ops"},
        "revision": 1,
        "createdAt": 1,
        "updatedAt": 1,
        "archived": false,
        "pinned": false,
        "hasUnread": false,
        "tailMessageId": null
    })
}

fn android_menu_command(app: &mut Headless, label: &str) -> (String, Value) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        for node in app.screen().layout_nodes() {
            let selector = format!("view:{}", node.id);
            let Ok(Some(native)) = app.screen().native_component(&selector) else {
                continue;
            };
            if &*native.name != "nsh/menu-button" {
                continue;
            }
            let Some(items) = native.props.get("items").and_then(|value| value.as_array()) else {
                continue;
            };
            if let Some(item) = items.iter().find(|item| item["label"] == label) {
                return (selector, item["id"].clone());
            }
        }
        assert!(
            Instant::now() < deadline,
            "Android menu item `{label}` did not become available"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    }
}

#[test]
fn mobile_automations_open_from_android_chat_and_room_entries() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot())));

    let mut room = catalog_session("room-1", "Android room", "room");
    room["roomAgents"] = json!(1);
    let state = Arc::new(Mutex::new(WatchState {
        ordinary: ordinary_tasks(),
        ordinary_revision: 5,
        ordinary_first_pending: false,
        rooms: room_tasks(),
        room_revision: 3,
        subscriptions: HashMap::new(),
        catalog: vec![catalog_session("chat-1", "Android chat", "agent"), room],
        conflict: false,
    }));
    watch_handlers(&channel, state.clone());
    let queries = Arc::new(Mutex::new(Vec::<Value>::new()));
    host_queries(&channel, queries.clone(), state.clone());
    let mutations = Arc::new(Mutex::new(Vec::<Value>::new()));
    mutation_handler(&channel, state, mutations);

    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Android;
    config.pinned.languages = Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();

    app.wait_for("role:button[Conversation: Android chat]")
        .unwrap();
    app.press("role:button[Conversation: Android chat]")
        .unwrap();
    let (selector, id) = android_menu_command(&mut app, "Automations");
    app.native_event(&selector, "select", id).unwrap();
    app.wait_for("role:button[This conversation]").unwrap();
    app.wait_for("Daily backup").unwrap();

    app.back().unwrap();
    app.back().unwrap();
    app.wait_for("role:button[Conversation: Android room]")
        .unwrap();
    app.press("role:button[Conversation: Android room]")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if queries.lock().unwrap().iter().any(|request| {
            request["method"] == "roomState" && request["input"]["sessionId"] == "room-1"
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "opening the Room should read its state"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    }
    let (selector, id) = android_menu_command(&mut app, "Scheduled messages");
    app.native_event(&selector, "select", id).unwrap();
    app.wait_for("role:button[New scheduled message]").unwrap();
    app.wait_for("Room digest").unwrap();
}

#[test]
fn mobile_automations_show_device_local_fire_times_with_schedule_timezone() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot())));

    let state = Arc::new(Mutex::new(WatchState {
        ordinary: vec![task(
            "task-active",
            "Daily backup",
            "active",
            json!({
                "timezone": "America/New_York",
                "nextFireAt": 1900000000000i64,
                "lastFireAt": 1900000000000i64,
                "lastOutcome": "ok"
            }),
        )],
        ordinary_revision: 5,
        ordinary_first_pending: false,
        rooms: vec![],
        room_revision: 3,
        subscriptions: HashMap::new(),
        catalog: vec![],
        conflict: false,
    }));
    watch_handlers(&channel, state.clone());
    let queries = Arc::new(Mutex::new(Vec::<Value>::new()));
    host_queries(&channel, queries, state.clone());
    let mutations = Arc::new(Mutex::new(Vec::<Value>::new()));
    mutation_handler(&channel, state, mutations);

    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.environment.os = Os::Android;
    config.pinned.languages = Languages::parse(["en"]);
    config.pinned.time_zone = Some(TimeZone::parse("Asia/Shanghai").unwrap());
    let mut app = Headless::start(config).unwrap();
    open_automations(&mut app);
    app.wait_for("Daily backup").unwrap();

    let texts = app.screen().texts().join(" ");
    assert!(texts.contains("Every 1 days"), "{texts}");
    assert!(texts.contains("(America/New_York)"), "{texts}");
    assert!(texts.contains("Next run: Mar 18, 01:46"), "{texts}");
    assert!(!texts.contains("Mar 17, 13:46"), "{texts}");

    app.press("role:button[Daily backup]").unwrap();
    app.wait_for("text:Send the standby report").unwrap();
    assert!(
        app.screen()
            .texts()
            .join(" ")
            .contains("Last run: Mar 18, 01:46"),
        "{}",
        app.screen().texts().join(" ")
    );
}
