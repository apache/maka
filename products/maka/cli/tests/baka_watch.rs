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

//! A Baka reports a worker's finished Run on the route it has now, not the one it
//! cached when the worker was created.

// The Unix peer suite also covers these IPC scenarios. Its other fixtures
// depend on Unix files, while the Baka pair runs on Windows named pipes too.
#[cfg(windows)]
#[path = "integration/remote_transport/maka_server/baka_work.rs"]
mod baka_work;

use crate::host_support as host;
use host::{Host, Sandbox};
use maka_capabilities::call::Attachments;
use maka_host_runtime::application::{
    host::{Client, LocalCall},
    transport::Reply,
};
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, HttpErrorSpec, MockAiBuilder, MockAiServer, ModelEntry,
    NormalizedRequest, NormalizedRole, Protocol, TurnContext, TurnPlan, Usage,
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
        b"baka-watch-fixture".len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        b"baka-watch-fixture"
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid fixture key range".into())
    }
}

pub(super) async fn call(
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
            reply = call.confirm(json!({"purpose":"baka-watch"})).await.unwrap();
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
                // A second model makes the Baka's latest Run route observable.
                ModelEntry::simple("gpt-4.1-mini"),
            ],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            assert_eq!(request.protocol, Protocol::OpenaiChatCompletions);
            let text = message_text(request);
            if text.contains("\"kind\":\"baka_worker\"") {
                state.wakes.fetch_add(1, Ordering::SeqCst);
                state
                    .wake_models
                    .lock()
                    .unwrap()
                    .push(request.model.clone());
                return TurnPlan::new()
                    .with_response_id("baka-watch")
                    .push_tool_call(format!("wake-sleep-{nonce}"), "sleep", json!({}))
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::ToolCalls);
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
                    .with_response_id("baka-watch")
                    .push_tool_call(format!("delegate-sleep-{nonce}"), "sleep", json!({}))
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::ToolCalls);
            }
            if text.contains(&format!("finish-{nonce}")) {
                return TurnPlan::new()
                    .with_response_id("baka-watch")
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
                        .with_response_id("baka-watch")
                        .push_tool_call(
                            format!("create-{nonce}"),
                            "SessionCreate",
                            json!({"title": format!("Worker {nonce}")}),
                        )
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("baka-watch")
                    .push_tool_call(
                        format!("search-{nonce}"),
                        "tool_search",
                        json!({"query": "SessionCreate SessionSend", "limit": 2}),
                    )
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::ToolCalls);
            }
            TurnPlan::new()
                .with_response_id("baka-watch")
                .push_text("auxiliary complete")
                .with_usage(Usage::new(100, 10))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap()
}

async fn wait_worker(client: &Client, baka: &str, state: &MockState) -> String {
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
        json!({"sessionId": baka}),
        Attachments::new(),
    )
    .await;
    panic!("the Baka never created a worker: {session}");
}

pub(super) async fn wait_completed(client: &Client, session: &str, message_id: &Value) {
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

pub(super) async fn save_connection(client: &Client, base: &str) -> Value {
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
                "slug": "baka-watch",
                "name": "Baka watch loopback",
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
async fn baka_head_tracks_only_the_live_registered_session() {
    async fn next_head(watch: &mut LocalCall) -> Value {
        let reply = tokio::time::timeout(Duration::from_secs(10), watch.pull())
            .await
            .expect("Baka lifecycle change did not reach watchBakaOutbox")
            .unwrap();
        let Reply::Item { value } = reply else {
            panic!("unexpected Baka subscription reply: {reply:?}");
        };
        value
    }

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let mut watch = client
        .call(
            "agent",
            "watchBakaOutbox".into(),
            json!({"limit": 0}),
            Default::default(),
        )
        .await
        .unwrap();
    watch.start().await.unwrap();
    assert!(matches!(watch.receive().await.unwrap(), Reply::Subscribed));
    assert_eq!(next_head(&mut watch).await["activeSessionId"], Value::Null);

    let agent = |method, input| call(&client, "agent", method, input, Attachments::new());
    let mut previous = Value::Null;
    for action in ["archive", "remove"] {
        let opened = agent("openBaka", json!({})).await;
        assert_eq!(opened["created"], true, "{opened}");
        let id = &opened["sessionId"];
        assert_ne!(id, &previous);
        let head = next_head(&mut watch).await;
        assert_eq!(head["sessionId"], *id);
        assert_eq!(head["activeSessionId"], *id);
        let existing = agent("openBaka", json!({})).await;
        assert_eq!(existing["sessionId"], *id);
        assert_eq!(existing["created"], false);

        let observed = agent("sessionRead", json!({"sessionId": id})).await;
        let changed = agent("changeSession", json!({
            "sessionId": id, "action": action, "expectedRevision": observed["session"]["revision"]
        })).await;
        assert_eq!(
            changed["kind"],
            if action == "archive" {
                "changed"
            } else {
                "removed"
            },
            "{changed}"
        );
        let head = next_head(&mut watch).await;
        assert_eq!(head["sessionId"], *id);
        assert_eq!(head["activeSessionId"], Value::Null);
        previous = id.clone();
    }
    let replacement = agent("openBaka", json!({})).await;
    assert_eq!(replacement["created"], true, "{replacement}");
    assert_ne!(replacement["sessionId"], previous);
    assert_eq!(
        next_head(&mut watch).await["activeSessionId"],
        replacement["sessionId"]
    );
    watch.close().await.unwrap();
    host.cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_reports_a_worker_on_its_current_route() {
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
    let mut hosts = vec![Host::spawn(&sandbox).unwrap()];
    let (client, _) = hosts.last_mut().unwrap().ready().await.unwrap();
    let connection = save_connection(&client, &base).await;

    let opened = call(
        &client,
        "agent",
        "openBaka",
        json!({"title": "Baka watch regression"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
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
    let worker = wait_worker(&client, &baka, &state).await;
    wait_completed(&client, &baka, &sent["messageId"]).await;

    // Baka sessions are pinned to $HOME and reject changeSessionWorkspace.
    let session = call(
        &client,
        "agent",
        "sessionRead",
        json!({"sessionId": baka}),
        Attachments::new(),
    )
    .await;
    let original_workspace = session["session"]["workspacePath"]
        .as_str()
        .expect("baka workspace path")
        .to_owned();
    let changed = call(
        &client,
        "agent",
        "changeSessionWorkspace",
        json!({
            "sessionId": baka,
            "expectedRevision": session["session"]["revision"],
            "path": rebound.to_string_lossy(),
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(changed["kind"], "rejected", "{changed}");
    assert_eq!(changed["reason"], "session_unavailable", "{changed}");
    let after_reject = call(
        &client,
        "agent",
        "sessionRead",
        json!({"sessionId": baka}),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        after_reject["session"]["workspacePath"].as_str(),
        Some(original_workspace.as_str()),
        "rejected workspace change must leave the Baka workspace unchanged"
    );

    // Move the Baka away from the route cached when the worker was created:
    // the model picker updates the saved preference without starting a Run.
    let selected = call(
        &client,
        "agent",
        "selectBackend",
        json!({
            "sessionId": baka,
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
        "the wake must use the Baka's latest route, not the watch's cached one"
    );

    server.assert_no_panics();
    for mut host in hosts {
        host.cleanup().await.unwrap();
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undecodable_completion_rows_are_retired_without_blocking_the_wake() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let state = Arc::new(MockState {
        worker: Mutex::new(None),
        wakes: AtomicUsize::new(0),
        wake_models: Mutex::new(Vec::new()),
    });
    let server = start_mock(state.clone(), nonce.clone()).await;
    let base = server.base_url();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &base).await;

    let opened = call(
        &client,
        "agent",
        "openBaka",
        json!({"title": "Baka completion regression"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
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
    let worker = wait_worker(&client, &baka, &state).await;
    wait_completed(&client, &baka, &sent["messageId"]).await;

    let db_path = sandbox.root.join("runtime-rust.sqlite");
    // Session ids are `<owner prefix><32 hex chars>`; the completion key hex-encodes
    // the owner, worker and recipient exactly as the store does.
    let prefix = &baka[..baka.len() - 32];
    let owner_prefix = format!("v1/{}/", hex::encode(prefix));
    let pair_prefix = format!(
        "{owner_prefix}{}/{}/",
        hex::encode(&worker),
        hex::encode(&baka)
    );
    let bad_row = format!("{pair_prefix}00undecodable");
    let bad_request = format!("{pair_prefix}01badrequest");
    let bad_frozen = format!("{pair_prefix}02badfrozen");
    let bad_retire = format!("{pair_prefix}03badretire");

    let db = rusqlite::Connection::open(&db_path).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let binding_id: String = db
        .query_row(
            "SELECT json_extract(configuration, '$.workspace.id') FROM session_control WHERE id=?",
            [&baka],
            |row| row.get(0),
        )
        .unwrap();
    let (workspace_json, permission_epoch): (String, u64) = db
        .query_row(
            "SELECT workspace_json, permission_epoch FROM workspace_bindings WHERE id=?",
            [&binding_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let workspace: serde_json::Value = serde_json::from_str(&workspace_json).unwrap();
    let baka_run: String = db
        .query_row(
            "SELECT run FROM agent_catalog_runs WHERE session=? ORDER BY admission_sequence DESC LIMIT 1",
            [&baka],
            |row| row.get(0),
        )
        .unwrap();
    let valid_request = |epoch: u64| {
        json!({
            "source": {
                "sessionId": baka,
                "turnId": format!("turn-{nonce}"),
                "runId": baka_run,
            },
            "model": {
                "connectionId": connection,
                "modelId": "gpt-4.1",
            },
            "thinking_level": null,
            "workspace": workspace,
            "binding": {
                "id": binding_id,
                "permissionEpoch": epoch,
            },
        })
    };
    let rows = [
        (bad_row.as_str(), r#"{"bad":true}"#.to_owned()),
        (
            bad_request.as_str(),
            json!({
                "session_id": worker,
                "message_id": "bad-request-msg",
                "recipient": baka,
                "request": {"bad": true},
                "notification": null,
            })
            .to_string(),
        ),
        (
            bad_frozen.as_str(),
            json!({
                "session_id": worker,
                "message_id": "bad-frozen-msg",
                "recipient": baka,
                "request": valid_request(permission_epoch),
                "notification": {"bad": true},
            })
            .to_string(),
        ),
        (
            bad_retire.as_str(),
            json!({
                "session_id": worker,
                "message_id": "bad-retire-msg",
                "recipient": baka,
                "request": valid_request(permission_epoch + 1),
                "notification": {"bad": true},
            })
            .to_string(),
        ),
    ];
    for (key, value) in &rows {
        db.execute(
            "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
            rusqlite::params![key, value],
        )
        .unwrap();
    }
    let upper = format!("{pair_prefix}g");
    let inserted: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM plugin_data WHERE package_id='maka.agent.completions' AND scope_id='profile' AND key>=? AND key<?",
            rusqlite::params![pair_prefix, upper],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        inserted,
        rows.len() as i64,
        "all corrupted completion rows must exist before the restart"
    );
    drop(db);

    // Rows are scanned before the producer waits on commit topics, so a restart
    // reproduces the durable-corruption path rather than relying on a topic event.
    host.cleanup().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();

    let mut remaining = None;
    for _ in 0..600 {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        remaining = Some(
            db.query_row(
                "SELECT COUNT(*) FROM plugin_data WHERE package_id='maka.agent.completions' AND scope_id='profile' AND key>=? AND key<?",
                rusqlite::params![pair_prefix, upper],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        );
        if remaining == Some(0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        remaining,
        Some(0),
        "all undecodable completion rows must be retired on startup"
    );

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
    // Give a duplicate wake a chance to arrive so the count is a real convergence check.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        state.wakes.load(Ordering::SeqCst),
        1,
        "the undecodable row must not block the worker completion wake"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_controls_existing_sessions_tools_and_prompt() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let other_id = Arc::new(Mutex::new(String::new()));
    let user_task_id = Arc::new(Mutex::new(String::new()));
    let other_models = Arc::new(Mutex::new(Vec::<String>::new()));
    let other_answered = Arc::new(Mutex::new(Vec::<String>::new()));
    let baka_system_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let tool_outputs = Arc::new(Mutex::new(Vec::<String>::new()));

    let mock_other_id = other_id.clone();
    let mock_user_task_id = user_task_id.clone();
    let mock_other_models = other_models.clone();
    let mock_other_answered = other_answered.clone();
    let mock_baka_prompts = baka_system_prompts.clone();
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

                if text.contains(&format!("ask-baka-{mock_nonce}")) {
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
                        mock_baka_prompts.lock().unwrap().push(sys.text.clone());
                    }
                    let target = mock_other_id.lock().unwrap().clone();
                    match tool_results.len() {
                        0 => {
                            return TurnPlan::new()
                                .with_response_id("baka-step-0")
                                .push_tool_call(
                                    "c_search",
                                    "tool_search",
                                    json!({
                                        "query": "SessionManage NoteSearch SessionSend SessionRead SessionRespond ScheduledTask ManageMemory",
                                        "limit": 12,
                                    }),
                                )
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        1 => {
                            return TurnPlan::new()
                                .with_response_id("baka-step-1")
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
                                .with_response_id("baka-step-2")
                                .push_tool_call(
                                    "c_manage",
                                    "SessionManage",
                                    json!({
                                        "sessionId": target,
                                        "action": { "kind": "update", "title": "Renamed by Baka" },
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
                                .with_response_id("baka-step-3")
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
                                .with_response_id("baka-step-4")
                                .push_tool_call("c_mem", "ManageMemory", json!({ "action": "add", "content": "User prefers concise deployment reports", "pinned": false }))
                                .with_usage(Usage::new(10, 5))
                                .finish(FinishReason::ToolCalls);
                        }
                        5 => {
                            mock_tool_outputs
                                .lock()
                                .unwrap()
                                .push(tool_results[4].to_owned());
                            return TurnPlan::new()
                                .with_response_id("baka-step-5")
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
                                .with_response_id("baka-step-6")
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
                                .with_response_id("baka-step-7")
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
                                .with_response_id("baka-step-8")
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
                                .with_response_id("baka-step-9")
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
                                .with_response_id("baka-step-10")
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
        "openBaka",
        json!({"title": "Coordinator Baka"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();

    // Baka supports session-level system prompt read/write.
    let baka_meta = call(
        &client,
        "agent",
        "sessionRead",
        json!({"sessionId": baka}),
        Attachments::new(),
    )
    .await;
    let prompt_saved = call(
        &client,
        "agent",
        "setSystemPrompt",
        json!({
            "sessionId": baka,
            "expectedRevision": baka_meta["session"]["revision"],
            "prompt": format!("BAKA_CUSTOM_PROMPT_{nonce}"),
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(prompt_saved["kind"], "committed", "{prompt_saved}");
    let prompt_read = call(
        &client,
        "agent",
        "systemPrompt",
        json!({"sessionId": baka}),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        prompt_read["prompt"].as_str(),
        Some(format!("BAKA_CUSTOM_PROMPT_{nonce}").as_str())
    );

    let preferences = call(
        &client,
        "settings",
        "assistantPreferences",
        json!({}),
        Attachments::new(),
    )
    .await;
    let enabled = call(
        &client,
        "settings",
        "updateAssistantPreferences",
        json!({
            "expectedRevision": preferences["revision"],
            "mutation": {"kind":"memory", "value":{"enabled":true, "agentReadEnabled":true}}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(enabled["kind"], "committed", "{enabled}");

    // Baka owns Baka Memory v2 exclusively when memory is enabled.

    // Independent user-created session using gpt-4.1-mini (different from Baka's gpt-4.1).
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
            "message": format!("ask-baka-{nonce}"),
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
            "sessionId": baka,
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
    wait_completed(&client, &baka, &sent["messageId"]).await;

    // Wait for the independent session to finish the message Baka sent to it.
    for _ in 0..200 {
        if !other_models.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(
        baka_system_prompts
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains(&format!("BAKA_CUSTOM_PROMPT_{nonce}"))),
        "Baka custom system prompt must be delivered alongside Baka instructions"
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
        other_after["session"]["title"], "Renamed by Baka",
        "Baka must be able to manage non-child sessions via SessionManage"
    );

    assert_eq!(
        other_models.lock().unwrap().as_slice(),
        ["gpt-4.1-mini"],
        "Baka SessionSend must preserve target session's configured model instead of overwriting with Baka's model"
    );

    {
        let outputs = tool_outputs.lock().unwrap();
        assert!(
            outputs.len() >= 5,
            "expected 5 recorded tool results before sleep, got {}",
            outputs.len()
        );
        assert!(
            !outputs[0].contains("WebSearch"),
            "WebSearch must not appear in Baka tool_search results, got: {}",
            outputs[0]
        );
        let note_result: Value = serde_json::from_str(&outputs[2]).unwrap_or_else(|err| {
            panic!("NoteSearch must return valid JSON ({err}): {}", outputs[2])
        });
        assert!(
            note_result.get("notes").is_some(),
            "NoteSearch must return a SearchOutput payload with notes, got: {note_result}"
        );
        let mem_result: Value = serde_json::from_str(&outputs[3]).unwrap_or_else(|err| {
            panic!(
                "ManageMemory must return valid JSON ({err}): {}",
                outputs[3]
            )
        });
        assert_eq!(
            mem_result["ok"], true,
            "ManageMemory must persist a Baka memory for a Baka run, got: {mem_result}"
        );
        assert!(
            mem_result["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("m_")),
            "ManageMemory receipt must include short memory id, got: {mem_result}"
        );
        assert_eq!(
            mem_result["counts"]["total"], 1,
            "ManageMemory receipt must report persisted total count, got: {mem_result}"
        );
        assert!(
            outputs[5].contains(&created_task_id),
            "Baka ScheduledTask list must include user-created tasks across conversations, got: {}",
            outputs[5]
        );
    }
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
        "Baka must be able to pause a user-created ScheduledTask, got: {task_after}"
    );
    wait_completed(&client, &other, &ask_sent["messageId"]).await;
    assert!(
        other_answered
            .lock()
            .unwrap()
            .iter()
            .any(|ans| ans.contains("Yes")),
        "Baka SessionRespond must deliver the answer to a non-child session, got: {:?}",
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
            r#"{"method":"send","contract":{"name":"other.Plugin","version":1}}"#,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_reset_archives_descendants_atomically_and_keeps_list_clean() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let created_sessions: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let created_for_mock = created_sessions.clone();
    let mock_nonce = nonce.clone();

    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let text = message_text(request);
            for message in &request.messages {
                if message.role == NormalizedRole::Tool
                    && let Ok(body) = serde_json::from_str::<Value>(message.text.as_str())
                    && let Some(id) = body.pointer("/session/id").and_then(Value::as_str)
                    && let Some(title) = body.pointer("/session/title").and_then(Value::as_str)
                {
                    let mut guard = created_for_mock.lock().unwrap();
                    if !guard.iter().any(|(_, existing)| existing == id) {
                        guard.push((title.to_owned(), id.to_owned()));
                    }
                }
            }
            if let Some(title) = text
                .split_whitespace()
                .rev()
                .find_map(|tok| tok.strip_prefix(&format!("spawn-{mock_nonce}:")))
            {
                let call_id = format!("spawn-{title}");
                let already_created = request.messages.iter().any(|m| {
                    m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some(&call_id)
                });
                if already_created {
                    if request.tools.iter().any(|t| t.name == "sleep") {
                        return TurnPlan::new()
                            .with_response_id("spawn-done")
                            .push_tool_call(format!("spawn-sleep-{title}"), "sleep", json!({}))
                            .with_usage(Usage::new(10, 5))
                            .finish(FinishReason::ToolCalls);
                    }
                    return TurnPlan::new()
                        .with_response_id("spawn-done")
                        .push_text(format!("spawned-{title}"))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::Stop);
                }
                if !request.tools.iter().any(|t| t.name == "SessionCreate") {
                    return TurnPlan::new()
                        .with_response_id("spawn-search")
                        .push_tool_call(
                            format!("search-{title}"),
                            "tool_search",
                            json!({ "query": "SessionCreate", "limit": 5 }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("spawn-call")
                    .push_tool_call(call_id, "SessionCreate", json!({ "title": title }))
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
            }
            if text.contains(&format!("block-child-{mock_nonce}")) {
                let asked = request.messages.iter().any(|m| {
                    m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some("ask-busy")
                });
                if !asked {
                    if !request.tools.iter().any(|t| t.name == "AskUserQuestion") {
                        return TurnPlan::new()
                            .with_response_id("busy-search")
                            .push_tool_call(
                                "busy-search-call",
                                "tool_search",
                                json!({ "query": "AskUserQuestion", "limit": 5 }),
                            )
                            .with_usage(Usage::new(10, 5))
                            .finish(FinishReason::ToolCalls);
                    }
                    return TurnPlan::new()
                        .with_response_id("busy-ask")
                        .push_tool_call(
                            "ask-busy",
                            "AskUserQuestion",
                            json!({
                                "questions": [{
                                    "question": "Hold worker open?",
                                    "options": [{ "label": "Yes" }, { "label": "No" }],
                                }]
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("busy-done")
                    .push_text("worker-unblocked")
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::Stop);
            }
            TurnPlan::new()
                .with_response_id("idle")
                .push_text("ok")
                .with_usage(Usage::new(10, 5))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1",
        "thinkingLevel": null,
    });

    let open_a = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka A" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(open_a["kind"], "opened", "{open_a}");
    let baka_a = open_a["sessionId"].as_str().unwrap().to_owned();

    // Ordinary root session with its own child to prove non-Baka archiving is untouched.
    let created_plain = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Plain Parent",
            "labels": [],
            "workspace": { "kind": "directory", "path": sandbox.home.to_string_lossy() },
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(created_plain["kind"], "created", "{created_plain}");
    let plain_parent = created_plain["session"]["id"].as_str().unwrap().to_owned();

    let spawn_under = |parent: String, label: &'static str| {
        let client = &client;
        let nonce = &nonce;
        let backend = &backend;
        let created_sessions = &created_sessions;
        async move {
            let sent = call(
                client,
                "agent",
                "send",
                json!({
                    "sessionId": parent,
                    "message": format!("spawn-{nonce}:{label}"),
                    "delivery": "queue",
                    "backend": backend,
                }),
                Attachments::new(),
            )
            .await;
            assert_eq!(sent["kind"], "queued", "{sent}");
            wait_completed(client, &parent, &sent["messageId"]).await;
            created_sessions
                .lock()
                .unwrap()
                .iter()
                .find(|(title, _)| title == label)
                .map(|(_, id)| id.clone())
                .unwrap_or_else(|| panic!("expected child {label} to be created under {parent}"))
        }
    };

    let worker_a1 = spawn_under(baka_a.clone(), "worker-a1").await;
    let grandchild_a2 = spawn_under(worker_a1.clone(), "grandchild-a2").await;
    let plain_child = spawn_under(plain_parent.clone(), "plain-child").await;

    // Reset Baka A once worker_a1's completion wake on Baka A settles.
    let mut archived_a = json!(null);
    for _ in 0..100 {
        let obs = call(
            &client,
            "agent",
            "sessionRead",
            json!({ "sessionId": baka_a }),
            Attachments::new(),
        )
        .await;
        let attempt = call(
            &client,
            "agent",
            "changeSession",
            json!({
                "sessionId": baka_a,
                "expectedRevision": obs["session"]["revision"],
                "action": "archive",
            }),
            Attachments::new(),
        )
        .await;
        if attempt["kind"] == "changed" {
            archived_a = attempt;
            break;
        }
        assert_eq!(attempt["reason"], "busy", "{attempt}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(archived_a["kind"], "changed", "{archived_a}");

    let open_b = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka B" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(open_b["kind"], "opened", "{open_b}");
    assert_eq!(open_b["created"], true, "{open_b}");
    let baka_b = open_b["sessionId"].as_str().unwrap().to_owned();
    assert_ne!(baka_b, baka_a);

    for id in [&baka_a, &worker_a1, &grandchild_a2] {
        let obs = call(
            &client,
            "agent",
            "sessionRead",
            json!({ "sessionId": id }),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            obs["session"]["archived"], true,
            "expected Baka A descendant {id} to be archived: {obs}"
        );
    }

    let active_list = call(
        &client,
        "agent",
        "list",
        json!({
            "filter": "all",
            "rootsOnly": true,
            "position": { "kind": "start" },
        }),
        Attachments::new(),
    )
    .await;
    let active_ids: Vec<&str> = active_list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(active_ids.contains(&baka_b.as_str()), "{active_ids:?}");
    assert!(
        active_ids.contains(&plain_parent.as_str()),
        "{active_ids:?}"
    );
    assert!(!active_ids.contains(&baka_a.as_str()), "{active_ids:?}");
    assert!(!active_ids.contains(&worker_a1.as_str()), "{active_ids:?}");
    assert!(
        !active_ids.contains(&grandchild_a2.as_str()),
        "{active_ids:?}"
    );

    let archived_list = call(
        &client,
        "agent",
        "list",
        json!({
            "filter": "archived",
            "rootsOnly": false,
            "position": { "kind": "start" },
        }),
        Attachments::new(),
    )
    .await;
    let archived_ids: Vec<&str> = archived_list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert!(archived_ids.contains(&baka_a.as_str()), "{archived_ids:?}");
    assert!(
        archived_ids.contains(&worker_a1.as_str()),
        "{archived_ids:?}"
    );
    assert!(
        archived_ids.contains(&grandchild_a2.as_str()),
        "{archived_ids:?}"
    );

    // Atomic rejection when a Baka descendant is busy: neither Baka B nor its idle sibling is archived.
    let worker_b_idle = spawn_under(baka_b.clone(), "worker-b-idle").await;
    let worker_b_busy = spawn_under(baka_b.clone(), "worker-b-busy").await;
    let busy_sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": worker_b_busy,
            "message": format!("block-child-{nonce}"),
            "delivery": "queue",
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(busy_sent["kind"], "queued", "{busy_sent}");

    let mut pending_request_id = None;
    for _ in 0..200 {
        let pending = call(
            &client,
            "agent",
            "pendingInteractions",
            json!({ "sessionId": worker_b_busy }),
            Attachments::new(),
        )
        .await;
        if let Some(req) = pending["entries"]
            .as_array()
            .and_then(|entries| entries.first())
            .and_then(|entry| entry["requestId"].as_str())
        {
            pending_request_id = Some(req.to_owned());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let request_id = pending_request_id.expect("busy worker must reach pending AskUserQuestion");

    let baka_b_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": baka_b }),
        Attachments::new(),
    )
    .await;
    let rejected_b = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": baka_b,
            "expectedRevision": baka_b_obs["session"]["revision"],
            "action": "archive",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(rejected_b["kind"], "rejected", "{rejected_b}");
    assert_eq!(rejected_b["reason"], "busy", "{rejected_b}");

    for id in [&baka_b, &worker_b_idle, &worker_b_busy] {
        let obs = call(
            &client,
            "agent",
            "sessionRead",
            json!({ "sessionId": id }),
            Attachments::new(),
        )
        .await;
        assert_eq!(
            obs["session"]["archived"], false,
            "rejected archive must leave {id} unarchived: {obs}"
        );
    }

    // Answer the busy worker, then archive Baka B cleanly.
    let answered = call(
        &client,
        "agent",
        "respond",
        json!({
            "sessionId": worker_b_busy,
            "requestId": request_id,
            "answer": { "kind": "question", "answers": ["Yes"] },
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(answered["kind"], "recorded", "{answered}");
    wait_completed(&client, &worker_b_busy, &busy_sent["messageId"]).await;

    // Wait briefly for Baka B's wake pass (if any) to settle before archiving Baka B.
    let mut archived_b = json!(null);
    for _ in 0..100 {
        let obs = call(
            &client,
            "agent",
            "sessionRead",
            json!({ "sessionId": baka_b }),
            Attachments::new(),
        )
        .await;
        let attempt = call(
            &client,
            "agent",
            "changeSession",
            json!({
                "sessionId": baka_b,
                "expectedRevision": obs["session"]["revision"],
                "action": "archive",
            }),
            Attachments::new(),
        )
        .await;
        if attempt["kind"] == "changed" {
            archived_b = attempt;
            break;
        }
        assert_eq!(attempt["reason"], "busy", "{attempt}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(archived_b["kind"], "changed", "{archived_b}");
    for id in [&baka_b, &worker_b_idle, &worker_b_busy] {
        let obs = call(
            &client,
            "agent",
            "observe",
            json!({ "sessionId": id }),
            Attachments::new(),
        )
        .await;
        assert_eq!(obs["session"]["archived"], true, "{obs}");
        if id == &worker_b_busy {
            assert_eq!(obs["session"]["hasUnread"], false, "{obs}");
        }
    }

    let plain_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": plain_parent }),
        Attachments::new(),
    )
    .await;
    let archived_plain = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": plain_parent,
            "expectedRevision": plain_obs["session"]["revision"],
            "action": "archive",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(archived_plain["kind"], "changed", "{archived_plain}");
    let plain_child_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": plain_child }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        plain_child_obs["session"]["archived"], false,
        "archiving an ordinary non-Baka session must not cascade-archive its child: {plain_child_obs}"
    );

    // Restoring a replaced former Baka turns it into an ordinary session: archiving it later
    // must not cascade-archive children created after restore.
    let baka_a_archived_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": baka_a }),
        Attachments::new(),
    )
    .await;
    let restored_a = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": baka_a,
            "expectedRevision": baka_a_archived_obs["session"]["revision"],
            "action": "restore",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(restored_a["kind"], "changed", "{restored_a}");
    let restored_child = spawn_under(baka_a.clone(), "restored-former-baka-child").await;
    for (id, ownership) in [(&worker_a1, json!(false)), (&restored_child, Value::Null)] {
        let obs = call(
            &client,
            "agent",
            "observe",
            json!({"sessionId": id}),
            Attachments::new(),
        )
        .await;
        assert_eq!(obs["session"]["parentSessionId"], baka_a);
        assert_eq!(obs["session"]["bakaChat"], ownership, "{id}");
    }
    let baka_a_restored_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": baka_a }),
        Attachments::new(),
    )
    .await;
    let rearchived_a = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": baka_a,
            "expectedRevision": baka_a_restored_obs["session"]["revision"],
            "action": "archive",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(rearchived_a["kind"], "changed", "{rearchived_a}");
    let restored_child_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": restored_child }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        restored_child_obs["session"]["archived"], false,
        "re-archiving a restored former Baka must not cascade-archive its children: {restored_child_obs}"
    );

    let roots = call(
        &client,
        "agent",
        "list",
        json!({"kind":"agent","filter":"all","rootsOnly":true,"position":{"kind":"start"}}),
        Attachments::new(),
    )
    .await;
    assert!(
        roots["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == restored_child && s.get("bakaChat").is_none()),
        "{restored_child}"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migration_v87_archives_quiescent_former_baka_descendants_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let root = Arc::new(
        maka_event_log::root::RootOwner::create(
            &dir.path().join("state"),
            &maka_event_log::root::RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let db_path = root
        .canonical_path()
        .join(maka_event_log::root::ROOT_DATABASE);
    let mut pre_v87: Vec<maka_event_log::migration::Migration> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS.iter())
        .filter(|m| m.version < 87)
        .cloned()
        .collect();
    pre_v87.sort_by_key(|m| m.version);
    let mut all_migrations: Vec<maka_event_log::migration::Migration> =
        maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS.iter())
            .cloned()
            .collect();
    all_migrations.sort_by_key(|m| m.version);

    let store = maka_event_log::RootStore::open(root.clone(), &pre_v87)
        .await
        .unwrap();

    let prefix = "ma_test_";
    let baka_archived = format!("{prefix}baka_archived");
    let child_idle = format!("{prefix}child_idle");
    let child_already_archived = format!("{prefix}child_archived");
    let grandchild_idle = format!("{prefix}grandchild_idle");
    let child_busy = format!("{prefix}child_busy");
    let child_legacy_pub_unsettled = format!("{prefix}child_legacy_pub_unsettled");
    let child_legacy_pub_settled = format!("{prefix}child_legacy_pub_settled");
    let baka_legacy = format!("{prefix}baka_legacy");
    let legacy_child = format!("{prefix}legacy_child");
    let baka_active = format!("{prefix}baka_active");
    let active_child = format!("{prefix}active_child");
    let plain_archived = format!("{prefix}plain_archived");
    let plain_child = format!("{prefix}plain_child");

    for (id, parent, archived) in [
        (&baka_archived, None, true),
        (&child_idle, Some(baka_archived.as_str()), false),
        (&child_already_archived, Some(baka_archived.as_str()), true),
        (
            &grandchild_idle,
            Some(child_already_archived.as_str()),
            false,
        ),
        (&child_busy, Some(baka_archived.as_str()), false),
        (
            &child_legacy_pub_unsettled,
            Some(baka_archived.as_str()),
            false,
        ),
        (
            &child_legacy_pub_settled,
            Some(baka_archived.as_str()),
            false,
        ),
        (&baka_legacy, None, true),
        (&legacy_child, Some(baka_legacy.as_str()), false),
        (&baka_active, None, false),
        (&active_child, Some(baka_active.as_str()), false),
        (&plain_archived, None, true),
        (&plain_child, Some(plain_archived.as_str()), false),
    ] {
        let config = match parent {
            Some(p) => json!({ "title": id, "parentSessionId": p }),
            None => json!({ "title": id }),
        };
        store.create_session(id, id, &config, 1000).await.unwrap();
        if archived {
            store
                .set_session_archived::<Value>(id, true, 1001)
                .await
                .unwrap();
        }
    }
    store.close().await.unwrap();

    let catalog_rev_before: i64;
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        maka_event_log::content::register_sql_functions(&conn).unwrap();
        conn.execute(
            "INSERT INTO plugin_data (package_id, scope_id, key, revision, value_json)
             VALUES ('maka.bot', 'profile', ?1, 1, '{}')",
            [format!("{prefix}former/{baka_archived}")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO plugin_data (package_id, scope_id, key, revision, value_json)
             VALUES ('maka.bot', 'profile', ?1, 1, ?2)",
            [
                format!("{prefix}outbox/{baka_legacy}/head"),
                json!({ "through": 1 }).to_string(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO plugin_data (package_id, scope_id, key, revision, value_json)
             VALUES ('maka.bot', 'profile', ?1, 1, ?2)",
            [
                format!("{prefix}bot"),
                json!({ "sessionId": baka_active }).to_string(),
            ],
        )
        .unwrap();

        let owner_json = json!({
            "deployment": "00000000-0000-0000-0000-000000000001",
            "namespace": ["agent"],
        })
        .to_string();
        conn.execute(
            "INSERT INTO agent_queue_items (session, request, message, owner, position, lane, target_run, state, accepted_run, shared, entry_json)
             VALUES (?1, 'req-busy', 'msg-busy', ?2, 1, 'queue', NULL, 'pending', NULL, 0, '{}')",
            [&child_busy, &owner_json],
        )
        .unwrap();

        // Seed schema_version=1 terminal runs with unsettled vs settled external publications
        // to prove v87 avoids live sql::load, skips unsettled rows, and archives settled ones.
        let spec_cid =
            maka_event_log::content::put(&conn, "sha256:v87-legacy-spec", b"{}").unwrap();
        for (run_id, session_id, fact_id, pub_id, task_id, body) in [
            (
                "run-v1-pub-unsettled",
                &child_legacy_pub_unsettled,
                "fact-v1-pub-unsettled",
                "pub-unsettled",
                "task-unsettled",
                json!({ "itemCount": 1, "admitted": 1, "settled": 0, "abandoned": false }),
            ),
            (
                "run-v1-pub-settled",
                &child_legacy_pub_settled,
                "fact-v1-pub-settled",
                "pub-settled",
                "task-settled",
                json!({ "itemCount": 1, "admitted": 1, "settled": 1, "abandoned": false }),
            ),
        ] {
            conn.execute(
                "INSERT INTO agent_run_specs (run, schema_version, owner, session, spec_content_id)
                 VALUES (?1, 1, ?2, ?3, ?4)",
                rusqlite::params![run_id, &owner_json, session_id, spec_cid],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO agent_runs (run, schema_version, owner, session, admission_sequence, local, revision, control_version, stopped, terminal, tokens, retries, cancelled_by_risk, replans)
                 VALUES (?1, 1, ?2, ?3, 1, 1, 1, 0, 0, ?4, 0, 0, 0, '[]')",
                rusqlite::params![run_id, &owner_json, session_id, json!("completed").to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO agent_facts (id, run, revision, schema_version, at, body_content_id)
                 VALUES (?1, ?2, 1, 1, 1000, ?3)",
                rusqlite::params![fact_id, run_id, spec_cid],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO agent_external_publications (run, publication, task, revision, body)
                 VALUES (?1, ?2, ?3, 1, ?4)",
                rusqlite::params![run_id, pub_id, task_id, body.to_string()],
            )
            .unwrap();
        }

        catalog_rev_before = conn
            .query_row(
                "SELECT revision FROM session_catalog_revision WHERE singleton = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
    }

    let upgraded = maka_event_log::RootStore::open(root.clone(), &all_migrations)
        .await
        .unwrap();
    upgraded.close().await.unwrap();

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let state_of = |id: &str| -> (i64, i64) {
        conn.query_row(
            "SELECT archived, revision FROM session_control WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };

    assert_eq!(state_of(&child_idle), (1, 2));
    assert_eq!(state_of(&grandchild_idle), (1, 2));
    assert_eq!(state_of(&legacy_child), (1, 2));
    assert_eq!(state_of(&child_busy), (0, 1));
    assert_eq!(state_of(&child_legacy_pub_unsettled), (0, 1));
    assert_eq!(state_of(&child_legacy_pub_settled), (1, 2));
    assert_eq!(state_of(&active_child), (0, 1));
    assert_eq!(state_of(&plain_child), (0, 1));

    let backfilled_former: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM plugin_data WHERE package_id='maka.baka' AND scope_id='profile' AND key=?1)",
            [format!("{prefix}former/{baka_legacy}")],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        backfilled_former,
        "v87 must backfill former/ marker for legacy outbox-only Baka"
    );

    let catalog_rev_after: i64 = conn
        .query_row(
            "SELECT revision FROM session_catalog_revision WHERE singleton = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(catalog_rev_after, catalog_rev_before + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_reset_cascades_side_questions_and_preserves_standalone_forks() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let side_request_seen = Arc::new(Mutex::new(None::<(String, bool, bool, bool)>));
    let side_request_seen_mock = side_request_seen.clone();
    let mock_nonce = nonce.clone();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let last_user = request
                .messages
                .iter()
                .rev()
                .find(|m| m.role == NormalizedRole::User)
                .map(|m| m.text.clone())
                .unwrap_or_default();

            if last_user.contains(&format!("baka-turn-{mock_nonce}")) {
                let sent_user = request.messages.iter().any(|m| {
                    m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some("send-1")
                });
                let slept = request.messages.iter().any(|m| {
                    m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some("sleep-1")
                });
                if !sent_user {
                    return TurnPlan::new()
                        .with_response_id("baka-send")
                        .push_tool_call(
                            "send-1",
                            "SendUser",
                            json!({
                                "messageId": format!("msg-{mock_nonce}"),
                                "messages": [{ "text": format!("BAKA_SEND_USER_PAYLOAD_{mock_nonce}") }]
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                if !slept {
                    return TurnPlan::new()
                        .with_response_id("baka-sleep")
                        .push_tool_call("sleep-1", "sleep", json!({}))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("baka-done")
                    .push_tool_call("baka-done-sleep", "sleep", json!({}))
                    .with_usage(Usage::new(5, 2))
                    .finish(FinishReason::ToolCalls);
            }

            if last_user.contains(&format!("side-question-{mock_nonce}"))
                || last_user.contains(&format!("nested-fork-{mock_nonce}"))
                || last_user.contains(&format!("restored-baka-{mock_nonce}"))
            {
                let system_text = request
                    .messages
                    .iter()
                    .filter(|m| m.role == NormalizedRole::System)
                    .map(|m| m.text.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                let has_baka_tool = request
                    .tools
                    .iter()
                    .any(|t| t.name == "SendUser" || t.name == "sleep");
                let raw = serde_json::to_string(&request.messages).unwrap_or_default();
                let has_inherited_payload =
                    raw.contains(&format!("BAKA_SEND_USER_PAYLOAD_{mock_nonce}"));
                let has_ordinary_note = system_text.contains("do not call SendUser or sleep");
                *side_request_seen_mock.lock().unwrap() =
                    Some((system_text, has_baka_tool, has_inherited_payload, has_ordinary_note));
                return TurnPlan::new()
                    .with_response_id("side-answer")
                    .push_text("Plain side answer without SendUser")
                    .with_usage(Usage::new(12, 6))
                    .finish(FinishReason::Stop);
            }

            if last_user.contains(&format!("block-side-{mock_nonce}")) {
                let asked = request.messages.iter().any(|m| {
                    m.role == NormalizedRole::Tool
                        && m.tool_call_id.as_deref() == Some("ask-side-busy")
                });
                if !asked {
                    if !request.tools.iter().any(|t| t.name == "AskUserQuestion") {
                        return TurnPlan::new()
                            .with_response_id("side-busy-search")
                            .push_tool_call(
                                "side-busy-search-call",
                                "tool_search",
                                json!({ "query": "AskUserQuestion", "limit": 5 }),
                            )
                            .with_usage(Usage::new(10, 5))
                            .finish(FinishReason::ToolCalls);
                    }
                    return TurnPlan::new()
                        .with_response_id("side-busy-ask")
                        .push_tool_call(
                            "ask-side-busy",
                            "AskUserQuestion",
                            json!({
                                "questions": [{
                                    "question": "Hold side question open?",
                                    "options": [{ "label": "Yes" }, { "label": "No" }],
                                }]
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("side-busy-done")
                    .push_text("side-unblocked")
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::Stop);
            }

            TurnPlan::new()
                .with_response_id("idle")
                .push_text("ok")
                .with_usage(Usage::new(5, 2))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1",
        "thinkingLevel": null,
    });

    let open = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka Side Archive" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(open["kind"], "opened", "{open}");
    let baka = open["sessionId"].as_str().unwrap().to_owned();

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-turn-{nonce}"),
            "delivery": "queue",
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent["kind"], "queued", "{sent}");
    wait_completed(&client, &baka, &sent["messageId"]).await;

    let history = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka,
            "through": null,
            "position": { "kind": "tail" },
            "includeThinking": false,
            "view": "conversation",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(history["kind"], "ready", "{history}");
    let position = history["chunks"]
        .as_array()
        .and_then(|chunks| chunks.last())
        .map(|chunk| chunk["position"].clone())
        .expect("baka turn must have a history row position");

    let baka_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": baka }),
        Attachments::new(),
    )
    .await;
    let baka_rev = baka_obs["session"]["revision"].clone();

    // 1. Fork a tucked side question (side: true) from MakaBaka.
    let forked_side = call(
        &client,
        "agent",
        "fork",
        json!({
            "sessionId": baka,
            "expectedRevision": baka_rev,
            "position": { "kind": "through_source_turn", "position": position },
            "title": "Baka side question",
            "labels": [],
            "side": true,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(forked_side["kind"], "forked", "{forked_side}");
    assert_eq!(
        forked_side["session"]["backend"], backend,
        "forking a Baka with backend=None must inherit remembered_backend: {forked_side}"
    );
    let side_id = forked_side["session"]["id"].as_str().unwrap().to_owned();

    // 2. Fork a standalone conversation (side: false) from MakaBaka.
    let forked_plain = call(
        &client,
        "agent",
        "fork",
        json!({
            "sessionId": baka,
            "expectedRevision": baka_rev,
            "position": { "kind": "through_source_turn", "position": position },
            "title": "Baka standalone fork",
            "labels": [],
            "side": false,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(forked_plain["kind"], "forked", "{forked_plain}");
    assert_eq!(
        forked_plain["session"]["backend"], backend,
        "{forked_plain}"
    );
    let plain_fork_id = forked_plain["session"]["id"].as_str().unwrap().to_owned();

    // 3. Send a question in the side question WITHOUT passing an explicit backend, proving
    //    remembered_backend inheritance works end-to-end alongside inherited SendUser history.
    let side_sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": side_id,
            "message": format!("side-question-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(side_sent["kind"], "queued", "{side_sent}");
    wait_completed(&client, &side_id, &side_sent["messageId"]).await;

    let (sys, has_baka_tool, has_inherited_payload, has_ordinary_note) = side_request_seen
        .lock()
        .unwrap()
        .clone()
        .expect("side question must invoke model");
    assert!(
        !has_baka_tool,
        "side question forked from Baka must not expose SendUser or sleep tools"
    );
    assert!(
        has_inherited_payload,
        "side question must inherit Baka SendUser conversation history"
    );
    assert!(
        has_ordinary_note,
        "side question forked from Baka must include direct-reply note; got system: {sys}"
    );

    // 4. Busy side question must atomically block Baka reset archive.
    let busy_sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": side_id,
            "message": format!("block-side-{nonce}"),
            "delivery": "queue",
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(busy_sent["kind"], "queued", "{busy_sent}");

    let mut pending_request_id = None;
    for _ in 0..200 {
        let pending = call(
            &client,
            "agent",
            "pendingInteractions",
            json!({ "sessionId": side_id }),
            Attachments::new(),
        )
        .await;
        if let Some(req) = pending["entries"]
            .as_array()
            .and_then(|entries| entries.first())
            .and_then(|entry| entry["requestId"].as_str())
        {
            pending_request_id = Some(req.to_owned());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let request_id = pending_request_id.expect("busy side question must reach AskUserQuestion");

    let rejected = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": baka,
            "expectedRevision": baka_rev,
            "action": "archive",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(rejected["kind"], "rejected", "{rejected}");
    assert_eq!(rejected["reason"], "busy", "{rejected}");

    // Unblock side question and let it complete.
    let answered = call(
        &client,
        "agent",
        "respond",
        json!({
            "sessionId": side_id,
            "requestId": request_id,
            "answer": { "kind": "question", "answers": ["Yes"] },
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(answered["kind"], "recorded", "{answered}");
    wait_completed(&client, &side_id, &busy_sent["messageId"]).await;

    // 5. Archiving the Baka now cascades to the side question, while leaving the standalone fork unarchived.
    let archived = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": baka,
            "expectedRevision": baka_rev,
            "action": "archive",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(archived["kind"], "changed", "{archived}");

    let side_after = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": side_id }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        side_after["session"]["archived"], true,
        "Baka reset must cascade-archive Lineage::Branch side questions: {side_after}"
    );

    let plain_after = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": plain_fork_id }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        plain_after["session"]["archived"], false,
        "Baka reset must not archive non-side standalone forks: {plain_after}"
    );

    // 6. Nested fork (Baka -> standalone fork -> fork2) still walks lineage to Baka history
    //    and receives direct-reply guidance without exposing Baka-only tools.
    let plain_history = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": plain_fork_id,
            "through": null,
            "position": { "kind": "tail" },
            "includeThinking": false,
            "view": "conversation",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(plain_history["kind"], "ready", "{plain_history}");
    let plain_pos = plain_history["chunks"]
        .as_array()
        .and_then(|chunks| chunks.last())
        .map(|chunk| chunk["position"].clone())
        .expect("standalone fork must carry snapshot history row");
    let nested_fork = call(
        &client,
        "agent",
        "fork",
        json!({
            "sessionId": plain_fork_id,
            "expectedRevision": plain_after["session"]["revision"],
            "position": { "kind": "through_source_turn", "position": plain_pos },
            "title": "Nested fork of Baka fork",
            "labels": [],
            "side": false,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(nested_fork["kind"], "forked", "{nested_fork}");
    let nested_id = nested_fork["session"]["id"].as_str().unwrap().to_owned();

    *side_request_seen.lock().unwrap() = None;
    let nested_sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": nested_id,
            "message": format!("nested-fork-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(nested_sent["kind"], "queued", "{nested_sent}");
    wait_completed(&client, &nested_id, &nested_sent["messageId"]).await;
    let (nested_sys, nested_has_baka_tool, nested_has_payload, nested_has_note) = side_request_seen
        .lock()
        .unwrap()
        .clone()
        .expect("nested fork must invoke model");
    assert!(
        !nested_has_baka_tool,
        "nested fork must not expose SendUser/sleep"
    );
    assert!(
        nested_has_payload,
        "nested fork must retain inherited Baka SendUser payload"
    );
    assert!(
        nested_has_note,
        "nested fork must inherit direct-reply note via bounded ancestor walk; got: {nested_sys}"
    );

    // 7. Open a fresh Baka B, then restore the archived former Baka A as an ordinary conversation:
    //    it is no longer the active Baka, yet its own history used SendUser/sleep so it must
    //    likewise receive direct-reply guidance and hide Baka-only tools.
    let open_b = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka B Replacement" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(open_b["kind"], "opened", "{open_b}");
    assert_ne!(open_b["sessionId"].as_str().unwrap(), baka);

    let baka_archived_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": baka }),
        Attachments::new(),
    )
    .await;
    let restored = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": baka,
            "expectedRevision": baka_archived_obs["session"]["revision"],
            "action": "restore",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(restored["kind"], "changed", "{restored}");

    *side_request_seen.lock().unwrap() = None;
    let restored_sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("restored-baka-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(restored_sent["kind"], "queued", "{restored_sent}");
    wait_completed(&client, &baka, &restored_sent["messageId"]).await;
    let (restored_sys, restored_has_baka_tool, restored_has_payload, restored_has_note) =
        side_request_seen
            .lock()
            .unwrap()
            .clone()
            .expect("restored former Baka must invoke model");
    assert!(
        !restored_has_baka_tool,
        "restored former Baka must not expose SendUser/sleep"
    );
    assert!(
        restored_has_payload,
        "restored former Baka must retain its prior SendUser history"
    );
    assert!(
        restored_has_note,
        "restored former Baka must receive direct-reply guidance; got: {restored_sys}"
    );
}

struct BytesAttachment {
    bytes: Vec<u8>,
}
impl maka_capabilities::call::ReadResource for BytesAttachment {
    fn resource_type(&self) -> ResourceType {
        maka_plugin_core::contract::binary_resource_type()
    }
    fn bytes(&self) -> usize {
        self.bytes.len()
    }
    fn metadata(&self) -> Value {
        json!({})
    }
    fn read(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        self.bytes
            .get(range)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "invalid attachment range".into())
    }
}

const PNG_1X1_BYTES: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N',
    b'D', 0xAE, 0x42, 0x60, 0x82,
];

fn tiny_wav_bytes() -> Vec<u8> {
    let sample_rate: u32 = 8000;
    let num_samples: u32 = 80;
    let data_bytes: u32 = num_samples * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + data_bytes as usize, 0);
    out
}

pub(super) async fn upload_bytes(
    client: &Client,
    session: &str,
    name: &str,
    bytes: Vec<u8>,
) -> String {
    let digest = maka_agent_facts::artifact::content_digest(&bytes);
    let len = bytes.len();
    let payload: Arc<dyn maka_capabilities::call::ReadResource> =
        Arc::new(BytesAttachment { bytes });
    let upload = call(
        client,
        "agent",
        "uploadAttachment",
        json!({
            "sessionId": session,
            "name": name,
            "bytes": len,
            "digest": digest,
        }),
        [("file".into(), payload)].into(),
    )
    .await;
    assert_eq!(upload["kind"], "uploaded", "{upload}");
    upload["attachment"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_multimodal_ax_foundation_end_to_end() {
    let nonce = format!("baka-mm-ax-{}", std::process::id());
    let shared_worker: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let shared_baka_att: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let shared_worker_audio_uri: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    type ObservedTools = Arc<Mutex<Option<Vec<(String, String)>>>>;
    let observed_baka_tools: ObservedTools = Arc::new(Mutex::new(None));
    let observed_local_read_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_local_video_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_wake_artifacts: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_cross_read_ok: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    let observed_audio_read_ok: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));

    let sw = shared_worker.clone();
    let sba = shared_baka_att.clone();
    let swau = shared_worker_audio_uri.clone();
    let obt = observed_baka_tools.clone();
    let olre = observed_local_read_err.clone();
    let olve = observed_local_video_err.clone();
    let owa = observed_wake_artifacts.clone();
    let ocro = observed_cross_read_ok.clone();
    let oaro = observed_audio_read_ok.clone();
    let nonce_h = nonce.clone();

    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let user_text = message_text(request);
            let tool_outputs: Vec<(&str, &str)> = request
                .messages
                .iter()
                .filter(|m| m.role == NormalizedRole::Tool)
                .map(|m| (m.tool_call_id.as_deref().unwrap_or(""), m.text.as_str()))
                .collect();

            // Worker turn: read local workspace PNG to produce a Run tool artifact, then finish.
            if user_text.contains(&format!("worker-inspect-{nonce_h}")) {
                if tool_outputs.is_empty() {
                    return TurnPlan::new()
                        .push_tool_call("w-read", "Read", json!({ "path": "worker-chart.png" }))
                        .finish(FinishReason::ToolCalls)
                        .with_usage(Usage::new(10, 5));
                }
                return TurnPlan::text("Worker produced chart artifact.")
                    .finish(FinishReason::Stop)
                    .with_usage(Usage::new(10, 5));
            }

            // Baka second turn: verify cross-session audio Read.
            if user_text.contains(&format!("baka-read-audio-{nonce_h}")) {
                let audio_uri = swau
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("worker audio URI must be populated");
                if !tool_outputs.iter().any(|(id, _)| *id == "b-read-audio") {
                    return TurnPlan::new()
                        .push_tool_call("b-read-audio", "Read", json!({ "path": audio_uri }))
                        .finish(FinishReason::ToolCalls)
                        .with_usage(Usage::new(10, 5));
                }
                if let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "b-read-audio")
                    && !body.contains("Cross-session audio")
                    && !body.contains("failed")
                {
                    *oaro.lock().unwrap() = true;
                }
                if !tool_outputs.iter().any(|(id, _)| *id == "b-sleep-audio") {
                    return TurnPlan::new()
                        .push_tool_call("b-sleep-audio", "sleep", json!({}))
                        .finish(FinishReason::ToolCalls)
                        .with_usage(Usage::new(10, 5));
                }
                return TurnPlan::new().finish(FinishReason::Stop);
            }

            // Baka wake turn from worker completion: verify <worker_artifacts>, then Read cross-session worker image!
            if user_text.contains("<worker_artifacts>") {
                *owa.lock().unwrap() = Some(user_text.clone());
                let uri = user_text
                    .split_whitespace()
                    .find(|tok| tok.starts_with("maka://session/") && tok.contains("/attachments/"))
                    .map(|tok| tok.trim_end_matches([')', ',', '.', '<']))
                    .expect("worker_artifacts must contain canonical maka:// URI")
                    .to_owned();
                if !tool_outputs.iter().any(|(id, _)| *id == "b-read-chart") {
                    return TurnPlan::new()
                        .push_tool_call("b-read-chart", "Read", json!({ "path": uri }))
                        .finish(FinishReason::ToolCalls)
                        .with_usage(Usage::new(10, 5));
                }
                if let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "b-read-chart")
                    && !body.contains("failed")
                    && !body.contains("error")
                {
                    *ocro.lock().unwrap() = true;
                }
                if !tool_outputs.iter().any(|(id, _)| *id == "b-send-wake") {
                    return TurnPlan::new()
                        .push_tool_call(
                            "b-send-wake",
                            "SendUser",
                            json!({
                                "messageId": format!("wake-{nonce_h}"),
                                "messages": [{ "text": "Verified worker chart." }]
                            }),
                        )
                        .finish(FinishReason::ToolCalls)
                        .with_usage(Usage::new(10, 5));
                }
                return TurnPlan::new()
                    .push_tool_call("b-sleep-wake", "sleep", json!({}))
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }

            if tool_outputs.is_empty() {
                assert!(!request.tools.iter().any(|tool| tool.name == "VideoView"));
                let search = request.raw_body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|tool| tool["function"]["name"] == "tool_search")
                    .expect("Baka first request must expose tool_search");
                let description = search["function"]["description"].as_str().unwrap();
                let (_, inventory) = description.split_once("Inventory: ").unwrap();
                let (inventory, _) = inventory.split_once(". Connected").unwrap();
                assert!(inventory.split(", ").any(|name| name == "VideoView"));
                return TurnPlan::new()
                    .push_tool_call(
                        "b-search",
                        "tool_search",
                        json!({ "query": "SessionCreate SessionSend Read VideoView", "limit": 5 }),
                    )
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }
            if obt.lock().unwrap().is_none() {
                let (_, body) = tool_outputs
                    .iter()
                    .find(|(id, _)| *id == "b-search")
                    .expect("Baka second request must contain the search result");
                let result: Value = serde_json::from_str(body).expect("tool_search JSON");
                assert!(
                    result["activated"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("VideoView")),
                    "{result}"
                );
                let defs: Vec<(String, String)> = request
                    .tools
                    .iter()
                    .map(|t| {
                        let desc = t
                            .parameters
                            .as_ref()
                            .and_then(|p| p.pointer("/properties/path/description"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        (t.name.clone(), desc)
                    })
                    .collect();
                *obt.lock().unwrap() = Some(defs);
            }

            if !tool_outputs.iter().any(|(id, _)| *id == "b-local-read") {
                return TurnPlan::new()
                    .push_tool_call("b-local-read", "Read", json!({ "path": "secret.txt" }))
                    .push_tool_call("b-local-video", "VideoView", json!({ "path": "clip.mp4" }))
                    .push_tool_call("b-create", "SessionCreate", json!({ "title": "mm-worker" }))
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }

            if olre.lock().unwrap().is_none()
                && let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "b-local-read")
            {
                *olre.lock().unwrap() = Some((*body).to_owned());
            }
            if olve.lock().unwrap().is_none()
                && let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "b-local-video")
            {
                *olve.lock().unwrap() = Some((*body).to_owned());
            }

            if sw.lock().unwrap().is_none()
                && let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "b-create")
            {
                let parsed: Value = serde_json::from_str(body).expect("SessionCreate JSON");
                if let Some(id) = session_id(&parsed) {
                    *sw.lock().unwrap() = Some(id);
                }
            }

            if !tool_outputs.iter().any(|(id, _)| *id == "b-dispatch") {
                let worker_id = sw
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("worker created before SessionSend");
                let att_id = sba
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("baka attachment id must exist");
                return TurnPlan::new()
                    .push_tool_call(
                        "b-dispatch",
                        "SessionSend",
                        json!({
                            "sessionId": worker_id,
                            "message": format!("worker-inspect-{nonce_h}"),
                            "attachments": [format!("attachment:{att_id}")],
                            "delivery": "queue",
                        }),
                    )
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }

            if !tool_outputs.iter().any(|(id, _)| *id == "b-sleep-1") {
                return TurnPlan::new()
                    .push_tool_call("b-sleep-1", "sleep", json!({}))
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }
            TurnPlan::new().finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    for dir in [&sandbox.workspace, &sandbox.home] {
        std::fs::write(dir.join("secret.txt"), b"TOP-SECRET-DATA").unwrap();
        std::fs::write(dir.join("worker-chart.png"), PNG_1X1_BYTES).unwrap();
    }

    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1",
        "thinkingLevel": null,
    });

    let open = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka MM AX" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(open["kind"], "opened", "{open}");
    let baka = open["sessionId"].as_str().unwrap().to_owned();

    // Upload a PNG attachment into the Baka session.
    let baka_att_id = upload_bytes(&client, &baka, "user-shot.png", PNG_1X1_BYTES.to_vec()).await;
    *shared_baka_att.lock().unwrap() = Some(baka_att_id.clone());

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-start-{nonce}"),
            "attachments": [baka_att_id],
            "delivery": "queue",
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent["kind"], "queued", "{sent}");
    wait_completed(&client, &baka, &sent["messageId"]).await;

    // 1. Verify Baka tool surface has ResourcesOnly Read & VideoView, and no Write/Edit/Shell.
    let defs = observed_baka_tools
        .lock()
        .unwrap()
        .clone()
        .expect("baka tools observed");
    let read_def = defs
        .iter()
        .find(|(name, _)| name == "Read")
        .expect("Baka must expose Read");
    assert!(
        read_def.1.contains("Maka resource URI only"),
        "Baka Read path schema must advertise ResourcesOnly scope: {}",
        read_def.1
    );
    let vv_def = defs
        .iter()
        .find(|(name, _)| name == "VideoView")
        .expect("Baka must expose VideoView for non-native-video image model");
    assert!(
        vv_def.1.contains("Session video attachment URI only"),
        "Baka VideoView path schema must advertise ResourcesOnly scope: {}",
        vv_def.1
    );
    assert!(
        !defs
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "Write" | "Edit" | "Shell")),
        "Baka must never expose local workspace mutation/shell tools: {defs:?}"
    );

    // 2. Verify Baka local disk Read & VideoView calls were rejected.
    let local_read_err = observed_local_read_err
        .lock()
        .unwrap()
        .clone()
        .expect("local Read result recorded");
    assert!(
        local_read_err.contains("only read Maka resources")
            && !local_read_err.contains("TOP-SECRET-DATA"),
        "Baka Read must block local workspace files: {local_read_err}"
    );
    let local_video_err = observed_local_video_err
        .lock()
        .unwrap()
        .clone()
        .expect("local VideoView result recorded");
    assert!(
        local_video_err.contains("only inspect Maka session video attachments"),
        "Baka VideoView must block local workspace videos: {local_video_err}"
    );

    // 3. Wait for Baka wake turn after worker finishes and delivers <worker_artifacts>.
    for _ in 0..200 {
        if *observed_cross_read_ok.lock().unwrap() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let wake_text = observed_wake_artifacts
        .lock()
        .unwrap()
        .clone()
        .expect("Baka must receive <worker_artifacts> in worker completion notice");
    assert!(
        wake_text.contains("<worker_artifacts>") && wake_text.contains("maka://session/"),
        "completion notice must list canonical worker artifact URIs: {wake_text}"
    );
    assert!(
        *observed_cross_read_ok.lock().unwrap(),
        "Baka must be able to Read worker-produced image attachment across sessions"
    );

    // 4. Verify SessionRead(worker) exposes both forwarded user attachments AND run.artifacts.
    let worker_id = shared_worker.lock().unwrap().clone().expect("worker id");
    let worker_read = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": worker_id }),
        Attachments::new(),
    )
    .await;
    let run_artifacts = worker_read["run"]["artifacts"]
        .as_array()
        .expect("SessionRead(worker) must expose run.artifacts");
    assert!(
        !run_artifacts.is_empty()
            && run_artifacts[0]["resourcePath"]
                .as_str()
                .is_some_and(|p| p.starts_with("maka://session/") && p.contains("/attachments/")),
        "SessionRead(worker).run.artifacts must contain canonical resourcePath: {worker_read}"
    );
    let transcript_items = worker_read["transcript"]["items"]
        .as_array()
        .expect("worker transcript items");
    assert!(
        transcript_items.iter().any(|item| {
            item["role"] == "user"
                && item["attachments"]
                    .as_array()
                    .is_some_and(|atts| atts.iter().any(|a| a["name"] == "user-shot.png"))
        }),
        "SessionRead(worker) must show forwarded user-shot.png on user entry: {worker_read}"
    );

    // 5. Upload a WAV audio clip to the worker and verify Baka can Read it across sessions.
    let wav_id = upload_bytes(&client, &worker_id, "clip.wav", tiny_wav_bytes()).await;
    *shared_worker_audio_uri.lock().unwrap() =
        Some(format!("maka://session/{worker_id}/attachments/{wav_id}"));
    let sent_audio = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-read-audio-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent_audio["kind"], "queued", "{sent_audio}");
    wait_completed(&client, &baka, &sent_audio["messageId"]).await;
    assert!(
        *observed_audio_read_ok.lock().unwrap(),
        "Baka must be able to Read bounded cross-session WAV audio attachment"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_send_user_delivers_projected_worker_attachments_and_attachment_only_messages() {
    let nonce = format!("baka-send-att-{}", std::process::id());
    let shared_worker_uri: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_mismatch_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_dup_ok: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));

    let swu = shared_worker_uri.clone();
    let ome = observed_mismatch_err.clone();
    let odo = observed_dup_ok.clone();
    let nonce_h = nonce.clone();

    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let tool_outputs: Vec<(&str, &str)> = request
                .messages
                .iter()
                .filter(|m| m.role == NormalizedRole::Tool)
                .map(|m| (m.tool_call_id.as_deref().unwrap_or(""), m.text.as_str()))
                .collect();
            let uri = swu
                .lock()
                .unwrap()
                .clone()
                .expect("worker attachment URI must be ready");

            // 1. SendUser with text+attachment AND attachment-only message.
            if !tool_outputs.iter().any(|(id, _)| *id == "su-1") {
                return TurnPlan::new()
                    .push_tool_call(
                        "su-1",
                        "SendUser",
                        json!({
                            "messageId": format!("deliver-{nonce_h}"),
                            "messages": [
                                { "text": "Here is the worker image.", "attachments": [uri] },
                                { "text": "", "attachments": [uri] }
                            ]
                        }),
                    )
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }
            // 2. Idempotent retry with identical messageId and attachments.
            if !tool_outputs.iter().any(|(id, _)| *id == "su-dup") {
                return TurnPlan::new()
                    .push_tool_call(
                        "su-dup",
                        "SendUser",
                        json!({
                            "messageId": format!("deliver-{nonce_h}"),
                            "messages": [
                                { "text": "Here is the worker image.", "attachments": [uri] },
                                { "text": "", "attachments": [uri] }
                            ]
                        }),
                    )
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }
            if let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "su-dup")
                && body.contains("Already sent: 2 message(s)")
            {
                *odo.lock().unwrap() = true;
            }
            // 3. Reuse same messageId with different content (missing attachments) -> must fail.
            if !tool_outputs.iter().any(|(id, _)| *id == "su-mismatch") {
                return TurnPlan::new()
                    .push_tool_call(
                        "su-mismatch",
                        "SendUser",
                        json!({
                            "messageId": format!("deliver-{nonce_h}"),
                            "messages": [
                                { "text": "Here is the worker image." }
                            ]
                        }),
                    )
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }
            if ome.lock().unwrap().is_none()
                && let Some((_, body)) = tool_outputs.iter().find(|(id, _)| *id == "su-mismatch")
            {
                *ome.lock().unwrap() = Some((*body).to_owned());
            }
            if !tool_outputs.iter().any(|(id, _)| *id == "su-sleep") {
                return TurnPlan::new()
                    .push_tool_call("su-sleep", "sleep", json!({}))
                    .finish(FinishReason::ToolCalls)
                    .with_usage(Usage::new(10, 5));
            }
            TurnPlan::new().finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1",
        "thinkingLevel": null,
    });

    let open = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka SendUser Att" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(open["kind"], "opened", "{open}");
    let baka = open["sessionId"].as_str().unwrap().to_owned();

    // Create a separate worker session and upload a PNG into it.
    let worker_created = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Attachment Worker",
            "labels": [],
            "workspace": { "kind": "directory", "path": sandbox.workspace.to_string_lossy() },
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(worker_created["kind"], "created", "{worker_created}");
    let worker_id = worker_created["session"]["id"].as_str().unwrap().to_owned();
    let worker_att_id = upload_bytes(
        &client,
        &worker_id,
        "result-chart.png",
        PNG_1X1_BYTES.to_vec(),
    )
    .await;
    *shared_worker_uri.lock().unwrap() = Some(format!(
        "maka://session/{worker_id}/attachments/{worker_att_id}"
    ));

    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("deliver-{nonce}"),
            "delivery": "queue",
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent["kind"], "queued", "{sent}");
    wait_completed(&client, &baka, &sent["messageId"]).await;

    assert!(
        *observed_dup_ok.lock().unwrap(),
        "retrying SendUser with identical messageId and attachments must return duplicate:true"
    );
    let mismatch = observed_mismatch_err
        .lock()
        .unwrap()
        .clone()
        .expect("mismatched SendUser retry must be recorded");
    assert!(
        mismatch.contains("different content"),
        "retrying SendUser with same messageId and different attachments must be rejected: {mismatch}"
    );

    let outbox = call(
        &client,
        "agent",
        "bakaOutbox",
        json!({ "after": 0, "limit": 10 }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        outbox["through"], 2,
        "must record exactly 2 messages: {outbox}"
    );
    assert_eq!(
        outbox["preview"], "[result-chart.png]",
        "attachment-only tail message must supply a non-empty preview: {outbox}"
    );
    let msgs = outbox["messages"].as_array().expect("messages array");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["text"], "Here is the worker image.");
    assert_eq!(msgs[1]["text"], "");
    let baka_att = &msgs[1]["attachments"][0];
    let baka_att_id = baka_att["id"]
        .as_str()
        .expect("projected Baka attachment id");
    assert_ne!(
        baka_att_id, worker_att_id,
        "SendUser must project a Baka-session-owned CopyArtifact rather than referencing worker id"
    );
    assert_eq!(baka_att["name"], "result-chart.png");
    assert_eq!(baka_att["mimeType"], "image/png");
    assert_eq!(baka_att["kind"], "image");

    // Archive the worker session and confirm the Baka's projected attachment still reads cleanly.
    let worker_obs = call(
        &client,
        "agent",
        "sessionRead",
        json!({ "sessionId": worker_id }),
        Attachments::new(),
    )
    .await;
    let archived = call(
        &client,
        "agent",
        "changeSession",
        json!({
            "sessionId": worker_id,
            "expectedRevision": worker_obs["session"]["revision"],
            "action": "archive",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(archived["kind"], "changed", "{archived}");

    let img_chunk = call(
        &client,
        "agent",
        "attachmentImage",
        json!({
            "sessionId": baka,
            "source": { "kind": "artifact", "id": baka_att_id },
            "offset": 0,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        img_chunk["kind"], "ready",
        "Baka-owned projected attachment must remain readable after worker archive: {img_chunk}"
    );
    assert_eq!(img_chunk["mimeType"], "image/png");
    assert_eq!(img_chunk["totalBytes"], PNG_1X1_BYTES.len());

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_chat_history_skips_room_turns_and_folds_completed_direct_turns() {
    let room_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let room_for_mock = room_slot.clone();

    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let last_user = request
                .messages
                .iter()
                .rev()
                .find(|m| m.role == NormalizedRole::User)
                .map(|m| m.text.as_str())
                .unwrap_or("");
            let has_tool = |id: &str| {
                request.messages.iter().any(|m| {
                    m.role == NormalizedRole::Tool && m.tool_call_id.as_deref() == Some(id)
                })
            };
            if last_user.contains("Room ping to ordinary session") {
                return TurnPlan::new()
                    .with_response_id("ord-room-done")
                    .push_text("Done replying in room.")
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::Stop);
            }
            if last_user.contains("Room ping causing failure") {
                return TurnPlan::http_error(maka_mock_ai::HttpErrorSpec::new(
                    400,
                    "invalid_request_error",
                    "room model failed",
                ));
            }
            if last_user.contains("Direct question 1") {
                if !has_tool("direct1-send") {
                    return TurnPlan::new()
                        .with_response_id("direct1-send")
                        .push_tool_call(
                            "direct1-send",
                            "SendUser",
                            json!({
                                "messageId": "direct-reply-1",
                                "messages": [{ "text": "Answer 1" }]
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                if !has_tool("direct1-sleep") {
                    return TurnPlan::new()
                        .with_response_id("direct1-sleep")
                        .push_tool_call("direct1-sleep", "sleep", json!({}))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("direct1-done")
                    .push_text("done")
                    .with_usage(Usage::new(5, 2))
                    .finish(FinishReason::Stop);
            }
            if last_user.contains("Direct quiet note") {
                if !has_tool("direct2-sleep") {
                    return TurnPlan::new()
                        .with_response_id("direct2-sleep")
                        .push_tool_call("direct2-sleep", "sleep", json!({}))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("direct2-done")
                    .push_text("done")
                    .with_usage(Usage::new(5, 2))
                    .finish(FinishReason::Stop);
            }
            if last_user.contains("Room alert requiring SendUser") {
                if !has_tool("esc-send") {
                    return TurnPlan::new()
                        .with_response_id("esc-send")
                        .push_tool_call(
                            "esc-send",
                            "SendUser",
                            json!({
                                "messageId": "room-escalation",
                                "messages": [{ "text": "Escalated from room" }]
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("esc-done")
                    .push_tool_call("esc-sleep", "sleep", json!({}))
                    .with_usage(Usage::new(5, 2))
                    .finish(FinishReason::ToolCalls);
            }
            if last_user.contains("Direct member question") {
                return TurnPlan::new()
                    .with_response_id("ord-direct")
                    .push_text("Direct member answer")
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::Stop);
            }
            if let Some(index) = [1, 2, 3]
                .into_iter()
                .find(|i| last_user.contains(&format!("Room ping {i}")))
            {
                let room_id = room_for_mock.lock().unwrap().clone().unwrap();
                let call_id = format!("call-room-reply-{index}");
                if !has_tool(&call_id) {
                    return TurnPlan::new()
                        .with_response_id(format!("room-send-{index}"))
                        .push_tool_call(
                            call_id,
                            "SessionSend",
                            json!({"sessionId": room_id, "message": format!("Room reply {index}")}),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id(format!("room-sleep-{index}"))
                    .push_tool_call(format!("room-sleep-{index}"), "sleep", json!({}))
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
            }
            panic!("unexpected request in baka_chat_history test: {last_user}");
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let workspace = sandbox.home.join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1"
    });

    let baka = call(
        &client,
        "agent",
        "openBaka",
        json!({"title": "Baka chat skip room regression"}),
        Attachments::new(),
    )
    .await;
    let baka_id = baka["sessionId"]
        .as_str()
        .expect("Baka sessionId")
        .to_string();
    let selected = call(
        &client,
        "agent",
        "selectBackend",
        json!({"sessionId": baka_id, "backend": backend}),
        Attachments::new(),
    )
    .await;
    assert_eq!(selected["kind"], "committed", "{selected}");

    // Direct turn 1: user message -> SendUser -> sleep.
    let direct1 = call(
        &client,
        "agent",
        "send",
        json!({"sessionId": baka_id, "message": "Direct question 1", "backend": backend}),
        Attachments::new(),
    )
    .await;
    wait_completed(&client, &baka_id, &direct1["messageId"]).await;

    // Direct turn 2: user message -> sleep only (quiet turn).
    let direct2 = call(
        &client,
        "agent",
        "send",
        json!({"sessionId": baka_id, "message": "Direct quiet note", "backend": backend}),
        Attachments::new(),
    )
    .await;
    wait_completed(&client, &baka_id, &direct2["messageId"]).await;

    // Create a Room with Baka as a member and run 3 Room turns at the tail of Baka's log.
    let room = call(
        &client,
        "agent",
        "create",
        json!({
            "kind": "room",
            "title": "Team room",
            "labels": [],
            "workspace": {"kind": "directory", "path": workspace}
        }),
        Attachments::new(),
    )
    .await;
    let room_id = room["session"]["id"].as_str().expect("Room id").to_string();
    *room_slot.lock().unwrap() = Some(room_id.clone());
    let added = call(
        &client,
        "agent",
        "roomManage",
        json!({
            "sessionId": room_id,
            "action": {"kind": "add_members", "memberSessionIds": [baka_id]}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(added["kind"], "members_added", "{added}");

    for index in 1..=3 {
        let posted = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": room_id,
                "message": format!("Room ping {index}"),
                "mentions": [baka_id]
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(posted["deliveries"][0]["kind"], "accepted", "{posted}");
        wait_completed(&client, &baka_id, &posted["deliveries"][0]["messageId"]).await;
    }

    // Opening Baka Chat from tail must skip all 3 Room turns in one page and fold direct turns.
    let page = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka_id,
            "position": {"kind": "tail"},
            "view": "chat",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    let chunks = page["chunks"].as_array().expect("chunks");
    assert_eq!(
        chunks.len(),
        4,
        "expected 2 direct Baka turns (user + folded WorkGroup each), got: {page}"
    );
    assert_eq!(chunks[0]["role"], "user");
    assert_eq!(chunks[0]["text"], "Direct question 1");
    assert_eq!(chunks[1]["work"]["tools"], 2, "{page}");
    assert_eq!(chunks[1]["work"]["slept"], true, "{page}");
    assert_eq!(chunks[2]["role"], "user");
    assert_eq!(chunks[2]["text"], "Direct quiet note");
    assert_eq!(chunks[3]["work"]["tools"], 1, "{page}");
    assert_eq!(chunks[3]["work"]["slept"], true, "{page}");
    assert!(page["before"].is_null(), "before should be null: {page}");
    assert!(
        page["after"].is_null(),
        "after should skip trailing room turns: {page}"
    );

    // Expanding a folded direct turn on demand still returns its work via view=turn.
    let turn_page = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka_id,
            "through": page["through"],
            "position": {"kind": "row", "position": chunks[0]["position"], "field": "body"},
            "view": "turn",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    let turn_chunks = turn_page["chunks"].as_array().expect("turn chunks");
    assert!(
        turn_chunks.iter().any(|chunk| chunk["work"].is_object()),
        "expanded Baka turn should expose folded work group: {turn_page}"
    );

    // Trajectory (view=conversation) still exposes Room rows and raw tool rows.
    let raw = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka_id,
            "position": {"kind": "tail"},
            "view": "conversation",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    assert!(
        raw["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|chunk| chunk["role"] == "tool_call" || chunk["origin"]["kind"] == "room"),
        "conversation view should keep full raw history: {raw}"
    );

    // A Room turn that explicitly invokes SendUser retains its opening user row anchor.
    let escalated = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": room_id,
            "message": "Room alert requiring SendUser",
            "mentions": [baka_id]
        }),
        Attachments::new(),
    )
    .await;
    wait_completed(&client, &baka_id, &escalated["deliveries"][0]["messageId"]).await;

    let after_escalation = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka_id,
            "position": {"kind": "tail"},
            "view": "chat",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    let chunks = after_escalation["chunks"].as_array().expect("chunks");
    assert_eq!(
        chunks.len(),
        5,
        "expected 2 direct turns (4 chunks) + 1 SendUser room WorkGroup: {after_escalation}"
    );
    assert!(
        chunks[4]["origin"].is_null(),
        "completed SendUser room turn should fold away raw room user envelope: {after_escalation}"
    );
    assert!(
        chunks[4]["work"].is_object() || chunks[4]["foldedWork"].is_object(),
        "completed SendUser room turn should retain its folded turn anchor: {after_escalation}"
    );

    // A failed Room-only turn without SendUser must not leak an orphaned failure row into Baka Chat.
    let failed_room = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": room_id,
            "message": "Room ping causing failure",
            "mentions": [baka_id]
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        failed_room["deliveries"][0]["kind"], "accepted",
        "{failed_room}"
    );
    let failed_target = json!({
        "kind": "message",
        "messageId": failed_room["deliveries"][0]["messageId"]
    });
    let mut saw_failed = false;
    for _ in 0..600 {
        let work = call(
            &client,
            "agent",
            "work",
            json!({"sessionId": baka_id, "target": failed_target}),
            Attachments::new(),
        )
        .await;
        if work["kind"] == "delivered" && work["execution"]["state"]["kind"] == "failed" {
            saw_failed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_failed,
        "expected failed Room turn to reach failed terminal state"
    );
    let after_failed_room = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka_id,
            "position": {"kind": "tail"},
            "view": "chat",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    let after_failed_chunks = after_failed_room["chunks"].as_array().expect("chunks");
    assert_eq!(
        after_failed_chunks.len(),
        5,
        "failed Room-only turn must not leak failure rows into Baka Chat: {after_failed_room}"
    );
    assert!(
        !after_failed_chunks
            .iter()
            .any(|chunk| chunk["role"] == "failure"),
        "no orphaned failure chunk should appear in Baka Chat: {after_failed_room}"
    );
    assert!(
        after_failed_room["after"].is_null(),
        "after should skip trailing failed room turn: {after_failed_room}"
    );
    let raw_after_failed = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": baka_id,
            "position": {"kind": "tail"},
            "view": "conversation",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    assert!(
        raw_after_failed["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|chunk| chunk["role"] == "failure"),
        "conversation/Trajectory view should retain failed Room turn: {raw_after_failed}"
    );

    // Every Baka Chat landmark returned by historyLandmarks (excluding Room-only reply landmarks)
    // must resolve cleanly via Position::Row under view="chat".
    let marks = call(
        &client,
        "agent",
        "historyLandmarks",
        json!({
            "sessionId": baka_id,
            "through": after_failed_room["through"]
        }),
        Attachments::new(),
    )
    .await;
    let landmark_items = marks["landmarks"].as_array().expect("landmarks");
    let visible_baka_landmarks: Vec<&Value> = landmark_items
        .iter()
        .filter(|mark| mark["roomReply"].is_null())
        .collect();
    assert_eq!(
        visible_baka_landmarks.len(),
        3,
        "expected 2 direct turns + 1 SendUser room turn in visible Baka landmarks: {marks}"
    );
    for mark in visible_baka_landmarks {
        let jumped = call(
            &client,
            "agent",
            "history",
            json!({
                "sessionId": baka_id,
                "through": marks["through"],
                "position": {
                    "kind": "row",
                    "position": mark["position"],
                    "field": "body"
                },
                "view": "chat",
                "includeThinking": true
            }),
            Attachments::new(),
        )
        .await;
        assert!(
            jumped["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|chunk| chunk["turnId"] == mark["turnId"]),
            "landmark {mark} must resolve cleanly in Baka view=chat: {jumped}"
        );
    }

    // Ordinary member sessions @mentioned in a Room also skip Room-only turns in Chat view
    // while keeping them inspectable in Conversation/Trajectory view.
    let ordinary = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Ordinary room member",
            "automaticTitle": false,
            "labels": [],
            "workspace": {"kind": "directory", "path": workspace},
            "backend": backend
        }),
        Attachments::new(),
    )
    .await;
    let member_id = ordinary["session"]["id"]
        .as_str()
        .expect("ordinary member id")
        .to_string();
    let member_selected = call(
        &client,
        "agent",
        "selectBackend",
        json!({"sessionId": member_id, "backend": backend}),
        Attachments::new(),
    )
    .await;
    assert_eq!(member_selected["kind"], "committed", "{member_selected}");
    let direct_member = call(
        &client,
        "agent",
        "send",
        json!({"sessionId": member_id, "message": "Direct member question", "backend": backend}),
        Attachments::new(),
    )
    .await;
    wait_completed(&client, &member_id, &direct_member["messageId"]).await;

    let added_member = call(
        &client,
        "agent",
        "roomManage",
        json!({
            "sessionId": room_id,
            "action": {"kind": "add_members", "memberSessionIds": [member_id]}
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(added_member["kind"], "members_added", "{added_member}");
    let member_room_post = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": room_id,
            "message": "Room ping to ordinary session",
            "mentions": [member_id]
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(
        member_room_post["deliveries"][0]["kind"], "accepted",
        "{member_room_post}"
    );
    wait_completed(
        &client,
        &member_id,
        &member_room_post["deliveries"][0]["messageId"],
    )
    .await;

    let member_chat = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": member_id,
            "position": {"kind": "tail"},
            "view": "chat",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    let member_chunks = member_chat["chunks"]
        .as_array()
        .expect("member chat chunks");
    assert_eq!(
        member_chunks.len(),
        2,
        "ordinary Chat should skip trailing Room-only turn: {member_chat}"
    );
    assert_eq!(member_chunks[0]["role"], "user");
    assert_eq!(member_chunks[0]["text"], "Direct member question");
    assert_eq!(member_chunks[1]["role"], "assistant");
    assert_eq!(member_chunks[1]["text"], "Direct member answer");
    assert!(
        member_chat["before"].is_null(),
        "before should be null: {member_chat}"
    );
    assert!(
        member_chat["after"].is_null(),
        "after should skip trailing room turn: {member_chat}"
    );

    let member_raw = call(
        &client,
        "agent",
        "history",
        json!({
            "sessionId": member_id,
            "position": {"kind": "tail"},
            "view": "conversation",
            "includeThinking": true
        }),
        Attachments::new(),
    )
    .await;
    assert!(
        member_raw["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|chunk| chunk["origin"]["kind"] == "room"),
        "ordinary Trajectory view should retain Room turns: {member_raw}"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_sleep_with_reply_publishes_the_final_reply_in_one_model_step() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let model_calls = Arc::new(AtomicUsize::new(0));
    let model_calls_mock = model_calls.clone();
    let nonce_mock = nonce.clone();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let text = message_text(request);
            if text.contains(&format!("sleep-reply-{nonce_mock}"))
                && request.tools.iter().any(|tool| tool.name == "sleep")
            {
                model_calls_mock.fetch_add(1, Ordering::SeqCst);
                let sleep = request
                    .tools
                    .iter()
                    .find(|tool| tool.name == "sleep")
                    .expect("Baka request must expose sleep");
                assert!(
                    sleep
                        .parameters
                        .as_ref()
                        .is_some_and(|parameters| parameters
                            .pointer("/properties/reply")
                            .is_some()),
                    "sleep schema must expose reply: {:?}",
                    sleep.parameters
                );
                let system = request
                    .messages
                    .iter()
                    .filter(|message| message.role == NormalizedRole::System)
                    .map(|message| message.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(
                    system.contains("sleep") && system.contains("reply"),
                    "Baka instructions must describe the sleep reply option: {system}"
                );
                return TurnPlan::new()
                    .with_response_id("baka-sleep-reply")
                    .push_tool_call(
                        format!("sleep-reply-{nonce_mock}"),
                        "sleep",
                        json!({
                            "reply": {
                                "messageId": format!("final-{nonce_mock}"),
                                "messages": [{ "text": format!("Final reply {nonce_mock}") }]
                            }
                        }),
                    )
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
            }
            TurnPlan::new()
                .with_response_id("auxiliary")
                .push_text("auxiliary complete")
                .with_usage(Usage::new(10, 5))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1",
        "thinkingLevel": null,
    });
    let opened = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka sleep reply" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();
    let sent = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("sleep-reply-{nonce}"),
            "delivery": "queue",
            "backend": backend,
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(sent["kind"], "queued", "{sent}");
    wait_completed(&client, &baka, &sent["messageId"]).await;

    assert_eq!(
        model_calls.load(Ordering::SeqCst),
        1,
        "sleep with reply must finish the turn without another model request"
    );
    let outbox = call(
        &client,
        "agent",
        "bakaOutbox",
        json!({ "sessionId": baka, "tail": true }),
        Attachments::new(),
    )
    .await;
    assert_eq!(outbox["through"], 1, "{outbox}");
    assert_eq!(
        outbox["messages"][0]["text"],
        format!("Final reply {nonce}"),
        "{outbox}"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_sleep_reply_deduplicates_and_rejects_reused_message_id_for_different_content() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mismatch_reported = Arc::new(AtomicUsize::new(0));
    let mismatch_reported_mock = mismatch_reported.clone();
    let nonce_mock = nonce.clone();
    let reply_text = format!("Final {nonce}");
    let reply_text_mock = reply_text.clone();

    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("gpt-4.1")],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let text = request
                .messages
                .iter()
                .rev()
                .find(|message| message.role == NormalizedRole::User)
                .map(|message| message.text.clone())
                .unwrap_or_default();
            let tool_results: Vec<(&str, &str)> = request
                .messages
                .iter()
                .filter(|message| message.role == NormalizedRole::Tool)
                .map(|message| {
                    (
                        message.tool_call_id.as_deref().unwrap_or(""),
                        message.text.as_str(),
                    )
                })
                .collect();
            let has_result = |id: &str| tool_results.iter().any(|(tool_id, _)| *tool_id == id);
            if text.contains(&format!("dup-first-{nonce_mock}"))
                || text.contains(&format!("dup-second-{nonce_mock}"))
            {
                let call_id = if text.contains(&format!("dup-first-{nonce_mock}")) {
                    format!("sleep-dup-first-{nonce_mock}")
                } else {
                    format!("sleep-dup-second-{nonce_mock}")
                };
                return TurnPlan::new()
                    .with_response_id("baka-sleep-reply-dup")
                    .push_tool_call(
                        call_id,
                        "sleep",
                        json!({
                            "reply": {
                                "messageId": format!("reply-{nonce_mock}"),
                                "messages": [{ "text": reply_text_mock }]
                            }
                        }),
                    )
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
            }
            if text.contains(&format!("dup-mismatch-{nonce_mock}")) {
                if !has_result("sleep-mismatch") {
                    return TurnPlan::new()
                        .with_response_id("baka-sleep-reply-mismatch")
                        .push_tool_call(
                            "sleep-mismatch",
                            "sleep",
                            json!({
                                "reply": {
                                    "messageId": format!("reply-{nonce_mock}"),
                                    "messages": [{ "text": format!("Different {nonce_mock}") }]
                                }
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                if tool_results
                    .iter()
                    .any(|(id, body)| *id == "sleep-mismatch" && body.contains("different content"))
                {
                    mismatch_reported_mock.fetch_add(1, Ordering::SeqCst);
                }
                return TurnPlan::new()
                    .with_response_id("baka-sleep-reply-mismatch-finish")
                    .push_tool_call("sleep-finish", "sleep", json!({}))
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
            }
            TurnPlan::new()
                .with_response_id("auxiliary")
                .push_text("auxiliary complete")
                .with_usage(Usage::new(10, 5))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let connection = save_connection(&client, &server.base_url()).await;
    let backend = json!({
        "kind": "model",
        "connectionId": connection,
        "modelId": "gpt-4.1",
        "thinkingLevel": null,
    });
    let opened = call(
        &client,
        "agent",
        "openBaka",
        json!({ "title": "Baka sleep reply dedupe" }),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();

    for tag in ["dup-first", "dup-second", "dup-mismatch"] {
        let sent = call(
            &client,
            "agent",
            "send",
            json!({
                "sessionId": baka,
                "message": format!("{tag}-{nonce}"),
                "delivery": "queue",
                "backend": backend,
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(sent["kind"], "queued", "{sent}");
        wait_completed(&client, &baka, &sent["messageId"]).await;
    }

    assert_eq!(
        mismatch_reported.load(Ordering::SeqCst),
        1,
        "reusing a messageId with different content must fail the sleep reply and return to the model"
    );
    let outbox = call(
        &client,
        "agent",
        "bakaOutbox",
        json!({ "sessionId": baka, "tail": true }),
        Attachments::new(),
    )
    .await;
    assert_eq!(outbox["through"], 1, "{outbox}");
    assert_eq!(outbox["messages"][0]["text"], reply_text, "{outbox}");

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_wakes_for_a_pending_worker_question_and_answers_it() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mock_nonce = nonce.clone();
    let worker_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let worker_id_mock = worker_id.clone();
    let worker_answers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let worker_answers_mock = worker_answers.clone();
    let attention_seen: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let attention_seen_mock = attention_seen.clone();

    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![
                ModelEntry::simple("gpt-4.1"),
                ModelEntry::simple("gpt-4.1-mini"),
            ],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let last_user =
                request
                    .messages
                    .iter()
                    .rev()
                    .find(|message| {
                        message.role == NormalizedRole::User
                            && !message.text.lines().next().is_some_and(|line| {
                                line.ends_with(r#"{"kind":"work_facts_delta"}]"#)
                            })
                    })
                    .map_or("", |message| message.text.as_str());

            if last_user.contains(&format!("delegate-{mock_nonce}")) {
                let created = request.messages.last().and_then(|message| {
                    (message.role == NormalizedRole::Tool
                        && message.tool_call_id.as_deref()
                            == Some(&format!("create-wake-{mock_nonce}")))
                    .then(|| serde_json::from_str::<Value>(&message.text).ok())
                    .flatten()
                    .and_then(|value| session_id(&value))
                });
                if let Some(created) = created {
                    *worker_id_mock.lock().unwrap() = Some(created);
                    return TurnPlan::new()
                        .with_response_id("delegate-done")
                        .push_tool_call(format!("delegate-sleep-{mock_nonce}"), "sleep", json!({}))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                if !request
                    .tools
                    .iter()
                    .any(|tool| tool.name == "SessionCreate")
                {
                    return TurnPlan::new()
                        .with_response_id("search-create")
                        .push_tool_call(
                            format!("search-create-{mock_nonce}"),
                            "tool_search",
                            json!({"query": "SessionCreate", "limit": 5}),
                        )
                        .with_usage(Usage::new(5, 2))
                        .finish(FinishReason::ToolCalls);
                }
                return TurnPlan::new()
                    .with_response_id("create-worker")
                    .push_tool_call(
                        format!("create-wake-{mock_nonce}"),
                        "SessionCreate",
                        json!({"title": format!("Worker {mock_nonce}")}),
                    )
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
            }

            if last_user.contains(&format!("ask-{mock_nonce}")) {
                let ask_id = format!("ask-{mock_nonce}");
                let asked = request.messages.iter().any(|message| {
                    message.role == NormalizedRole::Tool
                        && message.tool_call_id.as_deref() == Some(ask_id.as_str())
                });
                if !asked {
                    if !request
                        .tools
                        .iter()
                        .any(|tool| tool.name == "AskUserQuestion")
                    {
                        return TurnPlan::new()
                            .with_response_id("search-ask")
                            .push_tool_call(
                                format!("search-ask-{mock_nonce}"),
                                "tool_search",
                                json!({"query": "AskUserQuestion", "limit": 5}),
                            )
                            .with_usage(Usage::new(5, 2))
                            .finish(FinishReason::ToolCalls);
                    }
                    return TurnPlan::new()
                        .with_response_id("ask-worker")
                        .push_tool_call(
                            ask_id,
                            "AskUserQuestion",
                            json!({
                                "questions": [{
                                    "question": "Approve worker action?",
                                    "options": [{"label": "Yes"}, {"label": "No"}],
                                }]
                            }),
                        )
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                let answer = request
                    .messages
                    .iter()
                    .rev()
                    .find(|message| {
                        message.role == NormalizedRole::Tool
                            && message.tool_call_id.as_deref() == Some(ask_id.as_str())
                    })
                    .map(|message| message.text.clone())
                    .unwrap_or_default();
                worker_answers_mock.lock().unwrap().push(answer);
                return TurnPlan::new()
                    .with_response_id("worker-done")
                    .push_text("worker finished")
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::Stop);
            }

            if last_user.contains(r#""kind":"baka_worker""#) {
                if !last_user.contains(r#""view":"status_only""#) {
                    return TurnPlan::new()
                        .with_response_id("worker-wake")
                        .push_tool_call(format!("wake-sleep-{mock_nonce}"), "sleep", json!({}))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                let mut seen = attention_seen_mock.lock().unwrap();
                if seen.is_none() {
                    *seen = Some(last_user.to_owned());
                }
                drop(seen);
                let respond_id = format!("respond-wake-{mock_nonce}");
                let responded = request.messages.iter().any(|message| {
                    message.role == NormalizedRole::Tool
                        && message.tool_call_id.as_deref() == Some(respond_id.as_str())
                });
                if responded {
                    return TurnPlan::new()
                        .with_response_id("attention-handled")
                        .push_tool_call(format!("attention-sleep-{mock_nonce}"), "sleep", json!({}))
                        .with_usage(Usage::new(10, 5))
                        .finish(FinishReason::ToolCalls);
                }
                if !request
                    .tools
                    .iter()
                    .any(|tool| tool.name == "SessionRespond")
                {
                    return TurnPlan::new()
                        .with_response_id("search-respond")
                        .push_tool_call(
                            format!("search-respond-{mock_nonce}"),
                            "tool_search",
                            json!({"query": "SessionRespond", "limit": 5}),
                        )
                        .with_usage(Usage::new(5, 2))
                        .finish(FinishReason::ToolCalls);
                }
                let request_id = last_user
                    .split(r#""requestId":""#)
                    .nth(1)
                    .and_then(|rest| rest.split('"').next())
                    .expect("pending interaction requestId in attention notice")
                    .to_owned();
                let worker = worker_id_mock
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("worker was created");
                return TurnPlan::new()
                    .with_response_id("respond-attention")
                    .push_tool_call(
                        respond_id,
                        "SessionRespond",
                        json!({
                            "sessionId": worker,
                            "requestId": request_id,
                            "answer": { "kind": "question", "answers": ["Yes"] },
                        }),
                    )
                    .with_usage(Usage::new(10, 5))
                    .finish(FinishReason::ToolCalls);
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
    let opened = call(
        &client,
        "agent",
        "openBaka",
        json!({"title": "Attention Baka"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();
    let connection = save_connection(&client, &base).await;

    let delegated = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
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
    assert_eq!(delegated["kind"], "queued", "{delegated}");
    wait_completed(&client, &baka, &delegated["messageId"]).await;

    let worker = loop {
        if let Some(worker) = worker_id.lock().unwrap().clone() {
            break worker;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let asked = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": worker,
            "message": format!("ask-{nonce}"),
            "delivery": "queue",
        }),
        Attachments::new(),
    )
    .await;
    assert_eq!(asked["kind"], "queued", "{asked}");
    tokio::time::timeout(
        Duration::from_secs(30),
        wait_completed(&client, &worker, &asked["messageId"]),
    )
    .await
    .expect("Baka must answer the pending worker question");

    let seen = attention_seen
        .lock()
        .unwrap()
        .clone()
        .expect("Baka must receive a pending-interaction wake");
    assert!(
        seen.contains(&format!("\"sessionId\":\"{worker}\"")),
        "{seen}"
    );
    assert!(seen.contains("SessionRespond"), "{seen}");
    let answers = worker_answers.lock().unwrap().clone();
    assert!(
        answers.iter().any(|answer| answer.contains("Yes")),
        "worker must receive the Baka's answer, got: {answers:?}"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baka_requires_tool_choice_across_providers_and_recovers_once_from_plaintext_stop() {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(
        Protocol,
        Value,
        tokio::sync::oneshot::Sender<TurnPlan>,
    )>();
    let server = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![
                ModelEntry::simple("gpt-4.1"),
                ModelEntry::simple("claude-sonnet-4-5"),
                ModelEntry::simple("llama3.2"),
            ],
            ..Default::default()
        })
        .handler_fn(move |request: &NormalizedRequest, _ctx: &TurnContext| {
            let text = message_text(request);
            if !request.tools.is_empty()
                && (text.contains("ordinary-")
                    || text.contains("baka-")
                    || request
                        .tools
                        .iter()
                        .any(|t| t.name == "SendUser" || t.name == "exec"))
            {
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                let _ = tx.send((request.protocol, request.raw_body.clone(), reply_tx));
                return tokio::task::block_in_place(|| {
                    reply_rx.blocking_recv().unwrap_or_else(|_| {
                        TurnPlan::new()
                            .with_response_id("fallback-stop")
                            .push_text("cancelled")
                            .with_usage(Usage::new(10, 5))
                            .finish(FinishReason::Stop)
                    })
                });
            }
            TurnPlan::new()
                .with_response_id("auxiliary")
                .push_text("auxiliary")
                .with_usage(Usage::new(10, 5))
                .finish(FinishReason::Stop)
        })
        .start()
        .await
        .unwrap();

    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let base = server.base_url();

    async fn create_conn(
        client: &Client,
        base: &str,
        slug: &str,
        provider_name: &str,
        model_id: &str,
        api_protocol: &str,
        code_mode: bool,
        thinking_level: Value,
    ) -> Value {
        let catalog = call(
            client,
            "settings",
            "connections",
            json!({"kind": "start"}),
            Attachments::new(),
        )
        .await;
        let created = call(
            client,
            "settings",
            "create",
            json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": slug,
                    "name": slug,
                    "provider": {
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile",
                        "name": provider_name,
                    },
                    "configuration": {"baseUrl": base},
                    "enabled": true,
                    "enabledModelIds": [model_id],
                    "modelOverrides": {
                        model_id: {"codeMode": code_mode, "apiProtocol": api_protocol}
                    },
                },
            }),
            Attachments::new(),
        )
        .await;
        assert_eq!(created["kind"], "committed", "{created}");
        let conn_id = created["connection"]["connectionId"].clone();
        let detail = call(
            client,
            "settings",
            "connection",
            json!({"connectionId": conn_id}),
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
        json!({
            "kind": "model",
            "connectionId": conn_id,
            "modelId": model_id,
            "thinkingLevel": thinking_level,
        })
    }

    let chat_backend = create_conn(
        &client,
        &base,
        "baka-chat-req",
        "openai-compatible",
        "llama3.2",
        "openai-chat-completions",
        false,
        Value::Null,
    )
    .await;
    let code_mode_backend = create_conn(
        &client,
        &base,
        "baka-codemode-req",
        "openai-compatible",
        "gpt-4.1",
        "openai-chat-completions",
        true,
        Value::Null,
    )
    .await;
    let anthropic_backend = create_conn(
        &client,
        &base,
        "baka-anthropic-req",
        "anthropic",
        "claude-sonnet-4-5",
        "anthropic-messages",
        false,
        json!("off"),
    )
    .await;
    let responses_backend = create_conn(
        &client,
        &base,
        "baka-responses-req",
        "openai",
        "gpt-4.1",
        "openai-responses",
        false,
        Value::Null,
    )
    .await;

    // 1. Ordinary session stays on tool_choice: "auto".
    let ordinary = call(
        &client,
        "agent",
        "create",
        json!({
            "title": "Ordinary session",
            "automaticTitle": false,
            "labels": [],
            "workspace": {"kind": "directory", "path": sandbox.workspace},
        }),
        Attachments::new(),
    )
    .await;
    let ordinary_id = ordinary["session"]["id"].as_str().unwrap().to_owned();
    let sent_ordinary = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": ordinary_id,
            "message": format!("ordinary-{nonce}"),
            "delivery": "queue",
            "backend": chat_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (proto, body, reply) = rx.recv().await.unwrap();
    assert_eq!(proto, Protocol::OpenaiChatCompletions);
    assert_eq!(body["tool_choice"], json!("auto"), "{body}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("ordinary-1")
            .push_text("Hello.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );
    wait_completed(&client, &ordinary_id, &sent_ordinary["messageId"]).await;

    // 2. Registered Baka session across Anthropic Messages, OpenAI Responses, and Chat Completions.
    let opened = call(
        &client,
        "agent",
        "openBaka",
        json!({"title": "Multi-provider Baka"}),
        Attachments::new(),
    )
    .await;
    assert_eq!(opened["kind"], "opened", "{opened}");
    let baka = opened["sessionId"].as_str().unwrap().to_owned();

    // 2a. Anthropic Messages sends tool_choice: {"type": "any"}.
    let sent_ant = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-ant-{nonce}"),
            "delivery": "queue",
            "backend": anthropic_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (proto, body, reply) = rx.recv().await.unwrap();
    assert_eq!(proto, Protocol::AnthropicMessages);
    assert_eq!(body["tool_choice"], json!({"type": "any"}), "{body}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("ant-1")
            .push_tool_call(
                "call-ant-send",
                "SendUser",
                json!({"messageId": format!("ant-{nonce}"), "messages": [{"text": "Anthropic ok"}]}),
            )
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    let (_proto, _body, reply) = rx.recv().await.unwrap();
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("ant-2")
            .push_tool_call("call-ant-sleep", "sleep", json!({}))
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    wait_completed(&client, &baka, &sent_ant["messageId"]).await;

    // 2b. OpenAI Responses sends tool_choice: "required".
    let sent_resp = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-resp-{nonce}"),
            "delivery": "queue",
            "backend": responses_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (proto, body, reply) = rx.recv().await.unwrap();
    assert!(
        matches!(
            proto,
            Protocol::OpenaiResponsesHttp | Protocol::OpenaiResponsesWs
        ),
        "unexpected Responses protocol: {proto:?}"
    );
    assert_eq!(body["tool_choice"], json!("required"), "{body}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("resp-1")
            .push_tool_call(
                "call-resp-send",
                "SendUser",
                json!({"messageId": format!("resp-{nonce}"), "messages": [{"text": "Responses ok"}]}),
            )
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    let (_proto, _body, reply) = rx.recv().await.unwrap();
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("resp-2")
            .push_tool_call("call-resp-sleep", "sleep", json!({}))
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    wait_completed(&client, &baka, &sent_resp["messageId"]).await;

    // 2c. OpenAI Chat Completions sends tool_choice: "required", downgrades on HTTP 400, and recovers once.
    let sent_chat1 = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-chat1-{nonce}"),
            "delivery": "queue",
            "backend": chat_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (proto, body, reply) = rx.recv().await.unwrap();
    assert_eq!(proto, Protocol::OpenaiChatCompletions);
    assert_eq!(body["tool_choice"], json!("required"), "{body}");
    let _ = reply.send(TurnPlan::http_error(HttpErrorSpec::new(
        400,
        "invalid_request_error",
        "tool_choice required is not supported",
    )));

    let (_proto, body, reply) = rx.recv().await.unwrap();
    assert_eq!(body["tool_choice"], json!("auto"), "{body}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("chat1-plain")
            .push_text("Internal plain-text answer.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );

    let (_proto, body, reply) = rx.recv().await.unwrap();
    let cue = maka_agent_facts::i18n::driver::required_tool_fallback_cue(
        maka_agent_facts::language::Language::EN,
    );
    let body_text = serde_json::to_string(&body).unwrap();
    assert!(body_text.contains(cue), "fallback cue missing: {body_text}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("chat1-send")
            .push_tool_call(
                "call-chat1-send",
                "SendUser",
                json!({"messageId": format!("chat1-{nonce}"), "messages": [{"text": "Chat ok"}]}),
            )
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    let (_proto, _body, reply) = rx.recv().await.unwrap();
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("chat1-sleep")
            .push_tool_call("call-chat1-sleep", "sleep", json!({}))
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    wait_completed(&client, &baka, &sent_chat1["messageId"]).await;

    let outbox = call(
        &client,
        "agent",
        "bakaOutbox",
        json!({"sessionId": baka, "tail": true}),
        Attachments::new(),
    )
    .await;
    assert_eq!(outbox["through"], 3, "{outbox}");
    assert_eq!(outbox["messages"][0]["text"], "Anthropic ok", "{outbox}");
    assert_eq!(outbox["messages"][1]["text"], "Responses ok", "{outbox}");
    assert_eq!(outbox["messages"][2]["text"], "Chat ok", "{outbox}");

    // 2d. Cached endpoint omits tool_choice on next Turn; ignoring fallback once must not loop.
    let sent_chat2 = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-chat2-{nonce}"),
            "delivery": "queue",
            "backend": chat_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (_proto, body, reply) = rx.recv().await.unwrap();
    assert_eq!(body["tool_choice"], json!("auto"), "{body}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("chat2-plain-1")
            .push_text("Plain text again.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );
    let (_proto, body, reply) = rx.recv().await.unwrap();
    let body_text = serde_json::to_string(&body).unwrap();
    assert!(
        body_text.contains(cue),
        "second turn fallback cue missing: {body_text}"
    );
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("chat2-plain-2")
            .push_text("Still ignoring SendUser.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );
    wait_completed(&client, &baka, &sent_chat2["messageId"]).await;
    assert!(
        rx.try_recv().is_err(),
        "fallback must run at most once per Turn"
    );

    // 2e. Code Mode (where SendUser is nested inside exec) still enforces tool_choice: "required" and fallback.
    let sent_cm = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-codemode-{nonce}"),
            "delivery": "queue",
            "backend": code_mode_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (_proto, body, reply) = rx.recv().await.unwrap();
    assert_eq!(body["tool_choice"], json!("required"), "{body}");
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("cm-plain-1")
            .push_text("Code mode plain text.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );
    let (_proto, body, reply) = rx.recv().await.unwrap();
    let body_text = serde_json::to_string(&body).unwrap();
    assert!(
        body_text.contains(cue),
        "code mode fallback cue missing: {body_text}"
    );
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("cm-sleep")
            .push_tool_call("call-cm-sleep", "sleep", json!({}))
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    wait_completed(&client, &baka, &sent_cm["messageId"]).await;

    // 2f. Per-turn single-fallback bound holds after calling a non-terminal tool (Stop -> fallback -> SendUser -> Stop).
    let sent_carry = call(
        &client,
        "agent",
        "send",
        json!({
            "sessionId": baka,
            "message": format!("baka-carry-{nonce}"),
            "delivery": "queue",
            "backend": chat_backend,
        }),
        Attachments::new(),
    )
    .await;
    let (_proto, _body, reply) = rx.recv().await.unwrap();
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("carry-plain-1")
            .push_text("First plain text.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );
    let (_proto, body, reply) = rx.recv().await.unwrap();
    let body_text = serde_json::to_string(&body).unwrap();
    assert!(
        body_text.contains(cue),
        "carry-forward turn fallback cue missing: {body_text}"
    );
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("carry-send")
            .push_tool_call(
                "call-carry-send",
                "SendUser",
                json!({"messageId": format!("carry-{nonce}"), "messages": [{"text": "Carry ok"}]}),
            )
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::ToolCalls),
    );
    let (_proto, _body, reply) = rx.recv().await.unwrap();
    let _ = reply.send(
        TurnPlan::new()
            .with_response_id("carry-plain-2")
            .push_text("Plain text after non-terminal tool.")
            .with_usage(Usage::new(10, 5))
            .finish(FinishReason::Stop),
    );
    wait_completed(&client, &baka, &sent_carry["messageId"]).await;
    assert!(
        rx.try_recv().is_err(),
        "fallback must not fire a second time after a non-terminal tool call in the same turn"
    );

    server.assert_no_panics();
    host.cleanup().await.unwrap();
    server.shutdown().await;
}
