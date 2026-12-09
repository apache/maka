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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bot_controls_existing_sessions_tools_and_prompt() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let other_id = Arc::new(Mutex::new(String::new()));
    let user_task_id = Arc::new(Mutex::new(String::new()));
    let other_models = Arc::new(Mutex::new(Vec::<String>::new()));
    let other_answered = Arc::new(Mutex::new(Vec::<String>::new()));
    let bot_system_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let tool_outputs = Arc::new(Mutex::new(Vec::<String>::new()));

    let mock_other_id = other_id.clone();
    let mock_user_task_id = user_task_id.clone();
    let mock_other_models = other_models.clone();
    let mock_other_answered = other_answered.clone();
    let mock_bot_prompts = bot_system_prompts.clone();
    let mock_tool_outputs = tool_outputs.clone();
    let mock_nonce = nonce.clone();

    let server =
        MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![
                    ModelEntry::simple("gpt-4.1"),
                    ModelEntry::simple("gpt-4.1-mini"),
                ],
                ..Default::default()
            })
            .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
                let text = message_text(request);
                let tool_results: Vec<&str> = request
                    .messages
                    .iter()
                    .filter(|m| m.role == NormalizedRole::Tool)
                    .map(|m| m.text.as_str())
                    .collect();

                if text.contains(&format!("existing-other-{mock_nonce}")) {
                    mock_other_models
                        .lock()
                        .unwrap()
                        .push(request.model.clone());
                    return TurnPlan::new()
                        .with_response_id("other-done")
                        .push_text("other-done")
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::Stop);
                }

                if text.contains(&format!("ask-bot-{mock_nonce}")) {
                    let asked = request.messages.iter().any(|m| {
                        m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some("o_ask")
                    });
                    if !asked {
                        if !request.tools.iter().any(|t| t.name == "AskUserQuestion") {
                            return TurnPlan::new()
                                .with_response_id("other-ask-search")
                                .push_tool_call(
                                    "o_search",
                                    "tool_search",
                                    json!({ "query": "AskUserQuestion", "limit": 5 }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        return TurnPlan::new()
                            .with_response_id("other-ask")
                            .push_tool_call(
                                "o_ask",
                                "AskUserQuestion",
                                json!({
                                    "questions": [{
                                        "question": "Approve deployment?",
                                        "options": [{ "label": "Yes" }, { "label": "No" }],
                                    }]
                                }),
                            )
                            .with_usage(Usage::new(10, 5))
                            .finish(FinishReason::ToolCalls);
                    }
                    mock_other_answered
                        .lock()
                        .unwrap()
                        .push(tool_results.last().copied().unwrap_or_default().to_owned());
                    return TurnPlan::new()
                        .with_response_id("other-answered")
                        .push_text("got-answer")
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::Stop);
                }

                if text.contains(&format!("coord-{mock_nonce}")) {
                    if let Some(sys) = request.messages.iter().find(|m| {
                        matches!(m.role, NormalizedRole::System | NormalizedRole::Developer)
                    }) {
                        mock_bot_prompts.lock().unwrap().push(sys.text.clone());
                    }
                    let target = mock_other_id.lock().unwrap().clone();
                    match tool_results.len() {
                        0 => {
                            return TurnPlan::new()
                                .with_response_id("bot-step-0")
                                .push_tool_call(
                                    "c_search",
                                    "tool_search",
                                    json!({
                                        "query": "SessionManage NoteSearch SessionSend SessionRead SessionRespond ScheduledTask RequestMemoryExtraction",
                                        "limit": 12,
                                    }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        1 => {
                            return TurnPlan::new()
                                .with_response_id("bot-step-1")
                                .push_tool_call(
                                    "c_search_web",
                                    "tool_search",
                                    json!({ "query": "WebSearch", "limit": 5 }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        2 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[1].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-2")
                                .push_tool_call(
                                    "c_manage",
                                    "SessionManage",
                                    json!({
                                        "sessionId": target,
                                        "action": { "kind": "update", "title": "Renamed by Bot" },
                                    }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        3 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[2].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-3")
                                .push_tool_call("c_note", "NoteSearch", json!({}))
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        4 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[3].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-4")
                                .push_tool_call("c_mem", "RequestMemoryExtraction", json!({}))
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        5 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[4].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-5")
                                .push_tool_call(
                                    "c_send",
                                    "SessionSend",
                                    json!({
                                        "sessionId": target,
                                        "message": format!("existing-other-{mock_nonce}"),
                                        "delivery": "queue",
                                        "onComplete": "none",
                                    }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        6 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[5].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-6")
                                .push_tool_call(
                                    "c_sched_list",
                                    "ScheduledTask",
                                    json!({ "request": { "mode": "list", "after": null } }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        7 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[6].to_owned());
                            let task_id = mock_user_task_id.lock().unwrap().clone();
                            return TurnPlan::new()
                                .with_response_id("bot-step-7")
                                .push_tool_call(
                                    "c_sched_pause",
                                    "ScheduledTask",
                                    json!({ "request": { "mode": "pause", "taskId": task_id, "revision": 1 } }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        8 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[7].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-8")
                                .push_tool_call(
                                    "c_read_other",
                                    "SessionRead",
                                    json!({ "sessionId": target, "view": "status_only" }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        9 => {
                            let read_out = tool_results[8].to_owned();
                            mock_tool_outputs.lock().unwrap().push(read_out.clone());
                            let parsed: Value = serde_json::from_str(&read_out).unwrap_or_default();
                            let req_id = parsed["pendingInteractions"][0]["requestId"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned();
                            return TurnPlan::new()
                                .with_response_id("bot-step-9")
                                .push_tool_call(
                                    "c_respond",
                                    "SessionRespond",
                                    json!({
                                        "sessionId": target,
                                        "requestId": req_id,
                                        "answer": { "kind": "question", "answers": ["Yes"] },
                                    }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        10 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[9].to_owned());
                            return TurnPlan::new()
                                .with_response_id("bot-step-10")
                                .push_tool_call("c_sleep", "sleep", json!({}))
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        _ => {}
                    }
                }

                TurnPlan::new()
                    .with_response_id("fallback")
                    .push_text("ok")
                    .with_usage(Usage::new(5, 2))
                    .finish(FinishReason::Stop)
            })
            .start()
            .await
            .unwrap();

    let base = server.base_url();
    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &base).await;

    let opened = call(
        &client,
        "agent",
        "openBot",
        json!({"title": "Coordinator Bot"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let bot = opened["sessionId"].as_str().unwrap().to_owned();

    // Bot supports session-level system prompt read/write.
    let bot_meta = call(
        &client,
        "agent",
        "sessionRead",
        json!({"sessionId": bot}),
        Attachments::new(),
    )
    .await;
    let prompt_saved = call(
        &client,
        "agent",
        "setSystemPrompt",
        json!({
            "sessionId": bot,
            "expectedRevision": bot_meta["session"]["revision"],
            "prompt": format!("BOT_CUSTOM_PROMPT_{nonce}"),
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(prompt_saved["kind"], "committed", "{prompt_saved}");
    let prompt_read = call(
        &client,
        "agent",
        "systemPrompt",
        json!({"sessionId": bot}),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        prompt_read["prompt"].as_str(),
        Some(format!("BOT_CUSTOM_PROMPT_{nonce}").as_str())
    );

    // Bot is eligible for automatic memory controls.
    let auto_mem = call(
        &client,
        "agent",
        "setAutomaticMemory",
        json!({ "sessionId": bot, "enabled": true }),
        Attachments::new(),
    )
    .await;
    assert_eq!(auto_mem["enabled"], true, "{auto_mem}");

    // Independent user-created session using gpt-4.1-mini (different from Bot's gpt-4.1).
    let created_other = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Independent Session",
            "labels": [],
            "workspace": { "kind": "directory", "path": sandbox.home.to_string_lossy() },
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
    assert_eq!(created_other["kind"], "created", "{created_other}");
    let other = created_other["session"]["id"].as_str().unwrap().to_owned();
    *other_id.lock().unwrap() = other.clone();

    let other_session = &created_other["session"];
    let sched_created = call(
        &client,
        "agent",
        "schedule",
        json!({
            "kind": "create",
            "input": {
                "timezone": "UTC",
                "misfire": "skip",
                "task": {
                    "title": format!("User task {nonce}"),
                    "intentBody": "Check status",
                    "schedule": { "kind": "once", "runAt": 4_102_444_800_000i64 },
                    "effect": {
                        "kind": "session",
                        "target": {
                            "sessionId": other,
                            "workspace": other_session["workspace"],
                            "permissions": other_session["permissions"],
                            "binding": other_session["binding"],
                            "boundaryRevision": other_session["boundaryRevision"],
                        },
                        "model": { "connectionId": connection, "modelId": "gpt-4.1-mini" },
                    },
                },
            },
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sched_created["kind"], "committed", "{sched_created}");
    let created_task_id = sched_created["taskId"].as_str().unwrap().to_owned();
    *user_task_id.lock().unwrap() = created_task_id.clone();

    let ask_sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": other,
            "message": format!("ask-bot-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(ask_sent["kind"], "queued", "{ask_sent}");
    for _ in 0..200 {
        let pending = call(
            &client,
            "agent",
            "pendingInteractions",
            json!({ "sessionId": other }),
            Attachments::new(),
        )
        .await;
        if pending["entries"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": bot,
            "message": format!("coord-{nonce}"),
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
    wait_completed(&client, &bot, &sent["messageId"]).await;

    // Wait for the independent session to finish the message Bot sent to it.
    for _ in 0..200 {
        if !other_models.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        bot_system_prompts
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains(&format!("BOT_CUSTOM_PROMPT_{nonce}"))),
        "Bot custom system prompt must be delivered alongside Bot instructions"
    );

    let other_after = call(
        &client,
        "agent",
        "sessionRead",
        json!({"sessionId": other}),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        other_after["session"]["title"], "Renamed by Bot",
        "Bot must be able to manage non-child sessions via SessionManage"
    );

    assert_eq!(
        other_models.lock().unwrap().as_slice(),
        ["gpt-4.1-mini"],
        "Bot SessionSend must preserve target session's configured model instead of overwriting with Bot's model"
    );

    let outputs = tool_outputs.lock().unwrap();
    assert!(
        outputs.len() >= 5,
        "expected 5 recorded tool results before sleep, got {}",
        outputs.len()
    );
    assert!(
        !outputs[0].contains("WebSearch"),
        "WebSearch must not appear in Bot tool_search results, got: {}",
        outputs[0]
    );
    let note_result: Value = serde_json::from_str(&outputs[2])
        .unwrap_or_else(|err| panic!("NoteSearch must return valid JSON ({err}): {}", outputs[2]));
    assert!(
        note_result.get("notes").is_some(),
        "NoteSearch must return a SearchOutput payload with notes, got: {note_result}"
    );
    assert_eq!(
        outputs[3].trim(),
        "true",
        "RequestMemoryExtraction must record a real automatic memory mark for a Bot user run, got: {}",
        outputs[3]
    );
    assert!(
        outputs[5].contains(&created_task_id),
        "Bot ScheduledTask list must include user-created tasks across conversations, got: {}",
        outputs[5]
    );
    let task_after = call(
        &client,
        "agent",
        "schedules",
        json!({ "kind": "get", "taskId": created_task_id }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        task_after["detail"]["task"]["status"], "paused",
        "Bot must be able to pause a user-created ScheduledTask, got: {task_after}"
    );
    wait_completed(&client, &other, &ask_sent["messageId"]).await;
    assert!(
        other_answered
            .lock()
            .unwrap()
            .iter()
            .any(|ans| ans.contains("Yes")),
        "Bot SessionRespond must deliver the answer to a non-child session, got: {:?}",
        *other_answered.lock().unwrap()
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[test]
fn migration_v86_rewrites_retired_not_your_worker_records_in_place() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE contents (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            content_sha256 TEXT NOT NULL UNIQUE,
            payload BLOB NOT NULL,
            encoding INTEGER NOT NULL DEFAULT 0,
            logical_bytes INTEGER
         );
         CREATE TABLE application_operations (
            deployment TEXT NOT NULL,
            namespace TEXT NOT NULL,
            operation TEXT NOT NULL,
            request_json BLOB NOT NULL,
            request_encoding INTEGER NOT NULL DEFAULT 0,
            outcome_json TEXT NOT NULL,
            outcome_content_id INTEGER REFERENCES contents(id),
            PRIMARY KEY (deployment, namespace, operation)
         );
         CREATE TABLE agent_cross_root_outbox (
            owner TEXT NOT NULL,
            op_id TEXT NOT NULL,
            receipt_json TEXT CHECK(json_valid(receipt_json))
         );
         CREATE TABLE agent_cross_root_inbox (
            source_root TEXT NOT NULL,
            op_id TEXT NOT NULL,
            receipt_json TEXT NOT NULL CHECK(json_valid(receipt_json))
         );
         CREATE TABLE agent_room_messages (
            owner TEXT NOT NULL,
            session TEXT NOT NULL,
            message TEXT NOT NULL,
            body_json TEXT NOT NULL CHECK(json_valid(body_json))
         );",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_cross_root_outbox(owner, op_id, receipt_json) VALUES('o','1',?1)",
        [r#"{"kind":"not_your_worker","sessionId":"s1"}"#],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_cross_root_inbox(source_root, op_id, receipt_json) VALUES('r','1',?1)",
        [r#"{"kind":"not_your_worker","sessionId":"s1"}"#],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_room_messages(owner, session, message, body_json) VALUES('o','room','m1',?1)",
        [r#"{"text":"literal agent_not_your_worker prose","deliveries":[{"kind":"rejected","sessionId":"s1","reason":"agent_not_your_worker"}]}"#],
    )
    .unwrap();

    let legacy_outcome =
        br#"{"kind":"success","value":{"kind":"not_your_worker","sessionId":"s1"}}"#;
    let legacy_content_id =
        maka_event_log::content::put(&conn, "sha256:legacy-not-your-worker", legacy_outcome)
            .unwrap();
    conn.execute(
        r#"INSERT INTO application_operations(deployment, namespace, operation, request_json, request_encoding, outcome_json, outcome_content_id)
         VALUES('d1', '["agent"]', 'op-send-1', ?1, 0, ?2, ?3)"#,
        rusqlite::params![
            r#"{"method":"sessionSend","contract":{"name":"maka.agent.Agent","version":1}}"#,
            r#"{"kind":"returned","resultVersion":1}"#,
            legacy_content_id,
        ],
    )
    .unwrap();
    conn.execute(
        r#"INSERT INTO application_operations(deployment, namespace, operation, request_json, request_encoding, outcome_json, outcome_content_id)
         VALUES('d1', '["other"]', 'op-other-1', ?1, 0, ?2, ?3)"#,
        rusqlite::params![
            r#"{"method":"otherOp","contract":{"name":"other.Plugin","version":1}}"#,
            r#"{"kind":"returned","resultVersion":1}"#,
            legacy_content_id,
        ],
    )
    .unwrap();

    let v86 = maka_agent_state::MIGRATIONS
        .iter()
        .find(|m| m.version == 86)
        .expect("v86 migration registered");
    if let Some(configure) = v86.configure {
        configure(&conn).unwrap();
    }
    conn.execute_batch(v86.sql).unwrap();
    if let Some(data) = v86.data {
        data(&conn).unwrap();
    }

    let outbox: String = conn
        .query_row(
            "SELECT receipt_json FROM agent_cross_root_outbox",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&outbox).unwrap(),
        json!({ "error": "agent_session_unavailable" })
    );
    let inbox: String = conn
        .query_row("SELECT receipt_json FROM agent_cross_root_inbox", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&inbox).unwrap(),
        json!({ "kind": "rejected", "sessionId": "s1", "reason": "turn_stopped", "skills": null })
    );
    let room_body: String = conn
        .query_row("SELECT body_json FROM agent_room_messages", [], |r| {
            r.get(0)
        })
        .unwrap();
    let parsed: Value = serde_json::from_str(&room_body).unwrap();
    assert_eq!(parsed["text"], "literal agent_not_your_worker prose");
    assert_eq!(
        parsed["deliveries"][0]["reason"],
        "agent_session_unavailable"
    );

    let (new_id, raw_bytes): (i64, Vec<u8>) = conn
        .query_row(
            r#"SELECT o.outcome_content_id, maka_content_bytes(c.payload, c.encoding)
             FROM application_operations o
             JOIN contents c ON c.id = o.outcome_content_id
             WHERE o.deployment='d1' AND o.namespace='["agent"]' AND o.operation='op-send-1'"#,
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_ne!(new_id, legacy_content_id);
    let op_result: OperationResult = serde_json::from_slice(&raw_bytes).unwrap();
    let OperationResult::Success { value } = op_result else {
        panic!("expected OperationResult::Success, got {op_result:?}");
    };
    let send_result: maka_agent_api::contract::SendResult = serde_json::from_value(value).unwrap();
    assert!(
        matches!(
            send_result,
            maka_agent_api::contract::SendResult::Rejected {
                ref session_id,
                reason: maka_agent_api::contract::SendRejection::TurnStopped,
                skills: None,
            } if session_id == "s1"
        ),
        "migrated operation receipt must decode cleanly into SendResult::Rejected"
    );
    let (other_id, other_bytes): (i64, Vec<u8>) = conn
        .query_row(
            r#"SELECT o.outcome_content_id, maka_content_bytes(c.payload, c.encoding)
             FROM application_operations o
             JOIN contents c ON c.id = o.outcome_content_id
             WHERE o.deployment='d1' AND o.namespace='["other"]' AND o.operation='op-other-1'"#,
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(other_id, legacy_content_id);
    assert_eq!(other_bytes.as_slice(), legacy_outcome);
}
