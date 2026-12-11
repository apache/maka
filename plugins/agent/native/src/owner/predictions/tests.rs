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
        BackendSpec, Budget, ExternalFinalMessage, ExternalTaskId, Fact, FactId, RecordedFact,
        RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION, Terminal, Trigger, UnixMillis,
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
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

fn all_request_text(req: &NormalizedRequest) -> String {
    let mut out = req.system_text.clone().unwrap_or_default();
    for msg in &req.messages {
        out.push('\n');
        out.push_str(&msg.text);
    }
    out
}

fn is_prediction_request(req: &NormalizedRequest) -> bool {
    all_request_text(req).contains(r#""properties":{"suggestion""#)
}

async fn enable_predictions(
    fx: &Boundary,
    ordinary_sessions_only: bool,
    fallback_model: Option<ModelSelection>,
) {
    let rev = fx.policy().await.revision;
    let settings = MessagePredictionSettings {
        enabled: true,
        ordinary_sessions_only,
        live_sample_percent: 100.0,
        catch_up_sample_percent: 100.0,
        prompt: None,
        fallback_model,
    };
    assert!(matches!(
        fx.config
            .set_message_predictions(rev, settings)
            .await
            .expect("set predictions"),
        RuntimePolicyMutationResult::Committed { .. }
    ));
}

async fn set_memory_read(fx: &Boundary, agent_read_enabled: bool) {
    let rev = fx.policy().await.revision;
    assert!(matches!(
        fx.config
            .set_memory(
                rev,
                MemoryPolicy {
                    enabled: true,
                    agent_read_enabled
                }
            )
            .await
            .expect("set memory"),
        RuntimePolicyMutationResult::Committed { .. }
    ));
}

async fn seed_pinned_memory(fx: &Boundary, body: &str) {
    set_memory_read(fx, true).await;
    let metadata =
        serde_json::to_value(maka_agent_facts::memory::MemoryMetadata::default()).unwrap();
    let created = fx
        .mutate(
            "changeMemory",
            json!({
                "scope": { "kind": "personal" },
                "edit": { "kind": "create", "body": body, "metadata": metadata },
                "resolution": null
            }),
        )
        .await;
    let id = created["record"]["id"]
        .as_str()
        .or_else(|| created["id"].as_str())
        .expect("memory id");
    let rev = created["record"]["revision"]
        .as_u64()
        .or_else(|| created["revision"].as_u64())
        .unwrap_or(1);
    let pinned = fx
        .mutate(
            "changeMemory",
            json!({
                "scope": { "kind": "personal" },
                "edit": { "kind": "set_always", "id": id, "expectedRevision": rev, "always": true },
                "resolution": null
            }),
        )
        .await;
    assert!(
        pinned.get("record").is_some() || pinned.get("id").is_some(),
        "{pinned}"
    );
}

async fn create_session(
    fx: &Boundary,
    title: &str,
    backend: Value,
    tools: Option<Value>,
) -> String {
    let mut payload = json!({
        "title": title,
        "automaticTitle": false,
        "labels": [],
        "workspace": { "kind": "directory", "path": fx.ws_path },
        "backend": backend
    });
    if let Some(tools) = tools {
        payload["tools"] = tools;
    }
    fx.mutate("create", payload).await["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned()
}

async fn open_bot(fx: &Boundary) -> String {
    fx.mutate(
        "openBot",
        json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
    )
    .await["sessionId"]
        .as_str()
        .expect("bot session id")
        .to_owned()
}

async fn send_and_wait(fx: &Boundary, session: &str, payload: Value) -> String {
    let sent = fx.send(session, payload).await;
    fx.wait_done(session, &sent).await;
    fx.wait_idle(session).await;
    last_completed_turn(fx, session).await
}

async fn predict(fx: &Boundary, session: &str, turn_id: &str) -> Value {
    fx.mutate(
        "predictNextMessage",
        json!({ "sessionId": session, "expectedTurnId": turn_id, "trigger": "live" }),
    )
    .await
}

async fn last_completed_turn(fx: &Boundary, session: &str) -> String {
    fx.query("observe", json!({ "sessionId": session })).await["lastCompletedTurnId"]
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
    json!({ "kind": "executor", "selection": codex_selection() })
}

async fn commit_executor_run(
    fx: &Boundary,
    session: &str,
    user_text: &str,
    origin: Option<MessageOrigin>,
    reply: Option<(&str, &str)>,
) -> String {
    let data = fx.root_store().data_writer().expect("data writer");
    let store =
        AgentStore::new(data.clone(), DriverDomain::new(data).expect("domain")).expect("store");
    let owner: RunOwner =
        serde_json::from_value(json!({ "deployment": fx.deployment, "namespace": [AGENT_KEY] }))
            .expect("run owner");
    let empty = ContentBlob::json(&json!({})).unwrap();
    let descriptor = ContentBlob::json(&json!({
        "selection": codex_selection(),
        "import": "external",
        "member": 0,
        "basis": "test"
    }))
    .unwrap();
    let input_msg = MessageInput::from(user_text.to_owned());
    let message_id = format!("m-{}", Uuid::new_v4());
    let source = RootSourceMessage {
        message: DeliveredMessage {
            message_id: message_id.clone(),
            submitted_content_digest: input_msg.content_digest().unwrap(),
            content: input_msg.clone(),
            origin,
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
    let mut head = store
        .admit(Admission::with_identity(
            run,
            spec,
            now,
            vec![input_blob, empty.clone(), descriptor],
        ))
        .await
        .expect("admit")
        .head;
    let claim = store.claim(run).await.expect("claim");
    let mut facts = Vec::new();
    if let Some((reasoning_text, reply_text)) = reply {
        let task = ExternalTaskId::new();
        let answer_id = format!("answer-{run}");
        let end_fact = FactId::new();
        // Prepare live_workspace in a separate batch so ExternalTaskClosed does not require staged publication.
        head = store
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
            .expect("prepare")
            .head;
        facts.extend([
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
        ]);
    }
    facts.push(Change::new(
        Fact::RunTerminated {
            terminal: Terminal::Completed,
            diagnostic: None,
        },
        now,
    ));
    store
        .append(&claim, head, facts, vec![])
        .await
        .expect("append");
    drop(claim);
    fx.wait_idle(session).await;
    turn_id
}

fn history_item(sequence: u64, run: RunId, fact: Fact) -> HistoryItem {
    HistoryItem {
        sequence,
        admission_sequence: 1,
        scope: maka_agent_state::session_history::HistoryScope {
            step: None,
            attempt: None,
        },
        recorded: RecordedFact {
            schema_version: SCHEMA_VERSION,
            run,
            revision: sequence,
            id: FactId::new(),
            at: UnixMillis(1_700_000_000_000 + sequence as i64),
            fact,
        },
    }
}

#[test]
fn truncate_utf8_bytes_respects_multibyte_char_boundaries() {
    let sample = "你好世界🚀🔥abc";
    for limit in 0..=sample.len() + 4 {
        let truncated = truncate_utf8_bytes(sample, limit);
        assert!(truncated.len() <= limit, "limit {limit}: {truncated:?}");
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
    assert!(!full.contains("user-1") && !full.contains("user-2"));
    assert!(full.contains("user-3") && full.contains("assistant-8"));
    assert!(full.find("user-3").unwrap() < full.find("user-8").unwrap());

    let tight = format_visible_dialogue(&turns, 40).unwrap();
    assert!(tight.len() <= 40 && tight.contains("user-8"));
}

#[test]
fn extract_ordinary_executor_reply_isolates_tasks_and_drops_failed_retries() {
    let run = RunId::new();
    let failed_task = ExternalTaskId::new();
    let ok_task = ExternalTaskId::new();
    let msg_id = "msg-1".to_owned();
    let base = vec![
        history_item(
            1,
            run,
            Fact::ExternalTaskObserved {
                task: failed_task,
                index: 0,
                output: ExecutorOutput::OutputDelta {
                    message_id: msg_id.clone(),
                    text: "FAILED_PARTIAL_FRAGMENT ".into(),
                },
                model_time_ms: None,
            },
        ),
        history_item(
            2,
            run,
            Fact::ExternalTaskClosed {
                task: failed_task,
                outcome: Terminal::Failed,
                diagnostic: Some("transient error".into()),
                final_message: None,
            },
        ),
        history_item(
            3,
            run,
            Fact::ExternalTaskObserved {
                task: ok_task,
                index: 0,
                output: ExecutorOutput::OutputDelta {
                    message_id: msg_id.clone(),
                    text: "Completed retry reply.".into(),
                },
                model_time_ms: None,
            },
        ),
    ];

    let mut with_final = base.clone();
    with_final.push(history_item(
        4,
        run,
        Fact::ExternalTaskClosed {
            task: ok_task,
            outcome: Terminal::Completed,
            diagnostic: None,
            final_message: Some(ExternalFinalMessage {
                message_id: msg_id,
                end: FactId::new(),
            }),
        },
    ));
    assert_eq!(
        extract_ordinary_executor_reply(&with_final).as_deref(),
        Some("Completed retry reply.")
    );

    let mut without_final = base.clone();
    without_final.push(history_item(
        4,
        run,
        Fact::ExternalTaskClosed {
            task: ok_task,
            outcome: Terminal::Completed,
            diagnostic: None,
            final_message: None,
        },
    ));
    assert_eq!(
        extract_ordinary_executor_reply(&without_final).as_deref(),
        Some("Completed retry reply.")
    );
    assert_eq!(extract_ordinary_executor_reply(&base[..2]), None);
}

#[tokio::test]
async fn native_without_memory_projection_keeps_original_wire_prefix_fast_path() {
    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let seen = seen_predictions.clone();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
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
    enable_predictions(&fx, false, None).await;

    let session = fx
        .create_session_with_tools("fast-path", &["SessionCreate"])
        .await;
    let turn_id = send_and_wait(&fx, &session, json!("Update the config parser")).await;
    assert_eq!(
        predict(&fx, &session, &turn_id).await["suggestion"],
        "Run the unit tests next"
    );

    let captured = seen_predictions.lock().await;
    assert_eq!(captured.len(), 1);
    assert!(
        !captured[0].tools.is_empty(),
        "fast path must keep original wire-prefix tools"
    );
    let body = all_request_text(&captured[0]);
    assert!(
        body.contains("Update the config parser") && body.contains("I updated the config parser.")
    );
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
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
        let ord_mem = ord_mem.clone();
        let seen = seen.clone();
        async move {
            let full = all_request_text(&request);
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Check production metrics too"}"#);
            }
            if request.tools.iter().any(|t| t.name == "SendUser") {
                if last_tool(&request).is_some() {
                    return Some(
                        TurnPlan::new()
                            .push_reasoning(BOT_THINKING)
                            .push_text(BOT_INTERNAL_TEXT)
                            .with_usage(Usage::new(20, 8))
                            .finish(FinishReason::Stop),
                    );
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
    seed_pinned_memory(&fx, MEMORY_SENTINEL).await;
    enable_predictions(&fx, false, None).await;

    let ordinary = create_session(&fx, "ordinary-mem", fx.backend(), None).await;
    let ord_turn = send_and_wait(&fx, &ordinary, json!("Did the test suite pass?")).await;
    assert!(ordinary_saw_memory.load(Ordering::SeqCst));
    assert_eq!(
        predict(&fx, &ordinary, &ord_turn).await["suggestion"],
        "Check production metrics too"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        assert!(captured[0].tools.is_empty());
        let text = all_request_text(&captured[0]);
        assert!(
            text.contains("Did the test suite pass?")
                && text.contains("Tests are passing locally.")
        );
        assert!(!text.contains(MEMORY_SENTINEL) && !text.contains(ORDINARY_THINKING));
    }

    set_memory_read(&fx, false).await;
    let bot_session = open_bot(&fx).await;
    let bot_turn = send_and_wait(
        &fx,
        &bot_session,
        json!({ "message": "How did the staging deploy go?", "backend": fx.backend() }),
    )
    .await;
    assert_eq!(
        predict(&fx, &bot_session, &bot_turn).await["suggestion"],
        "Check production metrics too"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 2);
        assert!(captured[1].tools.is_empty());
        let text = all_request_text(&captured[1]);
        assert!(
            text.contains("How did the staging deploy go?")
                && text.contains("Staging deploy v2.4 is green.")
        );
        assert!(
            !text.contains(BOT_THINKING)
                && !text.contains(BOT_INTERNAL_TEXT)
                && !text.contains("deploy-msg-1")
        );
    }

    enable_predictions(&fx, true, None).await;
    assert!(predict(&fx, &bot_session, &bot_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 2);
}

#[tokio::test]
async fn compaction_summary_and_context_compact_runs_never_leak_into_predictions() {
    const MEMORY_SENTINEL: &str = "SECRET_MEMORY_FOR_COMPACT_TEST";
    const EXPLICIT_COMPACT_SUMMARY: &str = "SECRET_EXPLICIT_COMPACT_SUMMARY_XYZ";
    const MIDRUN_COMPACT_SUMMARY: &str = "SECRET_MIDRUN_OVERFLOW_SUMMARY_XYZ";

    let summary_calls = Arc::new(AtomicUsize::new(0));
    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let summaries = summary_calls.clone();
    let seen = seen_predictions.clone();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
        let summaries = summaries.clone();
        let seen = seen.clone();
        async move {
            let full = all_request_text(&request);
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Verify the deployment logs"}"#);
            }
            if full.contains("EXPLICIT_COMPACT_PROMPT_MARKER") {
                summaries.fetch_add(1, Ordering::SeqCst);
                return reply(EXPLICIT_COMPACT_SUMMARY);
            }
            if full.contains("MIDRUN_COMPACT_PROMPT_MARKER") {
                summaries.fetch_add(1, Ordering::SeqCst);
                return reply(MIDRUN_COMPACT_SUMMARY);
            }
            if full.contains("MIDRUN_OVERFLOW_USER_PROMPT") {
                return reply("Visible answer after mid-run compaction.");
            }
            if full.contains("Third normal turn") {
                return reply("Third visible reply.");
            }
            // High input usage pushes the next turn over the 128k threshold so it runs an in-run Summary step.
            Some(
                TurnPlan::new()
                    .push_text("First visible reply.")
                    .with_usage(Usage::new(125_000, 1_000))
                    .finish(FinishReason::Stop),
            )
        }
    })
    .await;

    let fx = Boundary::open(mock, false).await;
    seed_pinned_memory(&fx, MEMORY_SENTINEL).await;
    let rev = fx.policy().await.revision;
    assert!(matches!(
        fx.config
            .set_compaction_prompt(rev, Some("MIDRUN_COMPACT_PROMPT_MARKER".into()))
            .await
            .expect("set compaction prompt"),
        RuntimePolicyMutationResult::Committed { .. }
    ));
    enable_predictions(&fx, false, None).await;

    let session = create_session(&fx, "compact-privacy", fx.backend(), None).await;
    let _ = send_and_wait(&fx, &session, json!("First normal turn")).await;

    let overflow_turn = send_and_wait(&fx, &session, json!("MIDRUN_OVERFLOW_USER_PROMPT")).await;
    assert_eq!(summary_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        predict(&fx, &session, &overflow_turn).await["suggestion"],
        "Verify the deployment logs"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        let text = all_request_text(&captured[0]);
        assert!(
            text.contains("MIDRUN_OVERFLOW_USER_PROMPT")
                && text.contains("Visible answer after mid-run compaction.")
        );
        assert!(!text.contains(MIDRUN_COMPACT_SUMMARY));
    }

    let compacted = fx
        .mutate(
            "compact",
            json!({
                "sessionId": session,
                "model": { "connectionId": fx.connection_id, "modelId": MODEL },
                "thinkingLevel": null,
                "prompt": "EXPLICIT_COMPACT_PROMPT_MARKER"
            }),
        )
        .await;
    assert_eq!(compacted["kind"], "started", "{compacted}");
    fx.wait_idle(&session).await;
    assert_eq!(summary_calls.load(Ordering::SeqCst), 2);

    let compact_turn = last_completed_turn(&fx, &session).await;
    assert!(predict(&fx, &session, &compact_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 1);

    let turn3 = send_and_wait(&fx, &session, json!("Third normal turn")).await;
    assert_eq!(
        predict(&fx, &session, &turn3).await["suggestion"],
        "Verify the deployment logs"
    );
    let captured = seen_predictions.lock().await;
    assert_eq!(captured.len(), 2);
    let text = all_request_text(&captured[1]);
    assert!(
        text.contains("First normal turn")
            && text.contains("Third normal turn")
            && text.contains("Third visible reply.")
    );
    assert!(
        !text.contains(EXPLICIT_COMPACT_SUMMARY)
            && !text.contains(MIDRUN_COMPACT_SUMMARY)
            && !text.contains(MEMORY_SENTINEL)
    );
}

#[tokio::test]
async fn external_executor_predictions_respect_fallback_model_and_ordinary_sessions_only() {
    const EXT_REASONING: &str = "SECRET_EXTERNAL_CODEX_REASONING";
    const EXT_REPLY: &str = "Refactored the parser and verified all tests.";

    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let seen = seen_predictions.clone();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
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

    let fx = Boundary::open_bot_with_external(
        mock,
        Some(json!({ "runtimes": { "claude": false, "codex": true } })),
    )
    .await;
    let session = create_session(&fx, "codex-session", codex_backend(), Some(json!([]))).await;
    let turn_id = commit_executor_run(
        &fx,
        &session,
        "Please refactor the parser module",
        None,
        Some((EXT_REASONING, EXT_REPLY)),
    )
    .await;

    enable_predictions(&fx, false, None).await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 0);

    let fallback = ModelSelection {
        connection_id: fx.connection_id.clone(),
        model_id: MODEL.into(),
        service_tier: None,
    };
    enable_predictions(&fx, false, Some(fallback.clone())).await;
    assert_eq!(
        predict(&fx, &session, &turn_id).await["suggestion"],
        "Open a PR with the parser refactor"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        assert!(captured[0].tools.is_empty());
        let text = all_request_text(&captured[0]);
        assert!(text.contains("Please refactor the parser module") && text.contains(EXT_REPLY));
        assert!(!text.contains(EXT_REASONING) && !text.contains("SECRET_EXTERNAL_TOOL_OUTPUT"));
    }

    let bot_session = open_bot(&fx).await;
    let silent_turn = commit_executor_run(
        &fx,
        &bot_session,
        "Scheduled background check: nothing urgent",
        Some(MessageOrigin::Automation {
            automation_id: "auto-patrol-1".into(),
            title: "Hourly patrol".into(),
        }),
        None,
    )
    .await;
    assert!(predict(&fx, &bot_session, &silent_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 1);

    let bot_visible_turn = commit_executor_run(
        &fx,
        &bot_session,
        "Check deployment health",
        None,
        Some(("hidden", "All healthy.")),
    )
    .await;
    assert_eq!(
        predict(&fx, &bot_session, &bot_visible_turn).await["suggestion"],
        "Open a PR with the parser refactor"
    );
    assert_eq!(seen_predictions.lock().await.len(), 2);

    enable_predictions(&fx, true, Some(fallback)).await;
    assert!(predict(&fx, &bot_session, &bot_visible_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 2);
}

#[tokio::test]
async fn fallback_model_unavailable_or_unauthorized_silently_returns_none() {
    let return_401 = Arc::new(AtomicBool::new(false));
    let flag_401 = return_401.clone();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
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

    let fx = Boundary::open_with_external(
        mock,
        Some(json!({ "runtimes": { "claude": false, "codex": true } })),
    )
    .await;
    let session = create_session(&fx, "codex-unavail", codex_backend(), Some(json!([]))).await;
    let turn_id = commit_executor_run(
        &fx,
        &session,
        "Summarize changes",
        None,
        Some(("Hidden", "External reply.")),
    )
    .await;

    enable_predictions(
        &fx,
        false,
        Some(ModelSelection {
            connection_id: "00000000-0000-4000-8000-000000000000".into(),
            model_id: MODEL.into(),
            service_tier: None,
        }),
    )
    .await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());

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
                    "modelOverrides": { MODEL: { "contextWindow": 128000, "codeMode": false } }
                }
            }))
            .expect("unauth conn"),
        )
        .await
        .expect("create unauth conn")
    else {
        panic!("expected committed unauthenticated connection");
    };
    enable_predictions(
        &fx,
        false,
        Some(ModelSelection {
            connection_id: unauth_conn.connection_id,
            model_id: MODEL.into(),
            service_tier: None,
        }),
    )
    .await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());

    return_401.store(true, Ordering::SeqCst);
    enable_predictions(
        &fx,
        false,
        Some(ModelSelection {
            connection_id: fx.connection_id.clone(),
            model_id: MODEL.into(),
            service_tier: None,
        }),
    )
    .await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());
}
