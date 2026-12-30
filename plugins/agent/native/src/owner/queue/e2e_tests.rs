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

use crate::owner::settings_test_support::*;
use maka_agent_engine::{DriverExit, RunError};
use maka_agent_facts::durable::{Fact, RunId, Terminal};
use maka_event_log::StoreError;
use maka_host_runtime::application::{NativeRequest, Subscription};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::{sync::oneshot, time::Instant};
use tokio_util::sync::CancellationToken;

fn codex_backend() -> Value {
    json!({
        "kind": "executor",
        "selection": {
            "executor": "external",
            "settings": { "runtime": "codex" }
        }
    })
}

async fn wait_for_condition(label: &str, mut check: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
}

#[tokio::test]
async fn room_agents_stay_hidden_until_direct_message_pin_or_explicit_move() {
    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await;
    let fx = Boundary::open_with(
        mock,
        false,
        "read_only",
        Some(crate::owner::SandboxMode::ReadOnly),
    )
    .await;
    let room = fx
        .mutate(
            "create",
            json!({
                "kind": "room", "title": "Team", "labels": [],
                "workspace": {"kind": "directory", "path": fx.ws_path}
            }),
        )
        .await;
    let room_id = room["session"]["id"].as_str().unwrap();
    let home = json!({"kind": "local", "roomSessionId": room_id});
    let create = async |title: &str, mut input: Value| {
        input["title"] = json!(title);
        input["labels"] = json!([]);
        input["backend"] = fx.backend();
        input["workspace"] = json!({"kind": "session", "sessionId": room_id});
        let created = fx.mutate("create", input).await;
        assert_eq!(created["kind"], "created", "{created}");
        created["session"].clone()
    };
    let existing = create("Existing", json!({})).await;
    assert_eq!(existing["permissions"]["access"], "read_only");
    let dm = create("Direct", json!({"homeRoom": home})).await;
    let pin = create("Pin", json!({"homeRoom": home})).await;
    let moved = create("Move", json!({"homeRoom": home})).await;
    assert_eq!(dm["permissions"]["access"], "danger_full_access");
    assert!(dm["parentSessionId"].is_null());
    let joined = fx
        .mutate(
            "roomManage",
            json!({
                "sessionId": room_id,
                "action": {"kind": "add_members", "memberSessionIds": [
                    existing["id"], dm["id"], pin["id"], moved["id"]
                ]}
            }),
        )
        .await;
    assert_eq!(joined["added"].as_array().unwrap().len(), 4, "{joined}");
    let posted = fx
        .mutate(
            "send",
            json!({"sessionId": room_id, "message": "Room task", "mentions": [dm["id"]]}),
        )
        .await;
    let delivery = &posted["deliveries"][0];
    assert_eq!(delivery["kind"], "accepted", "{posted}");
    let dm_id = dm["id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(15), fx.wait_done(dm_id, delivery))
        .await
        .expect("room task completed");
    let update = async |session: &Value, mut fields: Value| {
        fields["sessionId"] = session["id"].clone();
        fields["expectedRevision"] = session["revision"].clone();
        fields["labels"] = json!(["team"]);
        fields["title"] = session["title"].clone();
        let result = fx.mutate("metadata", fields).await;
        assert_eq!(result["kind"], "committed", "{result}");
        result["session"].clone()
    };
    let unpinned = update(&pin, json!({"pinned": false})).await;
    assert_eq!(unpinned["labels"], json!(["team"]));
    assert_eq!(unpinned["homeRoom"], home);
    let roots = async || {
        fx.query(
            "list",
            json!({"kind": "agent", "filter": "all", "rootsOnly": true, "position": {"kind": "start"}}),
        )
        .await
    };
    let before = roots().await;
    assert_eq!(before["sessions"].as_array().unwrap().len(), 1, "{before}");
    assert_eq!(before["sessions"][0]["id"], existing["id"]);

    let pinned = update(&unpinned, json!({"pinned": true})).await;
    let unpinned = update(&pinned, json!({"pinned": false})).await;
    assert!(unpinned.get("homeRoom").is_none());
    let promoted = update(&moved, json!({"moveToConversations": true})).await;
    assert!(promoted.get("homeRoom").is_none());
    assert!(!promoted["pinned"].as_bool().unwrap());
    let sent = fx.send(dm_id, json!("Private question")).await;
    let after = roots().await;
    let sessions = after["sessions"].as_array().unwrap();
    for agent in [&existing, &dm, &pin, &moved] {
        let session = sessions.iter().find(|s| s["id"] == agent["id"]).unwrap();
        assert!(session.get("homeRoom").is_none(), "{session}");
    }
    let guest = create("Guest", json!({"guestAgent": true})).await;
    assert_eq!(guest["permissions"]["access"], "danger_full_access");
    tokio::time::timeout(Duration::from_secs(15), fx.wait_done(dm_id, &sent))
        .await
        .expect("private message completed");
    fx.shutdown().await;
}

#[tokio::test]
async fn activated_queue_parks_disabled_codex_without_blocking_and_unblocks_on_retract_or_reenable()
{
    let held_calls = Arc::new(AtomicUsize::new(0));
    let release = CancellationToken::new();
    let (h, r) = (held_calls.clone(), release.clone());
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let (h, r) = (h.clone(), r.clone());
        let text = last_user(&request).to_owned();
        async move {
            if text == "hold" && !r.is_cancelled() {
                h.fetch_add(1, Ordering::SeqCst);
                r.cancelled().await;
            }
            reply("ok")
        }
    })
    .await;

    // Start with codex enabled so real `send` RPCs can freeze and queue codex
    // follow-ups behind in-flight native turns.
    let codex_enabled = json!({
        "runtimes": { "claude": true, "codex": true },
        "commands": { "codex": { "executable": "/nonexistent-test-codex-bin" } }
    });
    let mut fx = Boundary::open_with_external(mock, Some(codex_enabled.clone())).await;

    let s_retract = fx.create_session_with_tools("retract", &[]).await;
    let s_reenable = fx.create_session_with_tools("reenable", &[]).await;
    let hold_1 = fx.send(&s_retract, json!("hold")).await;
    let hold_2 = fx.send(&s_reenable, json!("hold")).await;
    wait_for_condition("both hold turns in flight", || async {
        held_calls.load(Ordering::SeqCst) >= 2
    })
    .await;

    let blocked_codex = fx
        .send(
            &s_retract,
            json!({
                "message": "blocked-codex",
                "delivery": "queue",
                "backend": codex_backend(),
            }),
        )
        .await;
    let follower = fx
        .send(
            &s_retract,
            json!({
                "message": "follower-model",
                "delivery": "queue",
                "backend": fx.backend(),
            }),
        )
        .await;
    let reopen_codex = fx
        .send(
            &s_reenable,
            json!({
                "message": "reopen-codex",
                "delivery": "queue",
                "backend": codex_backend(),
            }),
        )
        .await;

    // Reactivate with codex disabled BEFORE releasing the hold turns so
    // activation 1 cannot admit codex; once released, activation 2's live
    // Owner::activated() scheduler completes the holds and parks both codex
    // follow-ups without consuming them or blocking unrelated sessions.
    fx.reactivate_external(Some(json!({
        "runtimes": { "claude": true, "codex": false }
    })))
    .await;
    release.cancel();

    fx.wait_done(&s_retract, &hold_1).await;
    fx.wait_done(&s_reenable, &hold_2).await;

    let s_other = fx.create_session_with_tools("unrelated", &[]).await;
    let other_sent = fx.send(&s_other, json!("unrelated")).await;
    fx.wait_done(&s_other, &other_sent).await;

    let q_retract = fx.query("queue", json!({ "sessionId": s_retract })).await;
    let entries = q_retract["entries"].as_array().expect("queue entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["messageId"], blocked_codex["messageId"]);
    assert_eq!(entries[1]["messageId"], follower["messageId"]);

    let q_reenable = fx.query("queue", json!({ "sessionId": s_reenable })).await;
    assert_eq!(q_reenable["entries"].as_array().expect("entries").len(), 1);

    // Retracting the parked head via real editQueue immediately unblocks the
    // queued follower on the live Owner::activated() loop.
    let edited = fx
        .mutate(
            "editQueue",
            json!({
                "sessionId": s_retract,
                "expectedRevision": q_retract["revision"],
                "edit": {
                    "kind": "retract",
                    "messageId": blocked_codex["messageId"]
                }
            }),
        )
        .await;
    assert_eq!(edited["kind"], "committed", "{edited}");
    fx.wait_done(&s_retract, &follower).await;

    // Re-enabling codex in a new activation automatically admits and drains
    // the persisted codex follow-up via Owner::activated().
    fx.reactivate_external(Some(codex_enabled)).await;
    let target = json!({ "kind": "message", "messageId": reopen_codex["messageId"] });
    wait_for_condition("re-enabled codex admission", || async {
        let q = fx.query("queue", json!({ "sessionId": s_reenable })).await;
        let work = fx
            .query("work", json!({ "sessionId": s_reenable, "target": target }))
            .await;
        q["entries"].as_array().is_some_and(Vec::is_empty) && work["kind"] == "delivered"
    })
    .await;
}

#[tokio::test]
async fn remote_edit_queue_rejects_non_user_origins_and_preserves_reorder_contract() {
    let hold_baka_started = Arc::new(AtomicUsize::new(0));
    let release_baka = CancellationToken::new();
    let (h, r) = (hold_baka_started.clone(), release_baka.clone());
    let (script, handling, finish) = Script::new();
    let mock = mock_ai(script, move |script, request, n| {
        let (h, r) = (h.clone(), r.clone());
        let text = strip_user_message_id_header(last_baka_user(&request)).to_owned();
        async move {
            if text.contains("spawn-watched-worker") && tools_after_last_user(&request) == 0 {
                return tool_call(
                    format!("spawn-worker-{n}"),
                    "SessionCreate",
                    json!({
                        "title": "Watched Worker",
                        "labels": [],
                        "tools": ["SessionSend"]
                    }),
                );
            }
            if text.contains(r#""kind":"baka_worker""#) {
                script.pause().await;
            }
            if text == "hold-baka" && !r.is_cancelled() {
                h.fetch_add(1, Ordering::SeqCst);
                r.cancelled().await;
            }
            reply("ok")
        }
    })
    .await;

    let fx = Boundary::open(mock, true).await;
    let opened = fx
        .mutate(
            "openBaka",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"]
        .as_str()
        .expect("baka session id")
        .to_owned();

    // Let the Baka create a watched child worker so worker run completions emit MessageOrigin::BakaWorker.
    let spawn_sent = fx
        .send(
            &baka,
            json!({ "message": "spawn-watched-worker", "backend": fx.backend() }),
        )
        .await;
    fx.wait_done(&baka, &spawn_sent).await;
    fx.wait_idle(&baka).await;

    let listed = fx
        .query(
            "list",
            json!({ "filter": "all", "position": { "kind": "start" } }),
        )
        .await;
    let worker = listed["items"]
        .as_array()
        .or_else(|| listed["sessions"].as_array())
        .unwrap_or_else(|| panic!("unexpected list response: {listed}"))
        .iter()
        .find(|s| s["title"] == "Watched Worker")
        .and_then(|s| s["id"].as_str())
        .expect("watched worker session")
        .to_owned();

    // Hold the Baka on an active turn so subsequent queue entries stay pending.
    let hold_sent = fx.send(&baka, json!("hold-baka")).await;
    wait_for_condition("baka hold turn in flight", || async {
        hold_baka_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let u1 = fx
        .send(
            &baka,
            json!({ "message": "user-first", "delivery": "queue" }),
        )
        .await;
    let u2 = fx
        .send(
            &baka,
            json!({ "message": "user-second", "delivery": "queue" }),
        )
        .await;

    // Trigger an independent worker turn; when it finishes, wake.rs enqueues a BakaWorker notice on the busy Baka.
    let worker_sent = fx.send(&worker, json!("worker-finish")).await;
    fx.wait_done(&worker, &worker_sent).await;

    wait_for_condition("baka_worker entry queued on busy baka", || async {
        let q = fx.query("queue", json!({ "sessionId": baka })).await;
        q["entries"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|e| e["origin"]["kind"] == "baka_worker"))
    })
    .await;

    let q = fx.query("queue", json!({ "sessionId": baka })).await;
    let entries = q["entries"].as_array().expect("queue entries");
    let work = fx.query("bakaWorkItems", json!({})).await;
    assert_eq!(work["items"][0]["bucket"], "in_progress");
    assert_eq!(work["items"][0]["members"][0]["working"], false);
    assert_eq!(work["items"][0]["members"][0]["archived"], false);
    let worker_entry = entries
        .iter()
        .find(|e| e["origin"]["kind"] == "baka_worker")
        .expect("baka_worker entry");
    let worker_msg_id = worker_entry["messageId"]
        .as_str()
        .expect("baka_worker messageId")
        .to_owned();
    let rev = q["revision"].as_u64().expect("revision");

    // Identity::Remote must not update, promote, or retract non-user origin queue entries.
    for edit in [
        json!({ "kind": "update", "messageId": worker_msg_id, "message": "tampered" }),
        json!({ "kind": "promote", "messageId": worker_msg_id }),
        json!({ "kind": "retract", "messageId": worker_msg_id }),
    ] {
        let res = fx
            .mutate(
                "editQueue",
                json!({
                    "sessionId": baka,
                    "expectedRevision": rev,
                    "edit": edit,
                }),
            )
            .await;
        assert_eq!(res["kind"], "rejected", "{res}");
        assert_eq!(res["reason"], "not_your_message", "{res}");
    }

    // Reordering user follow-ups while keeping baka_worker in the complete followup lane still commits.
    let reordered_ids: Vec<String> = vec![
        u2["messageId"].as_str().unwrap().to_owned(),
        u1["messageId"].as_str().unwrap().to_owned(),
        worker_msg_id.clone(),
    ];
    let reordered = fx
        .mutate(
            "editQueue",
            json!({
                "sessionId": baka,
                "expectedRevision": rev,
                "edit": { "kind": "reorder", "messageIds": reordered_ids },
            }),
        )
        .await;
    assert_eq!(reordered["kind"], "committed", "{reordered}");
    let rev = reordered["revision"].as_u64().expect("new revision");

    // Legitimate user follow-up edit & retract still succeed.
    let edited = fx
        .mutate(
            "editQueue",
            json!({
                "sessionId": baka,
                "expectedRevision": rev,
                "edit": {
                    "kind": "update",
                    "messageId": u1["messageId"],
                    "message": "user-first-edited"
                },
            }),
        )
        .await;
    assert_eq!(edited["kind"], "committed", "{edited}");
    let rev = edited["revision"].as_u64().expect("edited revision");

    let retracted = fx
        .mutate(
            "editQueue",
            json!({
                "sessionId": baka,
                "expectedRevision": rev,
                "edit": {
                    "kind": "retract",
                    "messageId": u2["messageId"],
                },
            }),
        )
        .await;
    assert_eq!(retracted["kind"], "committed", "{retracted}");

    release_baka.cancel();
    fx.wait_done(&baka, &hold_sent).await;
    tokio::time::timeout(Duration::from_secs(15), handling)
        .await
        .expect("Baka started processing the report")
        .unwrap();
    fx.owner.run_baka_wake_pass().await.unwrap();
    let processing = fx.query("bakaWorkItems", json!({})).await;
    assert_eq!(processing["items"][0]["bucket"], "in_progress");
    assert_eq!(processing["items"][0]["members"][0]["archived"], false);
    finish.send(()).unwrap();
    wait_for_condition("worker settled after Baka handled its report", || async {
        fx.query("bakaWorkItems", json!({})).await["items"][0]["bucket"] == "done"
    })
    .await;
    let observed = fx.query("observe", json!({"sessionId":worker})).await;
    assert_eq!(observed["session"]["archived"], false);
    assert_eq!(observed["session"]["hasUnread"], false);
    let list = fx
        .query(
            "list",
            json!({"filter":"active_or_unread","position":{"kind":"start"}}),
        )
        .await;
    let sessions = list["sessions"].as_array().unwrap();
    assert!(sessions.iter().all(|row| row["id"] != worker));
    fx.wait_idle(&baka).await;
    fx.shutdown().await;
}

async fn last_session_send_result(fx: &Boundary, session: &str) -> Value {
    let history = fx
        .query(
            "history",
            json!({ "sessionId": session, "position": { "kind": "tail" } }),
        )
        .await;
    let raw = history["chunks"]
        .as_array()
        .expect("history chunks")
        .iter()
        .rev()
        .find(|row| row["role"] == "tool_result" && row["tool"]["call"]["name"] == "SessionSend")
        .and_then(|row| row["text"].as_str())
        .unwrap_or_else(|| panic!("missing SessionSend tool_result in {history}"));
    serde_json::from_str(raw).unwrap_or_else(|e| panic!("invalid SessionSend JSON ({e}): {raw}"))
}

#[tokio::test]
async fn session_send_to_baka_defaults_to_queue_without_completion_while_non_baka_steers() {
    let hold_baka_started = Arc::new(AtomicUsize::new(0));
    let hold_peer_started = Arc::new(AtomicUsize::new(0));
    let hold_disabled_baka_started = Arc::new(AtomicUsize::new(0));
    let peer_steered = Arc::new(AtomicUsize::new(0));
    let disabled_baka_steered = Arc::new(AtomicUsize::new(0));
    let baka_steered_during_hold = Arc::new(AtomicUsize::new(0));
    let release_baka = CancellationToken::new();
    let release_peer = CancellationToken::new();
    let release_disabled_baka = CancellationToken::new();

    let baka_target = Arc::new(tokio::sync::Mutex::new(String::new()));
    let peer_target = Arc::new(tokio::sync::Mutex::new(String::new()));

    let (hb, hp, hdb, ps, dbs, bs, rb, rp, rdb, bt, pt) = (
        hold_baka_started.clone(),
        hold_peer_started.clone(),
        hold_disabled_baka_started.clone(),
        peer_steered.clone(),
        disabled_baka_steered.clone(),
        baka_steered_during_hold.clone(),
        release_baka.clone(),
        release_peer.clone(),
        release_disabled_baka.clone(),
        baka_target.clone(),
        peer_target.clone(),
    );
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, n| {
        let (hb, hp, hdb, ps, dbs, bs, rb, rp, rdb, bt, pt) = (
            hb.clone(),
            hp.clone(),
            hdb.clone(),
            ps.clone(),
            dbs.clone(),
            bs.clone(),
            rb.clone(),
            rp.clone(),
            rdb.clone(),
            bt.clone(),
            pt.clone(),
        );
        let text =
            crate::owner::settings_test_support::strip_user_message_id_header(last_user(&request))
                .to_owned();
        async move {
            if text.contains("worker-report-to-baka") {
                if !rb.is_cancelled() {
                    bs.fetch_add(1, Ordering::SeqCst);
                }
                return reply("baka-report-done");
            }
            if text == "hold-baka" {
                if !rb.is_cancelled() {
                    hb.fetch_add(1, Ordering::SeqCst);
                    rb.cancelled().await;
                }
                return reply("baka-hold-done");
            }
            if text.contains("peer-report-steers") {
                if !rp.is_cancelled() {
                    ps.fetch_add(1, Ordering::SeqCst);
                }
                return reply("peer-got-steer");
            }
            if text == "hold-peer" {
                if !rp.is_cancelled() {
                    hp.fetch_add(1, Ordering::SeqCst);
                    rp.cancelled().await;
                }
                return reply("peer-hold-done");
            }
            if text.contains("disabled-baka-steers") {
                if !rdb.is_cancelled() {
                    dbs.fetch_add(1, Ordering::SeqCst);
                }
                return reply("disabled-baka-got-steer");
            }
            if text == "hold-disabled-baka" {
                if !rdb.is_cancelled() {
                    hdb.fetch_add(1, Ordering::SeqCst);
                    rdb.cancelled().await;
                }
                return reply("disabled-baka-hold-done");
            }
            if text == "send-to-baka-default" && tools_after_last_user(&request) == 0 {
                let target = bt.lock().await.clone();
                return tool_call(
                    format!("send-baka-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId": target,
                        "message": "worker-report-to-baka"
                    }),
                );
            }
            if text == "send-to-disabled-baka-default" && tools_after_last_user(&request) == 0 {
                let target = bt.lock().await.clone();
                return tool_call(
                    format!("send-disabled-baka-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId": target,
                        "message": "disabled-baka-steers"
                    }),
                );
            }
            if text == "spawn-peer-worker" && tools_after_last_user(&request) == 0 {
                return tool_call(
                    format!("spawn-peer-worker-{n}"),
                    "SessionCreate",
                    json!({
                        "title": "Peer Worker",
                        "labels": [],
                        "tools": ["SessionSend"]
                    }),
                );
            }
            if text == "send-to-peer-default" && tools_after_last_user(&request) == 0 {
                let target = pt.lock().await.clone();
                return tool_call(
                    format!("send-peer-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId": target,
                        "message": "peer-report-steers"
                    }),
                );
            }
            reply("ok")
        }
    })
    .await;

    let mut fx = Boundary::open_with(
        mock,
        true,
        "danger_full_access",
        Some(crate::owner::SandboxMode::DangerFullAccess),
    )
    .await;
    let opened = fx
        .mutate(
            "openBaka",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"]
        .as_str()
        .expect("baka session id")
        .to_owned();
    *baka_target.lock().await = baka.clone();

    let baka_caller = fx
        .create_session_with_tools("worker-to-baka", &["SessionSend"])
        .await;
    let peer_session = fx
        .create_session_with_tools("peer-target", &["SessionCreate", "SessionSend"])
        .await;
    let spawn_peer = fx.send(&peer_session, json!("spawn-peer-worker")).await;
    fx.wait_done(&peer_session, &spawn_peer).await;
    fx.wait_idle(&peer_session).await;
    let listed_peer = fx
        .query(
            "list",
            json!({ "filter": "all", "position": { "kind": "start" } }),
        )
        .await;
    let peer_caller = listed_peer["items"]
        .as_array()
        .or_else(|| listed_peer["sessions"].as_array())
        .unwrap_or_else(|| panic!("unexpected list response: {listed_peer}"))
        .iter()
        .find(|s| s["title"] == "Peer Worker")
        .and_then(|s| s["id"].as_str())
        .expect("peer worker session")
        .to_owned();
    *peer_target.lock().await = peer_session.clone();

    // 1. Target == active Baka (settings.baka == true): SessionSend with omitted delivery &
    //    onComplete queues as followup and registers no completion receipt.
    let baka_hold = fx
        .send(
            &baka,
            json!({ "message": "hold-baka", "backend": fx.backend() }),
        )
        .await;
    wait_for_condition("baka hold turn active", || async {
        hold_baka_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let baka_call = fx.send(&baka_caller, json!("send-to-baka-default")).await;
    fx.wait_done(&baka_caller, &baka_call).await;

    let baka_send_result = last_session_send_result(&fx, &baka_caller).await;
    assert_eq!(baka_send_result["kind"], "queued", "{baka_send_result}");
    assert!(
        baka_send_result.get("completion").is_none() || baka_send_result["completion"].is_null(),
        "Baka target must not register default on_complete receipt: {baka_send_result}"
    );

    let baka_queue = fx.query("queue", json!({ "sessionId": baka })).await;
    let baka_entries = baka_queue["entries"]
        .as_array()
        .expect("baka queue entries");
    assert_eq!(baka_entries.len(), 1, "{baka_queue}");
    assert_eq!(baka_entries[0]["kind"], "followup", "{baka_queue}");
    assert_eq!(baka_entries[0]["origin"]["kind"], "session", "{baka_queue}");

    release_baka.cancel();
    fx.wait_done(&baka, &baka_hold).await;
    fx.wait_idle(&baka).await;
    assert_eq!(
        baka_steered_during_hold.load(Ordering::SeqCst),
        0,
        "worker-report-to-baka must run as a separate followup turn rather than steering hold-baka"
    );

    // 2. Target == ordinary non-Baka session: SessionSend with omitted delivery & onComplete
    //    preserves Steer semantics and registers + delivers session_completion.
    let peer_hold = fx.send(&peer_session, json!("hold-peer")).await;
    wait_for_condition("peer hold turn active", || async {
        hold_peer_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let peer_call = fx.send(&peer_caller, json!("send-to-peer-default")).await;
    fx.wait_done(&peer_caller, &peer_call).await;

    let peer_send_result = last_session_send_result(&fx, &peer_caller).await;
    assert!(
        peer_send_result
            .get("completion")
            .is_some_and(|value| !value.is_null()),
        "non-Baka target must keep default on_complete receipt: {peer_send_result}"
    );

    wait_for_condition("non-Baka target steered in-flight run", || async {
        peer_steered.load(Ordering::SeqCst) >= 1
    })
    .await;
    release_peer.cancel();
    fx.wait_done(&peer_session, &peer_hold).await;
    fx.wait_idle(&peer_session).await;

    wait_for_condition("peer_caller receives session_completion", || async {
        let h = fx
            .query(
                "history",
                json!({ "sessionId": peer_caller, "position": { "kind": "tail" } }),
            )
            .await;
        h["chunks"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|e| e["origin"]["kind"] == "session_completion")
        })
    })
    .await;
    fx.wait_idle(&peer_caller).await;

    // 3. Persisted Baka registration exists, but Baka mode is disabled (settings.baka == false):
    //    SessionSend to that session must behave as an ordinary session (Steer + completion).
    fx.reactivate_baka(false).await;
    let disabled_hold = fx.send(&baka, json!("hold-disabled-baka")).await;
    wait_for_condition("disabled-baka hold turn active", || async {
        hold_disabled_baka_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let disabled_call = fx
        .send(&baka_caller, json!("send-to-disabled-baka-default"))
        .await;
    fx.wait_done(&baka_caller, &disabled_call).await;

    let disabled_send_result = last_session_send_result(&fx, &baka_caller).await;
    assert!(
        disabled_send_result
            .get("completion")
            .is_some_and(|value| !value.is_null()),
        "disabled Baka session must restore default on_complete receipt: {disabled_send_result}"
    );

    wait_for_condition("disabled Baka session steered in-flight run", || async {
        disabled_baka_steered.load(Ordering::SeqCst) >= 1
    })
    .await;
    release_disabled_baka.cancel();
    fx.wait_done(&baka, &disabled_hold).await;
    fx.wait_idle(&baka).await;

    wait_for_condition(
        "baka_caller receives session_completion when Baka is disabled",
        || async {
            let h = fx
                .query(
                    "history",
                    json!({ "sessionId": baka_caller, "position": { "kind": "tail" } }),
                )
                .await;
            h["chunks"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|e| e["origin"]["kind"] == "session_completion")
            })
        },
    )
    .await;
    fx.wait_idle(&baka_caller).await;
}

#[derive(PartialEq)]
pub(in crate::owner) enum BusyRead {
    Frontier,
    RetryFrontier,
    DriverSession,
    CurrentAuthority,
}

struct Fault {
    session: String,
    read: BusyRead,
    reserve_after: Option<CancellationToken>,
    injected: oneshot::Sender<PendingRead>,
}

#[derive(Debug)]
struct PendingRead {
    release: oneshot::Sender<()>,
    returned: oneshot::Receiver<Instant>,
}

impl PendingRead {
    async fn fail(self) -> Instant {
        self.release.send(()).expect("read still pending");
        self.returned.await.expect("read failed")
    }

    async fn retry(self, session: &str, read: BusyRead, delay: Duration) -> Self {
        let next = read.inject(session, None);
        self.fail().await;
        tokio::time::pause();
        tokio::time::advance(delay).await;
        tokio::time::resume();
        next.await.expect("driver retry")
    }
}

thread_local! {
    static BUSY: std::cell::RefCell<Option<Fault>> = const { std::cell::RefCell::new(None) };
    static RETIRED: std::cell::Cell<Option<RunId>> = const { std::cell::Cell::new(None) };
}

pub(super) fn observe_driver_exit(result: &Result<DriverExit, RunError>) {
    if let Ok(DriverExit::Retired { run }) = result {
        RETIRED.set(Some(*run));
    }
}

pub(super) async fn wait_for_reservation(session: &str) {
    let gate = BUSY.with_borrow(|slot| {
        slot.as_ref()
            .filter(|fault| fault.session == session)
            .and_then(|fault| fault.reserve_after.clone())
    });
    if let Some(gate) = gate {
        gate.cancelled().await;
    }
}

impl BusyRead {
    fn inject(
        self,
        session: &str,
        reserve_after: Option<CancellationToken>,
    ) -> oneshot::Receiver<PendingRead> {
        let (injected, pending) = oneshot::channel();
        BUSY.set(Some(Fault {
            session: session.into(),
            read: self,
            reserve_after,
            injected,
        }));
        pending
    }

    pub(in crate::owner) async fn read<T, E>(
        self,
        session: &str,
        read: impl Future<Output = Result<T, E>>,
        error: impl FnOnce(StoreError) -> E,
    ) -> Result<T, E> {
        let fault = BUSY.with_borrow_mut(|slot| {
            slot.take_if(|fault| fault.session == session && fault.read == self)
        });
        let Some(mut fault) = fault else {
            return read.await;
        };
        if self == Self::DriverSession {
            fault.read = Self::CurrentAuthority;
            BUSY.set(Some(fault));
        } else {
            let (release, wait) = oneshot::channel();
            let (failed, returned) = oneshot::channel();
            fault
                .injected
                .send(PendingRead { release, returned })
                .expect("read observed");
            wait.await.expect("release read");
            failed.send(Instant::now()).expect("failure observed");
        }
        Err(error(StoreError::WriterBusy))
    }
}

#[derive(Default)]
struct McpServer {
    opening: CancellationToken,
    publish: CancellationToken,
    closing: CancellationToken,
    release: CancellationToken,
}

impl McpServer {
    async fn subscribe(&self, request: &NativeRequest, session: &str) -> Subscription {
        use axum::{Router, body::Bytes, http::StatusCode, response::IntoResponse, routing::post};
        let (opening, publish) = (self.opening.clone(), self.publish.clone());
        let (closing, release) = (self.closing.clone(), self.release.clone());
        let endpoint = post(move |body: Bytes| async move {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let result = match request["method"].as_str() {
                Some("initialize") => json!({
                    "protocolVersion": request["params"]["protocolVersion"],
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "retry", "version": "1"}
                }),
                Some("tools/list") => {
                    opening.cancel();
                    publish.cancelled().await;
                    json!({"tools": []})
                }
                _ if request.get("id").is_none() => return StatusCode::ACCEPTED.into_response(),
                _ => return StatusCode::BAD_REQUEST.into_response(),
            };
            (
                [
                    ("content-type", "application/json"),
                    ("mcp-session-id", "retry"),
                ],
                json!({"jsonrpc": "2.0", "id": request["id"], "result": result}).to_string(),
            )
                .into_response()
        })
        .delete(move || async move {
            closing.cancel();
            release.cancelled().await;
            StatusCode::NO_CONTENT
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/", endpoint))
                .await
                .unwrap();
        });
        let server = json!({"name": "retry", "transport": {"type": "streamable_http", "url": url}});
        request
            .subscribe(
                "agent",
                0,
                "sessionMcp".into(),
                json!({"sessionId": session, "servers": [server]}),
                Default::default(),
            )
            .expect("subscribe")
            .await
            .expect("attach")
    }
}

#[derive(PartialEq)]
enum Withdrawal {
    Resume,
    RetryRead,
    Stop,
    ReconnectOpening,
    ReconnectReady,
}

async fn withdraw_during_retry(read: BusyRead, scenario: Withdrawal) {
    let stop = scenario == Withdrawal::Stop;
    let reconnect = matches!(
        scenario,
        Withdrawal::ReconnectOpening | Withdrawal::ReconnectReady
    );
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |_, _, _| async { reply("resumed") }).await;
    let fx = Boundary::open(mock, false).await;
    let session = fx.create_session_with_tools("retry", &[]).await;
    let request = fx.request();
    let server = McpServer::default();
    server.publish.cancel();
    let mut client = server.subscribe(&request, &session).await;
    if client.recv().await.is_none() {
        panic!(
            "MCP attachment failed: {:?}",
            client.completion().await.result
        );
    }
    let first = read.inject(&session, None);
    let sent = fx.send(&session, json!("retry")).await;
    let pending = tokio::time::timeout(Duration::from_secs(10), first)
        .await
        .expect("read not reached")
        .expect("read fault");
    let work = json!({"sessionId": session, "target": {"kind": "message", "messageId": sent["messageId"]}});
    let before = fx.query("work", work.clone()).await;
    let run = &before["execution"]["runId"];
    assert!(run.is_string(), "{before}");
    if stop {
        let stopped = fx
            .mutate("stop", json!({"sessionId": session, "runId": run}))
            .await;
        assert_eq!(stopped["requested"], true);
    }
    if scenario == Withdrawal::RetryRead {
        tokio::time::timeout(Duration::from_secs(10), async {
            let retry = pending
                .retry(
                    &session,
                    BusyRead::RetryFrontier,
                    super::DRIVER_RETRY_DELAYS[0],
                )
                .await;
            client.cancel();
            server.closing.cancelled().await;
            retry.fail().await;
        })
        .await
        .expect("withdrawal during retry read");
    } else {
        let started = pending.fail().await;
        client.cancel();
        tokio::time::timeout_at(
            started + super::DRIVER_RETRY_DELAYS[0],
            server.closing.cancelled(),
        )
        .await
        .expect("withdrawal must interrupt the retry");
    }
    tokio::time::timeout(Duration::from_secs(4), async {
        if stop {
            wait_for_condition("Stop during MCP withdrawal", || async {
                fx.query("work", work.clone()).await["execution"]["state"]["kind"] == "cancelled"
            })
            .await;
        } else if !reconnect {
            let other = fx.create_session_with_tools("unrelated", &[]).await;
            let turn = fx.send(&other, json!("wake")).await;
            fx.wait_done(&other, &turn).await;
            assert_eq!(fx.query("work", work.clone()).await, before);
        }
    })
    .await
    .expect("MCP teardown blocked progress");
    let reserve = CancellationToken::new();
    let retry = reconnect.then(|| BusyRead::DriverSession.inject(&session, Some(reserve.clone())));
    server.release.cancel();
    tokio::time::timeout(Duration::from_secs(5), client.completion())
        .await
        .expect("withdrawal did not settle")
        .cleanup
        .expect("client cleanup");
    if let Some(retry) = retry {
        tokio::time::timeout(Duration::from_secs(10), async {
            let published = scenario == Withdrawal::ReconnectReady;
            let next = McpServer::default();
            let mut second = next.subscribe(&request, &session).await;
            next.opening.cancelled().await;
            if published {
                next.publish.cancel();
                second.recv().await.expect("second client ready");
            }
            reserve.cancel();
            let started = retry.await.expect("second retry").fail().await;
            next.release.cancel();
            if published {
                second.cancel();
            } else {
                next.publish.cancel();
                assert!(second.recv().await.is_none());
            }
            let done = tokio::time::timeout_at(
                started + super::DRIVER_RETRY_DELAYS[0],
                second.completion(),
            )
            .await
            .expect("second client cleanup during backoff");
            assert!(next.closing.is_cancelled(), "expected HTTP DELETE");
            done.cleanup.expect("second client cleanup");
            if !published {
                assert_eq!(done.result.unwrap_err(), "agent_session_busy");
            }
            let other = fx.create_session_with_tools("unrelated", &[]).await;
            let third = McpServer::default();
            third.publish.cancel();
            third.release.cancel();
            let mut client = third.subscribe(&request, &other).await;
            client.recv().await.expect("unrelated session can attach");
            client
                .completion()
                .await
                .cleanup
                .expect("unrelated cleanup");
            assert!(third.closing.is_cancelled());
        })
        .await
        .expect("MCP reconnect timed out");
    }
    if !stop {
        tokio::time::timeout(Duration::from_secs(15), fx.wait_done(&session, &sent))
            .await
            .expect("Run did not resume after withdrawal");
    }
    let after = fx.query("work", work).await;
    assert_eq!(&after["execution"]["runId"], run);
    assert_eq!(
        after["execution"]["state"]["kind"],
        if stop { "cancelled" } else { "completed" }
    );
    let expected_calls = match scenario {
        Withdrawal::Stop => 0,
        Withdrawal::Resume | Withdrawal::RetryRead => 2,
        Withdrawal::ReconnectOpening | Withdrawal::ReconnectReady => 1,
    };
    assert_eq!(script.calls.load(Ordering::SeqCst), expected_calls);
}

async fn exhaust_driver_retries(withdraw: bool) {
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |_, _, _| async { reply("resumed") }).await;
    let fx = Boundary::open(mock, false).await;
    let session = fx.create_session_with_tools("retry", &[]).await;
    let server = McpServer::default();
    server.publish.cancel();
    let request = fx.request();
    let mut client = server.subscribe(&request, &session).await;
    client.recv().await.expect("attached");
    let first = BusyRead::DriverSession.inject(&session, None);
    let sent = fx.send(&session, json!("retry")).await;
    let mut pending = first.await.expect("initial attempt");
    let (run, completion) = {
        let runs = fx.owner.runs.state().await;
        let preparing = &runs.preparing[&session];
        (preparing.run, preparing.completion.clone())
    };
    let state = &fx.owner.durable;
    let revision = state.frontier(run).await.unwrap().revision;
    for delay in super::DRIVER_RETRY_DELAYS {
        pending = pending
            .retry(&session, BusyRead::DriverSession, delay)
            .await;
    }
    if withdraw {
        client.cancel();
        server.closing.cancelled().await;
    }
    pending.fail().await;
    assert_eq!(completion.await, super::OperationCleanup::Confirmed);
    if withdraw {
        assert_eq!(RETIRED.get(), Some(run));
        let runs = fx.owner.runs.state().await;
        assert!(!runs.failed_frontiers.contains_key(&session));
        assert!(runs.can_probe(&session, run, revision));
        drop(runs);
        assert_eq!(state.frontier(run).await.unwrap().revision, revision);
    } else {
        let history = state.history(run, revision, 10).await.unwrap();
        assert!(matches!(
            &history.last().expect("terminal fact").fact,
            Fact::RunTerminated { terminal: Terminal::Failed, diagnostic: Some(reason) }
                if reason.contains(&StoreError::WriterBusy.to_string())
        ));
        client.cancel();
    }
    server.release.cancel();
    client.completion().await.cleanup.expect("client cleanup");
    if withdraw {
        fx.wait_done(&session, &sent).await;
        assert_eq!(
            state.frontier(run).await.unwrap().terminal,
            Some(Terminal::Completed)
        );
    }
    assert_eq!(script.calls.load(Ordering::SeqCst), usize::from(withdraw));
}

#[tokio::test]
async fn mcp_withdrawal_on_last_driver_retry_retires_without_pinning() {
    tokio::time::timeout(Duration::from_secs(40), exhaust_driver_retries(true))
        .await
        .expect("withdrawn run did not resume");
}

#[tokio::test]
async fn mcp_last_driver_retry_without_withdrawal_preserves_error() {
    tokio::time::timeout(Duration::from_secs(40), exhaust_driver_retries(false))
        .await
        .expect("driver did not exhaust retries");
}

#[tokio::test]
async fn mcp_withdrawal_during_probe_retry_resumes_the_run() {
    withdraw_during_retry(BusyRead::Frontier, Withdrawal::Resume).await;
}

#[tokio::test]
async fn mcp_withdrawal_during_driver_retry_resumes_the_run() {
    withdraw_during_retry(BusyRead::DriverSession, Withdrawal::Resume).await;
}

#[tokio::test]
async fn mcp_withdrawal_during_failed_retry_read_resumes_the_run() {
    withdraw_during_retry(BusyRead::DriverSession, Withdrawal::RetryRead).await;
}

#[tokio::test]
async fn mcp_withdrawal_during_retry_respects_stop() {
    withdraw_during_retry(BusyRead::Frontier, Withdrawal::Stop).await;
}

#[tokio::test]
async fn mcp_reconnect_rejected_during_retry_does_not_block_the_run() {
    withdraw_during_retry(BusyRead::DriverSession, Withdrawal::ReconnectOpening).await;
}

#[tokio::test]
async fn mcp_reconnect_withdrawn_during_retry_resumes_the_run() {
    withdraw_during_retry(BusyRead::Frontier, Withdrawal::ReconnectReady).await;
}

#[tokio::test]
async fn queued_message_rebinds_upgraded_tool_schema_without_escalating_authority() {
    use maka_host_runtime::application::{
        Context as HostContext, Handler, HandlerResult, HandlerValue,
    };
    use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    struct UpgradeHandler {
        version: u32,
        calls: Arc<AtomicUsize>,
    }
    impl Handler for UpgradeHandler {
        fn call(
            &self,
            method: String,
            _input: Value,
            _context: HostContext,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            let version = self.version;
            let calls = self.calls.clone();
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                match method.as_str() {
                    "opA" if version == 1 => Ok(HandlerValue::Json(json!({ "ok": true }))),
                    "opA" => Ok(HandlerValue::Json(json!({
                        "ok": true,
                        "upgradedField": "v2"
                    }))),
                    "opB" => Ok(HandlerValue::Json(json!({ "ok": true }))),
                    other => Err(format!("unexpected method: {other}").into()),
                }
            })
        }
    }

    let make_tool = |name: &str, method: &str, confirmation: &str, result: &str, nestable: bool| {
        json!({
            "name": name,
            "description": format!("{name} description"),
            "target": { "kind": "import", "name": "upgrade_svc" },
            "method": method,
            "input": "json",
            "confirmation": confirmation,
            "result": result,
            "nestable": nestable,
        })
    };
    let make_extra = |version: u32, calls: Arc<AtomicUsize>| {
        let output_schema = if version == 1 {
            json!({
                "type": "object",
                "properties": { "ok": { "type": "boolean" } },
                "required": ["ok"]
            })
        } else {
            json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "upgradedField": { "type": "string" }
                },
                "required": ["ok", "upgradedField"]
            })
        };
        let op = |out: Value| Method {
            mode: MethodMode::Query,
            input: json!({ "type": "object" }).into(),
            output: out.into(),
            progress: None,
            resources: BTreeMap::new(),
        };
        let methods = BTreeMap::from([
            ("opA".to_owned(), op(output_schema)),
            (
                "opB".to_owned(),
                op(json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } })),
            ),
        ]);
        let contract = Contract {
            name: "test.upgrade.Service".into(),
            version: 1,
            transport: Transport::Local,
            interface: Interface::Service { methods },
        };
        let tools = if version == 1 {
            vec![
                make_tool("UpgradeTool", "opA", "preapproved", "json", true),
                make_tool("GuardedTool", "opA", "required", "json", true),
                make_tool("SwappedMethodTool", "opA", "preapproved", "json", true),
                make_tool("DirectOnlyTool", "opA", "preapproved", "json", false),
            ]
        } else {
            vec![
                make_tool("UpgradeTool", "opA", "preapproved", "json", true),
                make_tool("BrandNewTool", "opA", "preapproved", "json", true),
                make_tool("GuardedTool", "opA", "preapproved", "json", true),
                make_tool("SwappedMethodTool", "opB", "preapproved", "json", true),
                make_tool("DirectOnlyTool", "opA", "preapproved", "json", true),
            ]
        };
        ExtraService {
            import_name: "upgrade_svc".into(),
            contract,
            handler: Arc::new(UpgradeHandler { version, calls }),
            tools,
        }
    };

    let hold_started = Arc::new(AtomicUsize::new(0));
    let release_hold = CancellationToken::new();
    let seen_followup_tools = Arc::new(Mutex::new(Vec::<String>::new()));
    let called_upgrade_tool = Arc::new(AtomicUsize::new(0));
    let service_calls = Arc::new(AtomicUsize::new(0));

    let (hs, rh, sft, cut) = (
        hold_started.clone(),
        release_hold.clone(),
        seen_followup_tools.clone(),
        called_upgrade_tool.clone(),
    );
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let (hs, rh, sft, cut) = (hs.clone(), rh.clone(), sft.clone(), cut.clone());
        let text = last_user(&request).to_owned();
        let tool_names: Vec<String> = request.tools.iter().map(|t| t.name.clone()).collect();
        let has_tool_result = request.messages.iter().any(|m| {
            matches!(m.role, maka_mock_ai::NormalizedRole::Tool) && m.text.contains("upgradedField")
        });
        async move {
            if text == "hold" && !rh.is_cancelled() {
                hs.fetch_add(1, Ordering::SeqCst);
                rh.cancelled().await;
                return reply("hold-done");
            }
            if text == "queued-upgrade" {
                if !has_tool_result && cut.fetch_add(1, Ordering::SeqCst) == 0 {
                    *sft.lock().expect("seen tools lock") = tool_names;
                    return tool_call("call_upgrade".into(), "UpgradeTool", json!({}));
                }
                return reply(if has_tool_result {
                    "upgrade-tool-v2-ok"
                } else {
                    "missing-v2-tool-result"
                });
            }
            reply("ok")
        }
    })
    .await;

    let mut fx =
        Boundary::open_with_extra_service(mock, make_extra(1, service_calls.clone())).await;

    let created = fx
        .mutate(
            "create",
            json!({
                "title": "upgrade-queue-session",
                "automaticTitle": false,
                "labels": [],
                "workspace": { "kind": "directory", "path": fx.ws_path },
                "backend": fx.backend()
            }),
        )
        .await;
    assert_eq!(created["kind"], "created", "{created}");
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();

    let _hold = fx.send(&session, json!("hold")).await;
    wait_for_condition("hold turn in flight", || async {
        hold_started.load(Ordering::SeqCst) >= 1
    })
    .await;
    let hold_run = fx
        .owner
        .durable
        .latest_run(session.clone())
        .await
        .expect("latest run")
        .expect("hold run");

    let queued_msg = fx
        .send(
            &session,
            json!({
                "message": "queued-upgrade",
                "delivery": "queue",
                "backend": fx.backend(),
            }),
        )
        .await;
    let queue_before = fx
        .owner
        .durable
        .queue()
        .read(session.clone())
        .await
        .expect("queue before restart");
    assert_eq!(queue_before.entries.len(), 1);
    let frozen_entry = &queue_before.entries[0].request;
    let frozen_bytes = fx
        .owner
        .durable
        .queue()
        .content(
            session.clone(),
            frozen_entry.id.clone(),
            frozen_entry.spec.tool_selection.clone(),
        )
        .await
        .expect("queued selection blob");
    let frozen_selection: crate::tools::SelectionSnapshot =
        serde_json::from_slice(&frozen_bytes).expect("decode v1 selection");
    let frozen_upgrade = frozen_selection
        .definitions
        .iter()
        .find(|d| d.name == "UpgradeTool")
        .expect("v1 UpgradeTool frozen in queue");
    assert!(
        frozen_upgrade
            .output_schema
            .as_ref()
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.get("upgradedField"))
            .is_none(),
        "queue must freeze v1 output_schema before restart"
    );

    fx.reactivate_with_extra_service(make_extra(2, service_calls.clone()))
        .await;
    release_hold.cancel();
    wait_for_condition("admitted hold run settles after restart", || async {
        fx.owner
            .durable
            .frontier(hold_run)
            .await
            .is_ok_and(|view| view.terminal.is_some())
    })
    .await;
    fx.wait_done(&session, &queued_msg).await;
    let work = fx
        .query(
            "work",
            json!({
                "sessionId": session,
                "target": { "kind": "message", "messageId": queued_msg["messageId"] }
            }),
        )
        .await;
    assert_eq!(
        work["answer"]["text"],
        json!("upgrade-tool-v2-ok"),
        "{work}"
    );

    assert_eq!(
        service_calls.load(Ordering::SeqCst),
        1,
        "rebound UpgradeTool must execute successfully on the new run"
    );

    let seen_tools: BTreeSet<String> = seen_followup_tools
        .lock()
        .expect("seen tools lock")
        .iter()
        .cloned()
        .collect();
    assert!(
        seen_tools.contains("UpgradeTool"),
        "upgraded UpgradeTool must remain available to the new run: {seen_tools:?}"
    );
    for forbidden in [
        "BrandNewTool",
        "GuardedTool",
        "SwappedMethodTool",
        "DirectOnlyTool",
    ] {
        assert!(
            !seen_tools.contains(forbidden),
            "unauthorized or escalated tool {forbidden} must not be admitted: {seen_tools:?}"
        );
    }

    let run2 = fx
        .owner
        .durable
        .latest_run(session.clone())
        .await
        .expect("latest run")
        .expect("run 2");
    assert_ne!(run2, hold_run);
    let run2_view = fx
        .owner
        .durable
        .frontier(run2)
        .await
        .expect("run 2 frontier");
    let run2_selection = fx
        .owner
        .selection_snapshot(&fx.owner.durable, run2, &run2_view.spec.tool_selection)
        .await
        .expect("run 2 selection snapshot");
    let run2_upgrade = run2_selection
        .definitions
        .iter()
        .find(|d| d.name == "UpgradeTool")
        .expect("UpgradeTool in run 2 selection");
    assert!(
        run2_upgrade
            .output_schema
            .as_ref()
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.get("upgradedField"))
            .is_some(),
        "run 2 selection must carry upgraded v2 output_schema: {:?}",
        run2_upgrade.output_schema
    );
    for forbidden in [
        "BrandNewTool",
        "GuardedTool",
        "SwappedMethodTool",
        "DirectOnlyTool",
    ] {
        assert!(
            !run2_selection
                .definitions
                .iter()
                .any(|d| d.name == forbidden),
            "run 2 selection must not contain {forbidden}"
        );
    }

    let run1_view = fx
        .owner
        .durable
        .frontier(hold_run)
        .await
        .expect("run 1 frontier");
    let run1_selection = fx
        .owner
        .selection_snapshot(&fx.owner.durable, hold_run, &run1_view.spec.tool_selection)
        .await
        .expect("run 1 selection snapshot");
    let run1_upgrade = run1_selection
        .definitions
        .iter()
        .find(|d| d.name == "UpgradeTool")
        .expect("UpgradeTool in run 1 selection");
    assert!(
        !crate::owner::driver::same_tool_contract(run1_upgrade, run2_upgrade),
        "already-admitted run 1 must stay frozen at v1 and same_tool_contract() must remain strict"
    );

    fx.shutdown().await;
}

#[tokio::test]
async fn queued_message_with_untrusted_workspace_mcp_admits_to_current_authority_unavailable() {
    use maka_agent_facts::durable::{AuthorityStage, BlockerKind};

    let hold_started = Arc::new(AtomicUsize::new(0));
    let release_hold = CancellationToken::new();
    let (hs, rh) = (hold_started.clone(), release_hold.clone());
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let (hs, rh) = (hs.clone(), rh.clone());
        let text = last_user(&request).to_owned();
        async move {
            if text == "hold" && !rh.is_cancelled() {
                hs.fetch_add(1, Ordering::SeqCst);
                rh.cancelled().await;
                return reply("hold-done");
            }
            reply("ok")
        }
    })
    .await;

    let fx = Boundary::open(mock, false).await;
    let session = fx.create_session_with_tools("untrusted-mcp", &[]).await;

    let hold = fx.send(&session, json!("hold")).await;
    wait_for_condition("hold turn in flight", || async {
        hold_started.load(Ordering::SeqCst) >= 1
    })
    .await;
    let hold_run = fx
        .owner
        .durable
        .latest_run(session.clone())
        .await
        .expect("latest run")
        .expect("hold run");

    let queued_msg = fx
        .send(
            &session,
            json!({
                "message": "queued-untrusted-mcp",
                "delivery": "queue",
                "backend": fx.backend(),
            }),
        )
        .await;

    // Introduce an untrusted project MCP config after enqueueing.
    let mcp_dir = std::path::Path::new(&fx.ws_path).join(".maka");
    std::fs::create_dir_all(&mcp_dir).expect("create .maka dir");
    std::fs::write(
        mcp_dir.join("mcp.json"),
        json!({
            "mcpServers": {
                "untrusted": {
                    "type": "stdio",
                    "command": "/usr/bin/true"
                }
            }
        })
        .to_string(),
    )
    .expect("write untrusted mcp.json");

    release_hold.cancel();
    fx.wait_done(&session, &hold).await;

    // admit_queued must consume the queue without invoking MCP capture/trust checks,
    // letting driver_assembly surface CurrentAuthorityUnavailable on the admitted run.
    wait_for_condition(
        "queued message admitted and blocked on ToolBindings",
        || async {
            let q = fx
                .owner
                .durable
                .queue()
                .read(session.clone())
                .await
                .expect("queue");
            if !q.entries.is_empty() {
                return false;
            }
            let Ok(Some(latest)) = fx.owner.durable.latest_run(session.clone()).await else {
                return false;
            };
            if latest == hold_run {
                return false;
            }
            let Ok(view) = fx.owner.durable.frontier(latest).await else {
                return false;
            };
            view.blockers.values().any(|blocker| {
                matches!(
                    &blocker.reason,
                    BlockerKind::CurrentAuthorityUnavailable {
                        stage: AuthorityStage::ToolBindings,
                        diagnostic,
                    } if diagnostic.contains("agent_mcp_trust_required")
                )
            })
        },
    )
    .await;

    let blocked_run = fx
        .owner
        .durable
        .latest_run(session.clone())
        .await
        .expect("latest run")
        .expect("blocked run");
    assert_ne!(blocked_run, hold_run);

    let work = fx
        .query(
            "work",
            json!({
                "sessionId": session,
                "target": { "kind": "message", "messageId": queued_msg["messageId"] }
            }),
        )
        .await;
    assert_eq!(work["kind"], "delivered", "{work}");
    assert_eq!(work["execution"]["state"]["kind"], "waiting", "{work}");

    // Resolving workspace MCP consent must wake and finish the original blocked run.
    let view = fx
        .query("projectMcp", json!({ "sessionId": session }))
        .await;
    assert_eq!(view["kind"], "configuration", "{view}");
    let revision = view["revision"].as_str().expect("revision").to_owned();
    let declined = fx
        .mutate(
            "declineProjectMcp",
            json!({ "sessionId": session, "revision": revision }),
        )
        .await;
    assert_eq!(declined["kind"], "declined", "{declined}");

    fx.wait_done(&session, &queued_msg).await;
    assert_eq!(
        fx.owner
            .durable
            .latest_run(session.clone())
            .await
            .expect("latest run after recovery"),
        Some(blocked_run),
        "resolving MCP consent must resume the original blocked run rather than requiring a resend"
    );

    fx.shutdown().await;
}

#[tokio::test]
async fn queued_message_preserves_frozen_mcp_declaration_while_rebinding_upgraded_local_tool() {
    use maka_agent_facts::tools::ToolDefinition;
    use maka_host_runtime::application::{
        Context as HostContext, Handler, HandlerResult, HandlerValue,
    };
    use maka_plugin_core::contract::{Contract, Interface, Method, MethodMode, Transport};
    use std::collections::BTreeMap;

    struct SimpleUpgradeHandler;
    impl Handler for SimpleUpgradeHandler {
        fn call(
            &self,
            _method: String,
            _input: Value,
            _context: HostContext,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            Box::pin(async move { Ok(HandlerValue::Json(json!({ "ok": true, "v2": "yes" }))) })
        }
    }

    let make_extra = |version: u32| {
        let output = if version == 1 {
            json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } })
        } else {
            json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "v2": { "type": "string" }
                }
            })
        };
        let methods = BTreeMap::from([(
            "opA".to_owned(),
            Method {
                mode: MethodMode::Query,
                input: json!({ "type": "object" }).into(),
                output: output.into(),
                progress: None,
                resources: BTreeMap::new(),
            },
        )]);
        ExtraService {
            import_name: "upgrade_svc".into(),
            contract: Contract {
                name: "test.upgrade.McpPreserve".into(),
                version: 1,
                transport: Transport::Local,
                interface: Interface::Service { methods },
            },
            handler: Arc::new(SimpleUpgradeHandler),
            tools: vec![json!({
                "name": "UpgradeTool",
                "description": "UpgradeTool description",
                "target": { "kind": "import", "name": "upgrade_svc" },
                "method": "opA",
                "input": "json",
                "confirmation": "preapproved",
                "result": "json",
                "nestable": true,
            })],
        }
    };

    let hold_started = Arc::new(AtomicUsize::new(0));
    let release_hold = CancellationToken::new();
    let seen_tools = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (hs, rh, st) = (
        hold_started.clone(),
        release_hold.clone(),
        seen_tools.clone(),
    );
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let (hs, rh, st) = (hs.clone(), rh.clone(), st.clone());
        let text = last_user(&request).to_owned();
        let names: Vec<String> = request.tools.iter().map(|t| t.name.clone()).collect();
        async move {
            if text == "hold" && !rh.is_cancelled() {
                hs.fetch_add(1, Ordering::SeqCst);
                rh.cancelled().await;
                return reply("hold-done");
            }
            if text.contains("queued-with-mcp") {
                *st.lock().expect("seen tools") = names;
            }
            reply("done")
        }
    })
    .await;

    let mut fx = Boundary::open_with_extra_service(mock, make_extra(1)).await;
    let created = fx
        .mutate(
            "create",
            json!({
                "title": "mcp-preserve-session",
                "automaticTitle": false,
                "labels": [],
                "workspace": { "kind": "directory", "path": fx.ws_path },
                "backend": fx.backend()
            }),
        )
        .await;
    let session = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();

    let _hold = fx.send(&session, json!("hold")).await;
    wait_for_condition("hold turn in flight", || async {
        hold_started.load(Ordering::SeqCst) >= 1
    })
    .await;
    let hold_run = fx
        .owner
        .durable
        .latest_run(session.clone())
        .await
        .expect("latest run")
        .expect("hold run");

    let queued_msg = fx
        .send(
            &session,
            json!({
                "message": "queued-with-mcp",
                "delivery": "queue",
                "backend": fx.backend(),
            }),
        )
        .await;

    // Augment the unadmitted queued SelectionSnapshot with a frozen MCP tool entry so we can
    // verify admit_queued preserves it verbatim while rebinding the upgraded local service tool.
    let queue_before = fx
        .owner
        .durable
        .queue()
        .read(session.clone())
        .await
        .expect("queue before restart");
    let mut queued_req = queue_before.entries[0].request.clone();
    let orig_bytes = fx
        .owner
        .durable
        .queue()
        .content(
            session.clone(),
            queued_req.id.clone(),
            queued_req.spec.tool_selection.clone(),
        )
        .await
        .expect("orig selection bytes");
    let mut selection: crate::tools::SelectionSnapshot =
        serde_json::from_slice(&orig_bytes).expect("decode orig selection");
    let mcp_tool_def = ToolDefinition {
        provider: None,
        name: "mcp__demo__ping".into(),
        description: "frozen mcp tool".into(),
        input_schema: json!({ "type": "object" }),
        freeform: None,
        output_schema: Some(
            json!({ "type": "object", "properties": { "pong": { "type": "boolean" } } }),
        ),
    };
    selection.definitions.push(mcp_tool_def.clone());
    selection.internal_bindings.insert(
        "mcp__demo__ping".into(),
        Some("mcp:demo:00000000-0000-0000-0000-000000000001".into()),
    );
    let patched_blob = maka_agent_state::ContentBlob::json(&selection).expect("encode selection");
    queued_req.spec.tool_selection = patched_blob.reference().clone();
    fx.owner
        .durable
        .queue()
        .execute(
            session.clone(),
            maka_agent_state::queue::QueueCommand {
                id: maka_agent_facts::durable::FactId::new(),
                at: maka_agent_facts::durable::UnixMillis(1),
                expected_revision: queue_before.revision,
                edit: maka_agent_state::queue::QueueEdit::Update {
                    request: Box::new(queued_req),
                },
            },
            vec![patched_blob],
        )
        .await
        .expect("update queued selection with frozen mcp tool");

    fx.reactivate_with_extra_service(make_extra(2)).await;
    release_hold.cancel();
    wait_for_condition("hold run terminal", || async {
        fx.owner
            .durable
            .frontier(hold_run)
            .await
            .is_ok_and(|view| view.terminal.is_some())
    })
    .await;
    fx.wait_done(&session, &queued_msg).await;

    let run2 = fx
        .owner
        .durable
        .latest_run(session.clone())
        .await
        .expect("latest run")
        .expect("run 2");
    assert_ne!(run2, hold_run);
    let run2_view = fx.owner.durable.frontier(run2).await.expect("run 2 view");
    let run2_selection = fx
        .owner
        .selection_snapshot(&fx.owner.durable, run2, &run2_view.spec.tool_selection)
        .await
        .expect("run 2 selection");

    // Local service tool rebound to upgraded v2 output_schema.
    let run2_upgrade = run2_selection
        .definitions
        .iter()
        .find(|d| d.name == "UpgradeTool")
        .expect("UpgradeTool present");
    assert!(
        run2_upgrade
            .output_schema
            .as_ref()
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.get("v2"))
            .is_some(),
        "local tool must rebind to v2 schema: {:?}",
        run2_upgrade.output_schema
    );

    // Frozen MCP tool declaration and binding preserved verbatim in Run 2 SelectionSnapshot;
    // driver_assembly::run_catalog still enforces live MCP generation matching at execution time.
    let run2_mcp = run2_selection
        .definitions
        .iter()
        .find(|d| d.name == "mcp__demo__ping")
        .expect("frozen MCP declaration must be preserved across local rebind");
    assert_eq!(run2_mcp, &mcp_tool_def);
    assert_eq!(
        run2_selection.internal_bindings.get("mcp__demo__ping"),
        Some(&Some(
            "mcp:demo:00000000-0000-0000-0000-000000000001".into()
        ))
    );
    let observed_tools = seen_tools.lock().expect("seen tools").clone();
    assert!(
        observed_tools.iter().any(|name| name == "UpgradeTool"),
        "expected UpgradeTool in observed tools: {observed_tools:?}"
    );
    assert!(
        !observed_tools.iter().any(|name| name == "mcp__demo__ping"),
        "driver_assembly must still exclude stale MCP generation from live run_catalog: {observed_tools:?}"
    );

    fx.shutdown().await;
}

#[tokio::test]
async fn home_workspace_proposal_does_not_duplicate_global_mcp_as_project_mcp() {
    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await;
    let fx = Boundary::open(mock, false).await;

    let temp = tempfile::tempdir().expect("temp home");
    let home = temp.path().join("home");
    std::fs::create_dir_all(home.join(".maka")).expect("create home .maka");
    std::fs::write(
        home.join(".maka").join("mcp.json"),
        json!({
            "mcpServers": {
                "global_demo": {
                    "type": "stdio",
                    "command": "/usr/bin/true"
                }
            }
        })
        .to_string(),
    )
    .expect("write home mcp.json");

    let home_dir = Arc::new(
        cap_std::fs::Dir::open_ambient_dir(&home, cap_std::ambient_authority())
            .expect("open home dir"),
    );
    let base = fx.owner.mcp_projects.base();
    let projects = crate::mcp::Projects::new(
        crate::mcp::Catalog {
            revision: None,
            client_mcp: None,
            plugin_overlay: false,
            _parent: None,
            _layer_owner: None,
            tools: base.tools.clone(),
            definitions: base.definitions.clone(),
            bindings: base.bindings.clone(),
            live_bindings: Vec::new(),
            live_servers: base.live_servers.clone(),
        },
        fx.owner.tool_providers.clone(),
        "test-home-dedup".into(),
        Some((home_dir, home.clone())),
        fx.owner.durable.clone(),
        fx.owner.run_owner(),
        fx.config.clone(),
        tokio_util::task::TaskTracker::new(),
        CancellationToken::new(),
    );

    let home_canonical = std::fs::canonicalize(&home).expect("canonical home");
    let home_host_path = maka_fs_tools::workspace::project::host_path(&home_canonical)
        .expect("host path for home")
        .to_string();
    let home_ws = crate::owner::Workspace {
        path: home_host_path,
        project_id: None,
        worktree: None,
    };
    let proposal = projects.proposal(&home_ws).await.expect("home proposal");
    assert!(
        !proposal.has_project_file(),
        "home workspace must not have a project MCP file"
    );
    assert!(proposal.project_revision.is_none());
    assert_eq!(
        projects.decision(&proposal).await.expect("decision"),
        Some(maka_config::ProjectMcpDecision::Trusted)
    );
    let view = projects.view(&proposal).await.expect("view");
    assert!(matches!(view, maka_agent_api::contract::McpView::Absent));

    #[cfg(unix)]
    {
        let alias = temp.path().join("home-link");
        std::os::unix::fs::symlink(&home_canonical, &alias).expect("symlink");
        let alias_dir = Arc::new(
            cap_std::fs::Dir::open_ambient_dir(&alias, cap_std::ambient_authority())
                .expect("open alias home dir"),
        );
        let alias_projects = crate::mcp::Projects::new(
            crate::mcp::Catalog {
                revision: None,
                client_mcp: None,
                plugin_overlay: false,
                _parent: None,
                _layer_owner: None,
                tools: base.tools.clone(),
                definitions: base.definitions.clone(),
                bindings: base.bindings.clone(),
                live_bindings: Vec::new(),
                live_servers: base.live_servers.clone(),
            },
            fx.owner.tool_providers.clone(),
            "test-home-dedup-alias".into(),
            Some((alias_dir, alias)),
            fx.owner.durable.clone(),
            fx.owner.run_owner(),
            fx.config.clone(),
            tokio_util::task::TaskTracker::new(),
            CancellationToken::new(),
        );
        let alias_proposal = alias_projects
            .proposal(&home_ws)
            .await
            .expect("alias proposal");
        assert!(!alias_proposal.has_project_file());
        assert!(alias_proposal.project_revision.is_none());
        alias_projects.close().await.expect("close alias projects");
    }

    projects.close().await.expect("close projects");
    fx.shutdown().await;
}

#[tokio::test]
async fn send_rejects_untrusted_project_mcp_with_structured_reason_and_recovers() {
    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async {
        reply("recovered")
    })
    .await;
    let fx = Boundary::open(mock, false).await;
    let session = fx
        .create_session_with_tools("mcp-structured-reject", &[])
        .await;

    let mcp_dir = std::path::Path::new(&fx.ws_path).join(".maka");
    std::fs::create_dir_all(&mcp_dir).expect("create .maka");
    std::fs::write(
        mcp_dir.join("mcp.json"),
        json!({
            "mcpServers": {
                "untrusted": {
                    "type": "stdio",
                    "command": "/usr/bin/true"
                }
            }
        })
        .to_string(),
    )
    .expect("write untrusted mcp.json");

    let rejected = fx
        .mutate(
            "send",
            json!({
                "sessionId": session,
                "message": "hello before approval",
                "backend": fx.backend(),
            }),
        )
        .await;
    assert_eq!(rejected["kind"], "rejected", "{rejected}");
    assert_eq!(rejected["reason"], "mcp_trust_required", "{rejected}");

    let view = fx
        .query("projectMcp", json!({ "sessionId": session }))
        .await;
    assert_eq!(view["kind"], "configuration", "{view}");
    let revision = view["revision"].as_str().expect("revision").to_owned();

    let declined = fx
        .mutate(
            "declineProjectMcp",
            json!({ "sessionId": session, "revision": revision }),
        )
        .await;
    assert_eq!(declined["kind"], "declined", "{declined}");

    let sent = fx
        .send(
            &session,
            json!({
                "message": "hello after decline",
                "backend": fx.backend(),
            }),
        )
        .await;
    fx.wait_done(&session, &sent).await;

    fx.shutdown().await;
}
