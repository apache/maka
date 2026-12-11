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
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::Notify;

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
    let release = Arc::new(AtomicBool::new(false));
    let wake = Arc::new(Notify::new());
    let (h, r, w) = (held_calls.clone(), release.clone(), wake.clone());
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let (h, r, w) = (h.clone(), r.clone(), w.clone());
        let text = last_user(&request).to_owned();
        async move {
            if text == "hold" && !r.load(Ordering::SeqCst) {
                h.fetch_add(1, Ordering::SeqCst);
                while !r.load(Ordering::SeqCst) {
                    w.notified().await;
                }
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
    release.store(true, Ordering::SeqCst);
    wake.notify_waiters();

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
