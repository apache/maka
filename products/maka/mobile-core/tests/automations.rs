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
use nsh_engine::HostChannel;
use nsh_testing::{DialogAnswer, Headless};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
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
            "task-failed",
            "Broken cleanup",
            "completed",
            json!({
                "revision": 5,
                "lastOutcome": "failed",
                "lastError": "Host rejected delivery",
                "fireCount": 2
            }),
        ),
    ]
}

fn counts(tasks: &[Value]) -> Value {
    let mut active = 0;
    let mut paused = 0;
    let mut finished = 0;
    for task in tasks {
        match task["status"].as_str().unwrap_or("") {
            "completed" | "expired" => finished += 1,
            "paused" => {
                active += 1;
                paused += 1;
            }
            _ => active += 1,
        }
    }
    json!({
        "active": active - paused,
        "paused": paused,
        "finished": finished,
        "clearableFinished": finished,
        "total": tasks.len()
    })
}

struct WatchState {
    ordinary_tasks: Vec<Value>,
    ordinary_revision: u64,
    ordinary_first_pending: bool,
    room_tasks: Vec<Value>,
    room_revision: u64,
    subscriptions: HashMap<String, bool>,
    conflict: bool,
}

impl WatchState {
    fn ordinary_full_page(&self) -> Value {
        json!({
            "kind": "page",
            "revision": self.ordinary_revision,
            "counts": counts(&self.ordinary_tasks),
            "tasks": self.ordinary_tasks
        })
    }

    fn ordinary_first_page(&self) -> Value {
        json!({
            "kind": "page",
            "revision": self.ordinary_revision,
            "counts": counts(&self.ordinary_tasks),
            "tasks": self.ordinary_tasks.iter().take(2).collect::<Vec<_>>(),
            "nextCursor": "page-2"
        })
    }

    fn room_page(&self) -> Value {
        json!({
            "kind": "page",
            "revision": self.room_revision,
            "counts": counts(&self.room_tasks),
            "tasks": self.room_tasks
        })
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
}

fn wait_until(app: &mut Headless, label: &str, mut condition: impl FnMut(&[String]) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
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
        assert!(
            std::time::Instant::now() < deadline,
            "{label}; on screen: {texts:?}"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    }
}

#[test]
fn mobile_automations_lists_paginates_and_manages_ordinary_and_room_schedules() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let channel = HostChannel::new();
    channel.handle("ios.bootstrap", |call| call.reply(Ok(snapshot())));

    let state = Arc::new(Mutex::new(WatchState {
        ordinary_tasks: ordinary_tasks(),
        ordinary_revision: 5,
        ordinary_first_pending: true,
        room_tasks: vec![task(
            "task-room",
            "Room digest",
            "active",
            json!({
                "room": true,
                "sessionId": "room-1",
                "sessionTitle": "Design Room",
                "schedule": {"kind":"once","runAt": 1900000000000i64},
                "nextFireAt": 1900000000000i64
            }),
        )],
        room_revision: 3,
        subscriptions: HashMap::new(),
        conflict: false,
    }));

    let events = channel.clone();
    let subscribe_state = state.clone();
    channel.handle("ios.subscribe", move |mut call| {
        let request = call.take_data();
        let subscription_id = request["subscriptionId"].as_str().unwrap().to_string();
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

    let queries = Arc::new(Mutex::new(Vec::<Value>::new()));
    let query_log = queries.clone();
    let page2 = task(
        "task-failed",
        "Broken cleanup",
        "completed",
        json!({
            "revision": 5,
            "lastOutcome": "failed",
            "lastError": "Host rejected delivery",
            "fireCount": 2
        }),
    );
    channel.handle("ios.hostQuery", move |mut call| {
        let request = call.take_data();
        query_log.lock().unwrap().push(request.clone());
        match request["method"].as_str().unwrap_or("") {
            "schedules" => {
                assert_eq!(request["input"]["kind"], "list");
                assert_eq!(request["input"]["cursor"], "page-2");
                assert_eq!(request["input"]["expectedRevision"], 5);
                call.reply(Ok(json!({
                    "value": {"kind":"page","revision":5,"tasks":[page2.clone()]}
                })));
            }
            "observe" => {
                call.reply(Err("test room unavailable".into()));
            }
            "list" => {
                call.reply(Ok(
                    json!({"value":{"sessions":[],"nextCursor":null,"revision":"1"}}),
                ));
            }
            "bakaOutbox" => {
                call.reply(Ok(json!({"value":{
                    "enabled":true,"sessionId":"baka-1","activeSessionId":"baka-1","isBaka":true,
                    "through":0,"openChoices":[],"messages":[],"readThrough":0,"preview":"",
                    "nextAfter":null
                }})));
            }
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

    let mutations = Arc::new(Mutex::new(Vec::<Value>::new()));
    let mutation_log = mutations.clone();
    let mutation_state = state.clone();
    let mutation_events = channel.clone();
    channel.handle("ios.hostMutate", move |mut call| {
        let request = call.take_data();
        assert_eq!(request["endpoint"], "agent");
        assert_eq!(request["method"], "schedule");
        mutation_log.lock().unwrap().push(request["input"].clone());
        let change = &request["input"];
        let kind = change["kind"].as_str().unwrap_or("");
        let id = change["taskId"].as_str().unwrap_or("");
        let mut state = mutation_state.lock().unwrap();
        if state.conflict {
            state.conflict = false;
            call.reply(Ok(json!({"value":{"kind":"conflict","actual":9}})));
            return;
        }
        state.ordinary_revision += 1;
        let revision = state.ordinary_revision;
        match kind {
            "pause" | "resume" => {
                let status = if kind == "pause" { "paused" } else { "active" };
                for task in &mut state.ordinary_tasks {
                    task["revision"] = json!(revision);
                    if task["id"] == id {
                        task["status"] = json!(status);
                        if status == "paused" {
                            task["nextFireAt"] = Value::Null;
                        } else {
                            task["nextFireAt"] = json!(1900000000000i64);
                        }
                    }
                }
            }
            "delete" => {
                state.ordinary_tasks.retain(|task| task["id"] != id);
                for task in &mut state.ordinary_tasks {
                    task["revision"] = json!(revision);
                }
            }
            other => panic!("unexpected schedule change {other}"),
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
            mutation_events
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

    let mut config = engine_config(channel, runtime.handle().clone());
    config.environment.tab_bar = false;
    config.pinned.languages = nsh_core::platform::Languages::parse(["en"]);
    let mut app = Headless::start(config).unwrap();

    app.wait_for("role:button[Settings]").unwrap();
    app.press("role:button[Settings]").unwrap();
    app.wait_for("role:button[Computer: Studio]").unwrap();
    app.press("role:button[Computer: Studio]").unwrap();
    app.wait_for("role:button[Automations]").unwrap();
    app.press("role:button[Automations]").unwrap();

    app.wait_for("Daily backup").unwrap();
    app.wait_for("Paused report").unwrap();
    app.wait_for("Room digest").unwrap();
    let texts = app.screen().texts().join(" ");
    assert!(texts.contains("Scheduled in rooms (1)"), "{texts}");
    assert!(texts.contains("Next run:"), "{texts}");
    assert!(
        queries
            .lock()
            .unwrap()
            .iter()
            .any(|request| request["method"] == "schedules"
                && request["input"]["cursor"] == "page-2"),
        "later schedule pages should be drained"
    );

    app.type_text("text:Search automations…", "Paused").unwrap();
    app.wait_for("Paused report").unwrap();
    app.wait_for_gone("text:Daily backup", Duration::from_secs(3))
        .unwrap();
    app.press("role:button[Clear search]").unwrap();
    app.wait_for("Daily backup").unwrap();

    app.on_dialog(|dialog| {
        assert!(dialog.buttons.iter().any(|button| button.text == "Pause"));
        DialogAnswer::Press("Pause".into())
    });
    app.press("id:automation-row:task-active").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let pause = loop {
        let list = mutations.lock().unwrap().clone();
        if let Some(entry) = list.first() {
            break entry.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pause mutation not sent"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    };
    assert_eq!(pause["kind"], "pause");
    assert_eq!(pause["taskId"], "task-active");
    assert_eq!(pause["revision"], 5);
    wait_until(&mut app, "paused task should lose its next run", |texts| {
        !texts.iter().any(|text| text.contains("Ops\nNext run:"))
    });

    app.on_dialog(|dialog| {
        assert!(
            dialog.buttons.iter().any(|button| button.text == "Resume"),
            "{:?}",
            dialog.buttons
        );
        DialogAnswer::Press("Resume".into())
    });
    app.press("id:automation-row:task-active").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let resume = loop {
        let list = mutations.lock().unwrap().clone();
        if let Some(entry) = list.get(1) {
            break entry.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "resume mutation not sent"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    };
    assert_eq!(resume["kind"], "resume");
    assert_eq!(resume["taskId"], "task-active");
    assert_eq!(resume["revision"], 6);
    wait_until(&mut app, "resumed task should show its next run", |texts| {
        texts.iter().any(|text| text.contains("Ops\nNext run:"))
    });

    app.on_dialog(|dialog| {
        assert!(dialog.buttons.iter().any(|button| button.text == "Delete"));
        DialogAnswer::Press("Delete".into())
    });
    app.press("id:automation-row:task-paused").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let delete = loop {
        let list = mutations.lock().unwrap().clone();
        if let Some(entry) = list.get(2) {
            break entry.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "delete mutation not sent"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    };
    assert_eq!(delete["kind"], "delete");
    assert_eq!(delete["taskId"], "task-paused");
    assert_eq!(delete["revision"], 7);
    app.wait_for_gone("text:Paused report", Duration::from_secs(3))
        .unwrap();

    state.lock().unwrap().conflict = true;
    app.on_dialog(|dialog| {
        assert!(
            dialog.buttons.iter().any(|button| button.text == "Pause"),
            "{:?}",
            dialog.buttons
        );
        DialogAnswer::Press("Pause".into())
    });
    app.press("id:automation-row:task-active").unwrap();
    app.wait_for("text:This automation changed. Reopen it to edit the latest version.")
        .unwrap();

    queries.lock().unwrap().clear();
    app.press("id:room-automation-row:task-room").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let opened = loop {
        if let Some(request) = queries
            .lock()
            .unwrap()
            .iter()
            .find(|request| request["method"] == "observe")
            .cloned()
        {
            break request;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "tapping a Room schedule should open its Room"
        );
        app.wait(Duration::from_millis(10)).unwrap();
    };
    assert_eq!(opened["input"]["sessionId"], "room-1");
}
