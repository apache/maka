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

//! A Bot reports a worker's finished Run on the route it has now, not the one it
//! cached when the worker was created.

use crate::host_support as host;
use host::{Host, Sandbox};
use maka_capabilities::call::Attachments;
use maka_host_runtime::application::{host::Client, transport::Reply};
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry, NormalizedRequest,
    NormalizedRole, Protocol, TurnContext, TurnPlan, Usage,
};
use maka_plugin_core::{
    contract::ResourceType,
    operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt},
};
use serde_json::{Value, json};
use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct FixtureKey;
impl maka_capabilities::call::ReadResource for FixtureKey {
    fn encoding(&self) -> maka_capabilities::call::ResourceEncoding {
        maka_capabilities::call::ResourceEncoding::Utf8
    }
    fn resource_type(&self) -> ResourceType {
        ResourceType {
            name: "maka.text.utf8".into(),
            version: 1,
        }
    }
    fn bytes(&self) -> usize {
        b"bot-watch-fixture".len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        b"bot-watch-fixture"
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid fixture key range".into())
    }
}

async fn call(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    resources: Attachments,
) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut call = client
            .call(endpoint, method.into(), input, resources)
            .await
            .unwrap();
        call.start().await.unwrap();
        let mut reply = call.receive().await.unwrap();
        if let Reply::Prepared { .. } = reply {
            reply = call.confirm(json!({"purpose":"bot-watch"})).await.unwrap();
        }
        reply
            .cleanup()
            .expect("terminal physical reply")
            .as_ref()
            .expect("independent original call cleanup");
        match reply {
            Reply::Finished { result, .. } => result.unwrap(),
            Reply::Mutation { reply, .. } => match reply.receipt {
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                    cleanup,
                    ..
                } => {
                    assert_eq!(cleanup, OperationCleanup::Confirmed);
                    value
                }
                other => panic!("{endpoint}.{method} did not return a recorded success: {other:?}"),
            },
            other => panic!("unexpected terminal {endpoint}.{method}: {other:?}"),
        }
    })
    .await
    .unwrap_or_else(|_| panic!("bounded control call {endpoint}.{method}"))
}

fn message_text(request: &NormalizedRequest) -> String {
    request
        .messages
        .iter()
        .filter(|message| message.role == NormalizedRole::User)
        .map(|message| message.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn session_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(object) => {
            if let Some(Value::Object(session)) = object.get("session")
                && let Some(Value::String(id)) = session.get("id")
            {
                return Some(id.clone());
            }
            object.values().find_map(session_id)
        }
        Value::Array(items) => items.iter().find_map(session_id),
        _ => None,
    }
}

struct MockState {
    worker: Mutex<Option<String>>,
    wakes: AtomicUsize,
    wake_models: Mutex<Vec<String>>,
}

async fn start_mock(state: Arc<MockState>, nonce: String) -> MockAiServer {
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![
                ModelEntry::simple("gpt-4.1"),
                // A second model makes the Bot's latest Run route observable.
                ModelEntry::simple("gpt-4.1-mini"),
            ],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            assert_eq!(request.protocol, Protocol::OpenaiChatCompletions);
            let text = message_text(request);
            if text.contains("\"kind\":\"bot_worker\"") {
                state.wakes.fetch_add(1, Ordering::SeqCst);
                state
                    .wake_models
                    .lock()
                    .unwrap()
                    .push(request.model.clone());
                return TurnPlan::new()
                    .with_response_id("bot-watch")
                    .push_text("Acknowledged.")
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::Stop);
            }
            if let Some(created) = request.messages.last().and_then(|message| {
                (message.role == NormalizedRole::Tool
                    && message.tool_call_id.as_deref() == Some(&format!("create-{nonce}")))
                .then(|| serde_json::from_str::<Value>(&message.text).ok())
                .flatten()
                .and_then(|value| session_id(&value))
            }) {
                *state.worker.lock().unwrap() = Some(created);
                return TurnPlan::new()
                    .with_response_id("bot-watch")
                    .push_text("Delegated.")
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::Stop);
            }
            if text.contains(&format!("finish-{nonce}")) {
                return TurnPlan::new()
                    .with_response_id("bot-watch")
                    .push_text(format!("worker-done-{nonce}"))
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::Stop);
            }
            if text.contains(&format!("delegate-{nonce}")) {
                if request
                    .tools
                    .iter()
                    .any(|tool| tool.name == "SessionCreate")
                {
                    return TurnPlan::new()
                        .with_response_id("bot-watch")
                        .push_tool_call(
                            format!("create-{nonce}"),
                            "SessionCreate",
                            json!({"title": format!("Worker {nonce}")}),
                        )
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("bot-watch")
                    .push_tool_call(
                        format!("search-{nonce}"),
                        "tool_search",
                        json!({"query": "SessionCreate SessionSend", "limit": 2}),
                    )
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::ToolCalls);
            }
            TurnPlan::new()
                .with_response_id("bot-watch")
                .push_text("auxiliary complete")
                .with_usage(Usage::new(100, 10))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap()
}

async fn wait_worker(client: &Client, bot: &str, state: &MockState) -> String {
    for _ in 0..600 {
        if let Some(worker) = state.worker.lock().unwrap().clone() {
            return worker;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let session = call(
        client,
        "agent",
        "sessionRead",
        json!({"sessionId": bot}),
        Attachments::new(),
    )
    .await;
    panic!("the Bot never created a worker: {session}");
}

async fn wait_completed(client: &Client, session: &str, message_id: &Value) {
    let target = json!({"kind":"message","messageId":message_id});
    for _ in 0..1500 {
        let work = call(
            client,
            "agent",
            "work",
            json!({"sessionId":session,"target":target}),
            Attachments::new(),
        )
        .await;
        if work["kind"] == "delivered" {
            match work["execution"]["state"]["kind"].as_str() {
                Some("completed") => return,
                Some("failed" | "cancelled") => panic!("Run did not complete: {work}"),
                _ => {}
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("Run for {session} never completed");
}

async fn save_connection(client: &Client, base: &str) -> Value {
    let catalog = call(
        client,
        "settings",
        "connections",
        json!({"kind":"start"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(catalog["kind"], "ready");
    let created = call(
        client,
        "settings",
        "create",
        json!({
            "expectedCatalogRevision": catalog["revision"],
            "connection": {
                "slug": "bot-watch",
                "name": "Bot watch loopback",
                "provider": {
                    "packageId": "maka.providers",
                    "entryId": "maka.providers",
                    "scope": "profile",
                    "name": "openai-compatible",
                },
                "configuration": {"baseUrl": base},
                "enabled": true,
                "enabledModelIds": ["gpt-4.1", "gpt-4.1-mini"],
                "modelOverrides": {
                    "gpt-4.1": {"codeMode": false, "apiProtocol": "openai-chat-completions"},
                    "gpt-4.1-mini": {"codeMode": false, "apiProtocol": "openai-chat-completions"},
                },
            },
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(created["kind"], "committed", "{created}");
    let connection = created["connection"]["connectionId"].clone();
    let detail = call(
        client,
        "settings",
        "connection",
        json!({"connectionId": connection}),
        Attachments::new(),
    )
    .await;
    let secret: Arc<dyn maka_capabilities::call::ReadResource> = Arc::new(FixtureKey);
    let saved = call(
        client,
        "settings",
        "saveCredential",
        json!({"expected": detail["target"], "expectedCredential": null}),
        Attachments::from([("secret".into(), secret)]),
    )
    .await;
    assert_eq!(saved["kind"], "saved");
    connection
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_reports_a_worker_on_its_current_route() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let state = Arc::new(MockState {
        worker: Mutex::new(None),
        wakes: AtomicUsize::new(0),
        wake_models: Mutex::new(Vec::new()),
    });
    let server = start_mock(state.clone(), nonce.clone()).await;
    let base = server.base_url();

    let sandbox = Sandbox::new().await.unwrap();
    let rebound = sandbox.home.join("rebound");
    tokio::fs::create_dir_all(&rebound).await.unwrap();
    let mut hosts = Vec::new();
    hosts.push(Host::spawn(&sandbox).unwrap());
    let (client, _) = hosts.last_mut().unwrap().ready().await.unwrap();
    let connection = save_connection(&client, &base).await;

    let opened = call(
        &client,
        "agent",
        "openBot",
        json!({"title": "Bot watch regression"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let bot = opened["sessionId"].as_str().unwrap().to_owned();

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": bot,
            "message": format!("delegate-{nonce}"),
            "delivery": "queue",
            "backend": {
                "kind": "model",
                "connectionId": connection,
                "modelId": "gpt-4.1",
                "thinkingLevel": null,
            },
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent["kind"], "queued", "{sent}");
    let worker = wait_worker(&client, &bot, &state).await;
    wait_completed(&client, &bot, &sent["messageId"]).await;

    // Move the Bot away from the route cached when the worker was created.
    let session = call(
        &client,
        "agent",
        "sessionRead",
        json!({"sessionId": bot}),
        Attachments::new(),
    )
    .await;
    let changed = call(
        &client,
        "agent",
        "changeSessionWorkspace",
        json!({
            "sessionId": bot,
            "expectedRevision": session["session"]["revision"],
            "path": rebound.to_string_lossy(),
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(changed["kind"], "changed", "{changed}");

    // The model picker updates the saved preference without starting a Run.
    let selected = call(
        &client,
        "agent",
        "selectBackend",
        json!({
            "sessionId": bot,
            "backend": {
                "kind": "model",
                "connectionId": connection,
                "modelId": "gpt-4.1-mini",
                "thinkingLevel": null,
            },
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(selected["kind"], "committed", "{selected}");

    let finished = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": worker,
            "message": format!("finish-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(finished["kind"], "queued", "{finished}");
    wait_completed(&client, &worker, &finished["messageId"]).await;

    for _ in 0..600 {
        if state.wakes.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        state.wakes.load(Ordering::SeqCst),
        1,
        "the finished worker must be reported exactly once"
    );
    // A report replayed on the next poll would arrive after two poll intervals.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(
        state.wakes.load(Ordering::SeqCst),
        1,
        "the finished worker must not be reported twice"
    );
    assert_eq!(
        state.wake_models.lock().unwrap().as_slice(),
        ["gpt-4.1-mini"],
        "the wake must use the Bot's latest route, not the watch's cached one"
    );

    server.assert_no_panics();
    for mut host in hosts {
        host.cleanup().await.unwrap();
    }
    server.shutdown().await;
}
