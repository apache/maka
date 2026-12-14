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
use maka_host_runtime::application::{NativeRequest, Subscription};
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

#[derive(PartialEq)]
pub(in crate::owner) enum BusyRead {
    Frontier,
    RetryFrontier,
    DriverSession,
}

struct Fault {
    session: String,
    read: BusyRead,
    reserve_after: Option<CancellationToken>,
    injected: tokio::sync::oneshot::Sender<tokio::time::Instant>,
}

thread_local! {
    static BUSY: std::cell::RefCell<Option<Fault>> = const { std::cell::RefCell::new(None) };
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
    ) -> tokio::sync::oneshot::Receiver<tokio::time::Instant> {
        let (injected, backoff) = tokio::sync::oneshot::channel();
        BUSY.set(Some(Fault {
            session: session.into(),
            read: self,
            reserve_after,
            injected,
        }));
        backoff
    }

    pub(in crate::owner) fn check(self, session: &str) -> Result<(), maka_event_log::StoreError> {
        let fault = BUSY.with_borrow_mut(|slot| {
            slot.take_if(|fault| fault.session == session && fault.read == self)
        });
        if let Some(fault) = fault
            && fault.injected.send(tokio::time::Instant::now()).is_ok()
        {
            return Err(maka_event_log::StoreError::WriterBusy);
        }
        Ok(())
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
    let backoff = read.inject(&session, None);
    let sent = fx.send(&session, json!("retry")).await;
    let started = tokio::time::timeout(Duration::from_secs(10), backoff)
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
    let started = if scenario == Withdrawal::RetryRead {
        tokio::time::timeout(
            Duration::from_secs(10),
            BusyRead::RetryFrontier.inject(&session, None),
        )
        .await
        .expect("retry frontier not reached")
        .expect("retry frontier fault")
    } else {
        started
    };
    client.cancel();
    tokio::time::timeout_at(started + Duration::from_secs(1), server.closing.cancelled())
        .await
        .expect("withdrawal must interrupt the retry");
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
            let started = retry.await.expect("second retry");
            next.release.cancel();
            if published {
                second.cancel();
            } else {
                next.publish.cancel();
                assert!(second.recv().await.is_none());
            }
            let done =
                tokio::time::timeout_at(started + Duration::from_secs(1), second.completion())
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
