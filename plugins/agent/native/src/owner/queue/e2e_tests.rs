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
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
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
    let hold_bot_started = Arc::new(AtomicUsize::new(0));
    let release_bot = CancellationToken::new();
    let (h, r) = (hold_bot_started.clone(), release_bot.clone());
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, n| {
        let (h, r) = (h.clone(), r.clone());
        let text = last_user(&request).to_owned();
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
            if text == "hold-bot" && !r.is_cancelled() {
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
            "openBot",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let bot = opened["sessionId"]
        .as_str()
        .expect("bot session id")
        .to_owned();

    // Let the Bot create a watched child worker so worker run completions emit MessageOrigin::BotWorker.
    let spawn_sent = fx
        .send(
            &bot,
            json!({ "message": "spawn-watched-worker", "backend": fx.backend() }),
        )
        .await;
    fx.wait_done(&bot, &spawn_sent).await;
    fx.wait_idle(&bot).await;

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

    // Hold the Bot on an active turn so subsequent queue entries stay pending.
    let hold_sent = fx.send(&bot, json!("hold-bot")).await;
    wait_for_condition("bot hold turn in flight", || async {
        hold_bot_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let u1 = fx
        .send(
            &bot,
            json!({ "message": "user-first", "delivery": "queue" }),
        )
        .await;
    let u2 = fx
        .send(
            &bot,
            json!({ "message": "user-second", "delivery": "queue" }),
        )
        .await;

    // Trigger an independent worker turn; when it finishes, wake.rs enqueues a BotWorker notice on the busy Bot.
    let worker_sent = fx.send(&worker, json!("worker-finish")).await;
    fx.wait_done(&worker, &worker_sent).await;

    wait_for_condition("bot_worker entry queued on busy bot", || async {
        let q = fx.query("queue", json!({ "sessionId": bot })).await;
        q["entries"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|e| e["origin"]["kind"] == "bot_worker"))
    })
    .await;

    let q = fx.query("queue", json!({ "sessionId": bot })).await;
    let entries = q["entries"].as_array().expect("queue entries");
    let worker_entry = entries
        .iter()
        .find(|e| e["origin"]["kind"] == "bot_worker")
        .expect("bot_worker entry");
    let worker_msg_id = worker_entry["messageId"]
        .as_str()
        .expect("bot_worker messageId")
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
                    "sessionId": bot,
                    "expectedRevision": rev,
                    "edit": edit,
                }),
            )
            .await;
        assert_eq!(res["kind"], "rejected", "{res}");
        assert_eq!(res["reason"], "not_your_message", "{res}");
    }

    // Reordering user follow-ups while keeping bot_worker in the complete followup lane still commits.
    let reordered_ids: Vec<String> = vec![
        u2["messageId"].as_str().unwrap().to_owned(),
        u1["messageId"].as_str().unwrap().to_owned(),
        worker_msg_id.clone(),
    ];
    let reordered = fx
        .mutate(
            "editQueue",
            json!({
                "sessionId": bot,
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
                "sessionId": bot,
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
                "sessionId": bot,
                "expectedRevision": rev,
                "edit": {
                    "kind": "retract",
                    "messageId": u2["messageId"],
                },
            }),
        )
        .await;
    assert_eq!(retracted["kind"], "committed", "{retracted}");

    release_bot.cancel();
    fx.wait_done(&bot, &hold_sent).await;
    fx.wait_idle(&bot).await;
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
async fn session_send_to_bot_defaults_to_queue_without_completion_while_non_bot_steers() {
    let hold_bot_started = Arc::new(AtomicUsize::new(0));
    let hold_peer_started = Arc::new(AtomicUsize::new(0));
    let hold_disabled_bot_started = Arc::new(AtomicUsize::new(0));
    let peer_steered = Arc::new(AtomicUsize::new(0));
    let disabled_bot_steered = Arc::new(AtomicUsize::new(0));
    let bot_steered_during_hold = Arc::new(AtomicUsize::new(0));
    let release_bot = CancellationToken::new();
    let release_peer = CancellationToken::new();
    let release_disabled_bot = CancellationToken::new();

    let bot_target = Arc::new(tokio::sync::Mutex::new(String::new()));
    let peer_target = Arc::new(tokio::sync::Mutex::new(String::new()));

    let (hb, hp, hdb, ps, dbs, bs, rb, rp, rdb, bt, pt) = (
        hold_bot_started.clone(),
        hold_peer_started.clone(),
        hold_disabled_bot_started.clone(),
        peer_steered.clone(),
        disabled_bot_steered.clone(),
        bot_steered_during_hold.clone(),
        release_bot.clone(),
        release_peer.clone(),
        release_disabled_bot.clone(),
        bot_target.clone(),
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
        let text = last_user(&request).to_owned();
        async move {
            if text.contains("worker-report-to-bot") {
                if !rb.is_cancelled() {
                    bs.fetch_add(1, Ordering::SeqCst);
                }
                return reply("bot-report-done");
            }
            if text == "hold-bot" {
                if !rb.is_cancelled() {
                    hb.fetch_add(1, Ordering::SeqCst);
                    rb.cancelled().await;
                }
                return reply("bot-hold-done");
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
            if text.contains("disabled-bot-steers") {
                if !rdb.is_cancelled() {
                    dbs.fetch_add(1, Ordering::SeqCst);
                }
                return reply("disabled-bot-got-steer");
            }
            if text == "hold-disabled-bot" {
                if !rdb.is_cancelled() {
                    hdb.fetch_add(1, Ordering::SeqCst);
                    rdb.cancelled().await;
                }
                return reply("disabled-bot-hold-done");
            }
            if text == "send-to-bot-default" && tools_after_last_user(&request) == 0 {
                let target = bt.lock().await.clone();
                return tool_call(
                    format!("send-bot-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId": target,
                        "message": "worker-report-to-bot"
                    }),
                );
            }
            if text == "send-to-disabled-bot-default" && tools_after_last_user(&request) == 0 {
                let target = bt.lock().await.clone();
                return tool_call(
                    format!("send-disabled-bot-{n}"),
                    "SessionSend",
                    json!({
                        "sessionId": target,
                        "message": "disabled-bot-steers"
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
            "openBot",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let bot = opened["sessionId"]
        .as_str()
        .expect("bot session id")
        .to_owned();
    *bot_target.lock().await = bot.clone();

    let bot_caller = fx
        .create_session_with_tools("worker-to-bot", &["SessionSend"])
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

    // 1. Target == active Bot (settings.bot == true): SessionSend with omitted delivery &
    //    onComplete queues as followup and registers no completion receipt.
    let bot_hold = fx
        .send(
            &bot,
            json!({ "message": "hold-bot", "backend": fx.backend() }),
        )
        .await;
    wait_for_condition("bot hold turn active", || async {
        hold_bot_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let bot_call = fx.send(&bot_caller, json!("send-to-bot-default")).await;
    fx.wait_done(&bot_caller, &bot_call).await;

    let bot_send_result = last_session_send_result(&fx, &bot_caller).await;
    assert_eq!(bot_send_result["kind"], "queued", "{bot_send_result}");
    assert!(
        bot_send_result.get("completion").is_none() || bot_send_result["completion"].is_null(),
        "Bot target must not register default on_complete receipt: {bot_send_result}"
    );

    let bot_queue = fx.query("queue", json!({ "sessionId": bot })).await;
    let bot_entries = bot_queue["entries"].as_array().expect("bot queue entries");
    assert_eq!(bot_entries.len(), 1, "{bot_queue}");
    assert_eq!(bot_entries[0]["kind"], "followup", "{bot_queue}");
    assert_eq!(bot_entries[0]["origin"]["kind"], "session", "{bot_queue}");

    release_bot.cancel();
    fx.wait_done(&bot, &bot_hold).await;
    fx.wait_idle(&bot).await;
    assert_eq!(
        bot_steered_during_hold.load(Ordering::SeqCst),
        0,
        "worker-report-to-bot must run as a separate followup turn rather than steering hold-bot"
    );

    // 2. Target == ordinary non-Bot session: SessionSend with omitted delivery & onComplete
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
        "non-Bot target must keep default on_complete receipt: {peer_send_result}"
    );

    wait_for_condition("non-Bot target steered in-flight run", || async {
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

    // 3. Persisted Bot registration exists, but Bot mode is disabled (settings.bot == false):
    //    SessionSend to that session must behave as an ordinary session (Steer + completion).
    fx.reactivate_bot(false).await;
    let disabled_hold = fx.send(&bot, json!("hold-disabled-bot")).await;
    wait_for_condition("disabled-bot hold turn active", || async {
        hold_disabled_bot_started.load(Ordering::SeqCst) >= 1
    })
    .await;

    let disabled_call = fx
        .send(&bot_caller, json!("send-to-disabled-bot-default"))
        .await;
    fx.wait_done(&bot_caller, &disabled_call).await;

    let disabled_send_result = last_session_send_result(&fx, &bot_caller).await;
    assert!(
        disabled_send_result
            .get("completion")
            .is_some_and(|value| !value.is_null()),
        "disabled Bot session must restore default on_complete receipt: {disabled_send_result}"
    );

    wait_for_condition("disabled Bot session steered in-flight run", || async {
        disabled_bot_steered.load(Ordering::SeqCst) >= 1
    })
    .await;
    release_disabled_bot.cancel();
    fx.wait_done(&bot, &disabled_hold).await;
    fx.wait_idle(&bot).await;

    wait_for_condition(
        "bot_caller receives session_completion when Bot is disabled",
        || async {
            let h = fx
                .query(
                    "history",
                    json!({ "sessionId": bot_caller, "position": { "kind": "tail" } }),
                )
                .await;
            h["chunks"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|e| e["origin"]["kind"] == "session_completion")
            })
        },
    )
    .await;
    fx.wait_idle(&bot_caller).await;
}
