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

use super::*;
use crate::owner::settings_test_support::*;
use maka_agent_facts::{
    configuration::{
        CatalogMutationResult, ModelSelection,
        policy::{MemoryPolicy, MessagePredictionSettings, RuntimePolicyMutationResult},
    },
    durable::{
        BackendSpec, Budget, ExternalFinalMessage, ExternalTaskId, Fact, FactId, RunId, RunOrigin,
        RunOwner, RunSpec, SCHEMA_VERSION, Terminal, Trigger, UnixMillis,
    },
    execution::CollaborationMode,
    executor::{
        Output as ExecutorOutput, Selection as ExecutorSelection, Settings as ExecutorSettings,
    },
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    memory::MemoryAdmission,
    message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
};
use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain, Store as AgentStore};
use maka_mock_ai::{FinishReason, HttpErrorSpec, NormalizedRequest, TurnPlan, Usage};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

fn all_request_text(req: &NormalizedRequest) -> String {
    let mut out = String::new();
    if let Some(sys) = &req.system_text {
        out.push_str(sys);
        out.push('\n');
    }
    for msg in &req.messages {
        out.push_str(&msg.text);
        out.push('\n');
    }
    out
}

fn is_prediction_request(req: &NormalizedRequest) -> bool {
    all_request_text(req).contains(r#""properties":{"suggestion""#)
}

async fn set_predictions(fx: &Boundary, settings: MessagePredictionSettings) {
    let rev = fx.policy().await.revision;
    assert!(matches!(
        fx.config
            .set_message_predictions(rev, settings)
            .await
            .expect("set predictions"),
        RuntimePolicyMutationResult::Committed { .. }
    ));
}

async fn enable_memory_reads_and_seed(fx: &Boundary, body: &str) {
    let rev = fx.policy().await.revision;
    assert!(matches!(
        fx.config
            .set_memory(
                rev,
                MemoryPolicy {
                    enabled: true,
                    agent_read_enabled: true,
                },
            )
            .await
            .expect("enable memory read"),
        RuntimePolicyMutationResult::Committed { .. }
    ));
    let changed = fx
        .mutate(
            "changeMemory",
            json!({
                "scope": { "kind": "personal" },
                "edit": {
                    "kind": "create",
                    "body": body,
                    "metadata": serde_json::to_value(maka_agent_facts::memory::MemoryMetadata::default()).unwrap()
                },
                "resolution": null
            }),
        )
        .await;
    let id = changed["record"]["id"]
        .as_str()
        .or_else(|| changed["id"].as_str())
        .expect("memory id")
        .to_owned();
    let rev = changed["record"]["revision"]
        .as_u64()
        .or_else(|| changed["revision"].as_u64())
        .unwrap_or(1);
    let pinned = fx
        .mutate(
            "changeMemory",
            json!({
                "scope": { "kind": "personal" },
                "edit": {
                    "kind": "set_always",
                    "id": id,
                    "expectedRevision": rev,
                    "always": true
                },
                "resolution": null
            }),
        )
        .await;
    assert!(
        pinned.get("record").is_some() || pinned.get("id").is_some(),
        "unexpected set_always result: {pinned}"
    );
}

async fn disable_memory_reads(fx: &Boundary) {
    let rev = fx.policy().await.revision;
    assert!(matches!(
        fx.config
            .set_memory(
                rev,
                MemoryPolicy {
                    enabled: true,
                    agent_read_enabled: false,
                },
            )
            .await
            .expect("disable memory read"),
        RuntimePolicyMutationResult::Committed { .. }
    ));
}

async fn predict(fx: &Boundary, session: &str, turn_id: &str) -> Value {
    fx.mutate(
        "predictNextMessage",
        json!({
            "sessionId": session,
            "expectedTurnId": turn_id,
            "trigger": "live"
        }),
    )
    .await
}

async fn last_completed_turn(fx: &Boundary, session: &str) -> String {
    let observed = fx.query("observe", json!({ "sessionId": session })).await;
    observed["lastCompletedTurnId"]
        .as_str()
        .expect("lastCompletedTurnId")
        .to_owned()
}

fn codex_selection() -> ExecutorSelection {
    ExecutorSelection {
        executor: "external".into(),
        settings: ExecutorSettings {
            model: None,
            thinking_level: None,
            runtime: Some("codex".into()),
        },
    }
}

fn codex_backend() -> Value {
    json!({
        "kind": "executor",
        "selection": codex_selection()
    })
}

fn codex_descriptor_blob() -> ContentBlob {
    ContentBlob::json(&json!({
        "selection": codex_selection(),
        "import": "external",
        "member": 0,
        "basis": "test"
    }))
    .unwrap()
}

async fn open_agent_store(fx: &Boundary) -> (AgentStore, RunOwner) {
    let root_store = fx.root_store();
    let data = root_store.data_writer().expect("data writer");
    let store = AgentStore::new(data.clone(), DriverDomain::new(data).expect("domain"))
        .expect("agent store");
    let owner: RunOwner = serde_json::from_value(json!({
        "deployment": fx.deployment,
        "namespace": [AGENT_KEY]
    }))
    .expect("run owner");
    (store, owner)
}

async fn commit_completed_executor_run(
    fx: &Boundary,
    session: &str,
    user_text: &str,
    reasoning_text: &str,
    reply_text: &str,
) -> String {
    let (store, owner) = open_agent_store(fx).await;
    let empty = ContentBlob::json(&json!({})).unwrap();
    let descriptor = codex_descriptor_blob();
    let input_msg = MessageInput::from(user_text.to_owned());
    let message_id = format!("m-{}", Uuid::new_v4());
    let source = RootSourceMessage {
        message: DeliveredMessage {
            message_id: message_id.clone(),
            submitted_content_digest: input_msg.content_digest().unwrap(),
            content: input_msg.clone(),
            origin: None,
        },
        unprepared_content: input_msg,
        submitted_placement: Placement::CurrentTurn,
        disposition: MessageDisposition::Steering,
        submitted_intent: None,
        from_channel: false,
    };
    let input_blob = ContentBlob::json(&RunInput::Message {
        content: source.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![source],
    })
    .unwrap();
    let turn_id = format!("t-{}", Uuid::new_v4());
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.to_owned(),
        owner,
        turn_id: turn_id.clone(),
        origin: RunOrigin::Local,
        trigger: Trigger::Message { message_id },
        workspace: fx.ws_path.clone(),
        permission_basis: maka_sandbox::workspace::PermissionBasis {
            boundary_revision: 1,
            binding: maka_sandbox::workspace::BindingStamp {
                id: Uuid::new_v4(),
                permission_epoch: 1,
            },
        },
        permission_ceiling: maka_sandbox::Permissions {
            sandbox: maka_sandbox::Sandbox::Disabled,
            approval: maka_sandbox::Approval::Never,
        },
        network_approval_ceiling: None,
        filesystem_approval_ceiling: None,
        backend: BackendSpec::Executor {
            selection: codex_selection(),
            descriptor: descriptor.reference().clone(),
        },
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        automatic_memory_epoch: None,
        memory_admission: MemoryAdmission::Excluded,
        memory_projection: None,
        system_prompt: empty.reference().clone(),
        tool_selection: empty.reference().clone(),
        input: input_blob.reference().clone(),
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    let run = RunId::new();
    let now = UnixMillis(1_700_000_000_000);
    let head = store
        .admit(Admission::with_identity(
            run,
            spec,
            now,
            vec![input_blob, empty.clone(), descriptor.clone()],
        ))
        .await
        .expect("admit executor run")
        .head;
    let claim = store.claim(run).await.expect("claim executor run");
    let task = ExternalTaskId::new();
    let answer_id = format!("answer-{run}");
    let end_fact = FactId::new();
    let head = store
        .append(
            &claim,
            head,
            vec![Change::new(
                Fact::ExternalTaskPrepared {
                    task,
                    descriptor: empty.reference().clone(),
                    live_workspace: true,
                },
                now,
            )],
            vec![],
        )
        .await
        .expect("prepare executor task")
        .head;
    let facts = vec![
        Change::new(Fact::ExternalTaskAdmitted { task }, now),
        Change::new(
            Fact::ExternalTaskObserved {
                task,
                index: 0,
                output: ExecutorOutput::ThinkingDelta {
                    message_id: format!("reason-{run}"),
                    text: reasoning_text.to_owned(),
                },
                model_time_ms: None,
            },
            now,
        ),
        Change::new(
            Fact::ExternalTaskObserved {
                task,
                index: 1,
                output: ExecutorOutput::ToolResult {
                    tool_call_id: "tool-1".into(),
                    text: "SECRET_EXTERNAL_TOOL_OUTPUT".into(),
                    is_error: false,
                    details: None,
                },
                model_time_ms: None,
            },
            now,
        ),
        Change::new(
            Fact::ExternalTaskObserved {
                task,
                index: 2,
                output: ExecutorOutput::OutputDelta {
                    message_id: answer_id.clone(),
                    text: reply_text.to_owned(),
                },
                model_time_ms: None,
            },
            now,
        ),
        Change {
            id: end_fact,
            at: now,
            fact: Fact::ExternalTaskObserved {
                task,
                index: 3,
                output: ExecutorOutput::MessageEnd {
                    message_id: answer_id.clone(),
                },
                model_time_ms: None,
            },
        },
        Change::new(
            Fact::ExternalTaskClosed {
                task,
                outcome: Terminal::Completed,
                diagnostic: None,
                final_message: Some(ExternalFinalMessage {
                    message_id: answer_id,
                    end: end_fact,
                }),
            },
            now,
        ),
        Change::new(
            Fact::ExternalTaskCleanupObserved {
                task,
                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
            },
            now,
        ),
        Change::new(
            Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            },
            now,
        ),
    ];
    store
        .append(&claim, head, facts, vec![])
        .await
        .expect("append executor facts");
    turn_id
}

async fn commit_silent_bot_patrol_run(fx: &Boundary, session: &str) -> String {
    let (store, owner) = open_agent_store(fx).await;
    let empty = ContentBlob::json(&json!({})).unwrap();
    let descriptor = codex_descriptor_blob();
    let input_msg = MessageInput::from("Scheduled background check: nothing urgent".to_owned());
    let message_id = format!("m-{}", Uuid::new_v4());
    let source = RootSourceMessage {
        message: DeliveredMessage {
            message_id: message_id.clone(),
            submitted_content_digest: input_msg.content_digest().unwrap(),
            content: input_msg.clone(),
            origin: Some(MessageOrigin::Automation {
                automation_id: "auto-patrol-1".into(),
                title: "Hourly patrol".into(),
            }),
        },
        unprepared_content: input_msg,
        submitted_placement: Placement::CurrentTurn,
        disposition: MessageDisposition::Steering,
        submitted_intent: None,
        from_channel: false,
    };
    let input_blob = ContentBlob::json(&RunInput::Message {
        content: source.message.content.clone(),
        request_fingerprint: None,
        source_messages: vec![source],
    })
    .unwrap();
    let turn_id = format!("t-{}", Uuid::new_v4());
    let spec = RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.to_owned(),
        owner,
        turn_id: turn_id.clone(),
        origin: RunOrigin::Local,
        trigger: Trigger::Message { message_id },
        workspace: fx.ws_path.clone(),
        permission_basis: maka_sandbox::workspace::PermissionBasis {
            boundary_revision: 1,
            binding: maka_sandbox::workspace::BindingStamp {
                id: Uuid::new_v4(),
                permission_epoch: 1,
            },
        },
        permission_ceiling: maka_sandbox::Permissions {
            sandbox: maka_sandbox::Sandbox::Disabled,
            approval: maka_sandbox::Approval::Never,
        },
        network_approval_ceiling: None,
        filesystem_approval_ceiling: None,
        backend: BackendSpec::Executor {
            selection: codex_selection(),
            descriptor: descriptor.reference().clone(),
        },
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        automatic_memory_epoch: None,
        memory_admission: MemoryAdmission::Excluded,
        memory_projection: None,
        system_prompt: empty.reference().clone(),
        tool_selection: empty.reference().clone(),
        input: input_blob.reference().clone(),
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    let run = RunId::new();
    let now = UnixMillis(1_700_000_010_000);
    let head = store
        .admit(Admission::with_identity(
            run,
            spec,
            now,
            vec![input_blob, empty, descriptor],
        ))
        .await
        .expect("admit silent patrol run")
        .head;
    let claim = store.claim(run).await.expect("claim silent patrol run");
    store
        .append(
            &claim,
            head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                },
                now,
            )],
            vec![],
        )
        .await
        .expect("terminate silent patrol run");
    turn_id
}

#[test]
fn truncate_utf8_bytes_respects_multibyte_char_boundaries() {
    let sample = "你好世界🚀🔥abc";
    for limit in 0..=sample.len() + 4 {
        let truncated = truncate_utf8_bytes(sample, limit);
        assert!(
            truncated.len() <= limit,
            "limit {limit}: got {} bytes ({truncated:?})",
            truncated.len()
        );
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }
    assert_eq!(truncate_utf8_bytes(sample, sample.len()), sample);
}

#[test]
fn format_visible_dialogue_keeps_most_recent_turns_within_budget() {
    let turns: Vec<VisibleTurn> = (1..=8)
        .rev()
        .map(|i| VisibleTurn {
            user: Some(format!("user-{i}")),
            assistant: Some(format!("assistant-{i}")),
        })
        .collect();
    let full = format_visible_dialogue(&turns, MAX_FALLBACK_DIALOGUE_BYTES).unwrap();
    assert!(!full.contains("user-1"));
    assert!(!full.contains("user-2"));
    assert!(full.contains("user-3"));
    assert!(full.contains("assistant-8"));
    assert!(full.find("user-3").unwrap() < full.find("user-8").unwrap());

    let tight = format_visible_dialogue(&turns, 40).unwrap();
    assert!(tight.len() <= 40);
    assert!(tight.contains("user-8"));
}

#[tokio::test]
async fn native_without_memory_projection_keeps_original_wire_prefix_fast_path() {
    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let seen = seen_predictions.clone();
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let seen = seen.clone();
        async move {
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Run the unit tests next"}"#);
            }
            reply("I updated the config parser.")
        }
    })
    .await;

    let fx = Boundary::open(mock, false).await;
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: None,
        },
    )
    .await;

    let session = fx
        .create_session_with_tools("fast-path", &["SessionCreate"])
        .await;
    let sent = fx.send(&session, json!("Update the config parser")).await;
    fx.wait_done(&session, &sent).await;
    fx.wait_idle(&session).await;

    let turn_id = last_completed_turn(&fx, &session).await;
    let predicted = predict(&fx, &session, &turn_id).await;
    assert_eq!(predicted["suggestion"], "Run the unit tests next");

    let captured = seen_predictions.lock().await;
    assert_eq!(captured.len(), 1);
    assert!(
        !captured[0].tools.is_empty(),
        "fast path must preserve original tool declarations in the wire prefix"
    );
    let body = all_request_text(&captured[0]);
    assert!(body.contains("Update the config parser"));
    assert!(body.contains("I updated the config parser."));
}

#[tokio::test]
async fn native_with_memory_projection_and_makabot_uses_visible_dialogue_fallback_and_strips_noise()
{
    const MEMORY_SENTINEL: &str = "SECRET_MEMORY_PROJECTION_SENTINEL_789";
    const BOT_THINKING: &str = "SECRET_BOT_THINKING_NOISE";
    const BOT_INTERNAL_TEXT: &str = "SECRET_BOT_INTERNAL_MONOLOGUE";
    const ORDINARY_THINKING: &str = "SECRET_ORDINARY_THINKING_NOISE";

    let ordinary_saw_memory = Arc::new(AtomicBool::new(false));
    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let ord_mem = ordinary_saw_memory.clone();
    let seen = seen_predictions.clone();
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let ord_mem = ord_mem.clone();
        let seen = seen.clone();
        async move {
            let full = all_request_text(&request);
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Check production metrics too"}"#);
            }
            let is_bot_request = request.tools.iter().any(|t| t.name == "SendUser");
            if is_bot_request {
                if let Some(tool_out) = last_tool(&request) {
                    if tool_out.contains("deploy-msg-1") || tool_out.contains("Sent") {
                        return tool_call("sleep-1".into(), "sleep", json!({ "discovery": null }));
                    }
                    return reply("done");
                }
                return Some(
                    TurnPlan::new()
                        .push_reasoning(BOT_THINKING)
                        .push_text(BOT_INTERNAL_TEXT)
                        .push_tool_call(
                            "send-1",
                            "SendUser",
                            json!({
                                "discovery": null,
                                "messageId": "deploy-msg-1",
                                "messages": [{ "text": "Staging deploy v2.4 is green." }]
                            }),
                        )
                        .with_usage(Usage::new(30, 12))
                        .finish(FinishReason::ToolCalls),
                );
            }
            if full.contains(MEMORY_SENTINEL) {
                ord_mem.store(true, Ordering::SeqCst);
            }
            Some(
                TurnPlan::new()
                    .push_reasoning(ORDINARY_THINKING)
                    .push_text("Tests are passing locally.")
                    .with_usage(Usage::new(25, 10))
                    .finish(FinishReason::Stop),
            )
        }
    })
    .await;

    let fx = Boundary::open(mock, true).await;
    enable_memory_reads_and_seed(&fx, MEMORY_SENTINEL).await;
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: None,
        },
    )
    .await;

    // 1) Ordinary native session with memory_projection.is_some() (tools: null)
    let ordinary = fx
        .mutate(
            "create",
            json!({
                "title": "ordinary-mem",
                "automaticTitle": false,
                "labels": [],
                "workspace": { "kind": "directory", "path": fx.ws_path },
                "backend": fx.backend()
            }),
        )
        .await["session"]["id"]
        .as_str()
        .expect("ordinary session id")
        .to_owned();
    let ord_sent = fx.send(&ordinary, json!("Did the test suite pass?")).await;
    fx.wait_done(&ordinary, &ord_sent).await;
    fx.wait_idle(&ordinary).await;
    assert!(
        ordinary_saw_memory.load(Ordering::SeqCst),
        "expected ordinary turn to carry memory_projection"
    );

    let ord_turn = last_completed_turn(&fx, &ordinary).await;
    let ord_pred = predict(&fx, &ordinary, &ord_turn).await;
    assert_eq!(ord_pred["suggestion"], "Check production metrics too");

    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        assert!(
            captured[0].tools.is_empty(),
            "fallback prediction must send no tools"
        );
        let text = all_request_text(&captured[0]);
        assert!(text.contains("Did the test suite pass?"));
        assert!(text.contains("Tests are passing locally."));
        assert!(
            !text.contains(MEMORY_SENTINEL),
            "must strip memory projection"
        );
        assert!(!text.contains(ORDINARY_THINKING), "must strip thinking");
    }

    // 2) MakaBot session with SendUser + hidden thinking + internal monologue
    disable_memory_reads(&fx).await;
    let opened = fx
        .mutate(
            "openBot",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    let bot_session = opened["sessionId"]
        .as_str()
        .expect("bot session id")
        .to_owned();
    let bot_sent = fx
        .send(
            &bot_session,
            json!({
                "message": "How did the staging deploy go?",
                "backend": fx.backend()
            }),
        )
        .await;
    fx.wait_done(&bot_session, &bot_sent).await;
    fx.wait_idle(&bot_session).await;

    let bot_turn = last_completed_turn(&fx, &bot_session).await;
    let bot_pred = predict(&fx, &bot_session, &bot_turn).await;
    assert_eq!(bot_pred["suggestion"], "Check production metrics too");

    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 2);
        assert!(captured[1].tools.is_empty());
        let text = all_request_text(&captured[1]);
        assert!(text.contains("How did the staging deploy go?"));
        assert!(text.contains("Staging deploy v2.4 is green."));
        assert!(!text.contains(BOT_THINKING), "must strip bot thinking");
        assert!(
            !text.contains(BOT_INTERNAL_TEXT),
            "must strip internal bot monologue"
        );
        assert!(
            !text.contains("deploy-msg-1"),
            "must strip SendUser tool payload noise"
        );
    }

    // 3) ordinary_sessions_only = true suppresses MakaBot predictions
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: true,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: None,
        },
    )
    .await;
    let suppressed = predict(&fx, &bot_session, &bot_turn).await;
    assert!(suppressed["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 2);
}

#[tokio::test]
async fn external_executor_predictions_respect_fallback_model_and_ordinary_sessions_only() {
    const EXT_REASONING: &str = "SECRET_EXTERNAL_CODEX_REASONING";
    const EXT_REPLY: &str = "Refactored the parser and verified all tests.";

    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let seen = seen_predictions.clone();
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let seen = seen.clone();
        async move {
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Open a PR with the parser refactor"}"#);
            }
            reply("unexpected non-prediction native call")
        }
    })
    .await;

    let external = json!({
        "runtimes": { "claude": false, "codex": true }
    });
    let fx = Boundary::open_bot_with_external(mock, Some(external)).await;

    let session = fx
        .mutate(
            "create",
            json!({
                "title": "codex-session",
                "automaticTitle": false,
                "labels": [],
                "tools": [],
                "workspace": { "kind": "directory", "path": fx.ws_path },
                "backend": codex_backend()
            }),
        )
        .await["session"]["id"]
        .as_str()
        .expect("codex session id")
        .to_owned();

    let turn_id = commit_completed_executor_run(
        &fx,
        &session,
        "Please refactor the parser module",
        EXT_REASONING,
        EXT_REPLY,
    )
    .await;

    // (1) fallback_model = None -> silently returns None without calling any native model.
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: None,
        },
    )
    .await;
    let none_pred = predict(&fx, &session, &turn_id).await;
    assert!(none_pred["suggestion"].is_null());
    assert_eq!(
        seen_predictions.lock().await.len(),
        0,
        "must never call native model when fallback_model is None"
    );

    // (2) fallback_model = Some(...) -> calls explicit native fallback model with visible dialogue.
    let fallback = ModelSelection {
        connection_id: fx.connection_id.clone(),
        model_id: MODEL.into(),
        service_tier: None,
    };
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: Some(fallback.clone()),
        },
    )
    .await;
    let some_pred = predict(&fx, &session, &turn_id).await;
    assert_eq!(
        some_pred["suggestion"],
        "Open a PR with the parser refactor"
    );

    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        assert!(captured[0].tools.is_empty());
        let text = all_request_text(&captured[0]);
        assert!(text.contains("Please refactor the parser module"));
        assert!(text.contains(EXT_REPLY));
        assert!(
            !text.contains(EXT_REASONING),
            "must strip external executor thinking deltas"
        );
        assert!(
            !text.contains("SECRET_EXTERNAL_TOOL_OUTPUT"),
            "must strip external executor tool outputs"
        );
    }

    // (3) Pure silent background Bot patrol turn (no user-visible input, no SendUser) -> returns None with 0 AI calls.
    let opened_bot = fx
        .mutate(
            "openBot",
            json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
        )
        .await;
    let bot_session = opened_bot["sessionId"]
        .as_str()
        .expect("bot session id")
        .to_owned();
    let silent_turn = commit_silent_bot_patrol_run(&fx, &bot_session).await;
    let silent_pred = predict(&fx, &bot_session, &silent_turn).await;
    assert!(silent_pred["suggestion"].is_null());
    assert_eq!(
        seen_predictions.lock().await.len(),
        1,
        "silent background patrol turn must not call model"
    );

    // (4) Bot with visible executor turn produces prediction when ordinary_sessions_only = false,
    // and is suppressed when ordinary_sessions_only = true.
    let bot_visible_turn = commit_completed_executor_run(
        &fx,
        &bot_session,
        "Check deployment health",
        "hidden",
        "All healthy.",
    )
    .await;
    let bot_allowed = predict(&fx, &bot_session, &bot_visible_turn).await;
    assert_eq!(
        bot_allowed["suggestion"],
        "Open a PR with the parser refactor"
    );
    assert_eq!(seen_predictions.lock().await.len(), 2);

    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: true,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: Some(fallback),
        },
    )
    .await;
    let blocked_bot = predict(&fx, &bot_session, &bot_visible_turn).await;
    assert!(blocked_bot["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 2);
}

#[tokio::test]
async fn fallback_model_unavailable_or_unauthorized_silently_returns_none() {
    let return_401 = Arc::new(AtomicBool::new(false));
    let flag_401 = return_401.clone();
    let script = Arc::new(Script::default());
    let mock = mock_ai(script, move |_, request, _| {
        let flag_401 = flag_401.clone();
        async move {
            if is_prediction_request(&request) && flag_401.load(Ordering::SeqCst) {
                return Some(TurnPlan::http_error(HttpErrorSpec::new(
                    401,
                    "authentication_error",
                    "invalid api key",
                )));
            }
            reply(r#"{"suggestion":"Should not appear"}"#)
        }
    })
    .await;

    let external = json!({
        "runtimes": { "claude": false, "codex": true }
    });
    let fx = Boundary::open_with_external(mock, Some(external)).await;

    let session = fx
        .mutate(
            "create",
            json!({
                "title": "codex-unavail",
                "automaticTitle": false,
                "labels": [],
                "tools": [],
                "workspace": { "kind": "directory", "path": fx.ws_path },
                "backend": codex_backend()
            }),
        )
        .await["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let turn_id = commit_completed_executor_run(
        &fx,
        &session,
        "Summarize changes",
        "Hidden thought",
        "External reply ready.",
    )
    .await;

    // (a) Nonexistent connection ID -> silently returns suggestion: None.
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: Some(ModelSelection {
                connection_id: "00000000-0000-4000-8000-000000000000".into(),
                model_id: MODEL.into(),
                service_tier: None,
            }),
        },
    )
    .await;
    let missing_conn = predict(&fx, &session, &turn_id).await;
    assert!(missing_conn["suggestion"].is_null());

    // (b) Existing connection with NO stored credential -> silently returns suggestion: None.
    let catalog_rev = fx.config.catalog().await.expect("catalog").revision;
    let CatalogMutationResult::Committed {
        connection: Some(unauth_conn),
        ..
    } = fx
        .config
        .create_connection(
            serde_json::from_value(json!({
                "expectedCatalogRevision": catalog_rev,
                "connection": {
                    "slug": "unauthenticated-fallback",
                    "name": "Unauthenticated Fallback",
                    "provider": {
                        "packageId": "maka.providers",
                        "entryId": "maka.providers",
                        "scope": "profile",
                        "name": "openai-compatible"
                    },
                    "configuration": { "baseUrl": "http://127.0.0.1:1" },
                    "enabled": true,
                    "enabledModelIds": [MODEL],
                    "modelOverrides": {
                        MODEL: { "contextWindow": 128000, "codeMode": false }
                    }
                }
            }))
            .expect("unauth conn"),
        )
        .await
        .expect("create unauth conn")
    else {
        panic!("expected committed unauthenticated connection");
    };
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: Some(ModelSelection {
                connection_id: unauth_conn.connection_id,
                model_id: MODEL.into(),
                service_tier: None,
            }),
        },
    )
    .await;
    let missing_cred = predict(&fx, &session, &turn_id).await;
    assert!(missing_cred["suggestion"].is_null());

    // (c) Upstream HTTP 401 unauthorized -> silently returns suggestion: None without error.
    return_401.store(true, Ordering::SeqCst);
    set_predictions(
        &fx,
        MessagePredictionSettings {
            enabled: true,
            ordinary_sessions_only: false,
            live_sample_percent: 100.0,
            catch_up_sample_percent: 100.0,
            prompt: None,
            fallback_model: Some(ModelSelection {
                connection_id: fx.connection_id.clone(),
                model_id: MODEL.into(),
                service_tier: None,
            }),
        },
    )
    .await;
    let http_401 = predict(&fx, &session, &turn_id).await;
    assert!(http_401["suggestion"].is_null());
}
