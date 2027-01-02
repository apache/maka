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
use maka_agent_state::{Admission, Change, ContentBlob, Store};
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
    let created = fx
        .mutate(
            "changeMemory",
            json!({
                "kind": "create",
                "content": body,
                "pinned": true
            }),
        )
        .await;
    assert_eq!(created["kind"], "saved", "pin memory failed: {created}");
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

async fn open_baka(fx: &Boundary) -> String {
    fx.mutate(
        "openBaka",
        json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
    )
    .await["sessionId"]
        .as_str()
        .expect("baka session id")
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
        host_root_id: None,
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

fn codex_enabled() -> Value {
    json!({ "runtimes": { "claude": false, "codex": true } })
}

struct ExecutorHistory<'a> {
    store: &'a Store,
    deployment: Uuid,
    workspace: &'a str,
}

async fn seed_executor_history<T>(
    fx: &mut Boundary,
    seed: impl AsyncFnOnce(ExecutorHistory<'_>) -> T,
) -> T {
    fx.reactivate_external_with_seed(
        Some(codex_enabled()),
        async move |store, deployment, workspace| {
            seed(ExecutorHistory {
                store,
                deployment,
                workspace,
            })
            .await
        },
    )
    .await
}

struct ExecutorTaskPlan {
    reasoning_deltas: Vec<String>,
    intermediate_message: Option<(String, String)>,
    output_chunks: Vec<String>,
    message_id: String,
    outcome: Terminal,
    include_final_message: bool,
    include_tool_result: bool,
}

async fn commit_executor_run(
    history: &ExecutorHistory<'_>,
    session: &str,
    user_text: &str,
    origin: Option<MessageOrigin>,
    reply: Option<(&str, &str)>,
) -> String {
    let task = reply.map(|(reasoning, text)| ExecutorTaskPlan {
        reasoning_deltas: vec![reasoning.to_owned()],
        intermediate_message: None,
        output_chunks: vec![text.to_owned()],
        message_id: format!("answer-{}", Uuid::new_v4()),
        outcome: Terminal::Completed,
        include_final_message: true,
        include_tool_result: true,
    });
    commit_executor_run_with_task(
        history,
        session,
        user_text,
        origin,
        Terminal::Completed,
        task,
    )
    .await
}

async fn commit_executor_run_with_task(
    history: &ExecutorHistory<'_>,
    session: &str,
    user_text: &str,
    origin: Option<MessageOrigin>,
    run_terminal: Terminal,
    task_plan: Option<ExecutorTaskPlan>,
) -> String {
    let store = history.store;
    let owner: RunOwner = serde_json::from_value(
        json!({ "deployment": history.deployment, "namespace": [AGENT_KEY] }),
    )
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
        workspace: history.workspace.to_owned(),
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
        host_capabilities: Default::default(),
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
        memory_admission: MemoryAdmission::Disabled,
        memory_projection: None,
        work_facts_delta: None,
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
    if let Some(plan) = task_plan {
        let task = ExternalTaskId::new();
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
        let mut facts = vec![Change::new(Fact::ExternalTaskAdmitted { task }, now)];
        let mut index = 0u64;
        for reasoning in plan.reasoning_deltas {
            facts.push(Change::new(
                Fact::ExternalTaskObserved {
                    task,
                    index,
                    output: ExecutorOutput::ThinkingDelta {
                        message_id: format!("reason-{task}"),
                        text: reasoning,
                    },
                    model_time_ms: None,
                },
                now,
            ));
            index += 1;
        }
        if let Some((mid_id, mid_text)) = plan.intermediate_message {
            facts.push(Change::new(
                Fact::ExternalTaskObserved {
                    task,
                    index,
                    output: ExecutorOutput::OutputDelta {
                        message_id: mid_id,
                        text: mid_text,
                    },
                    model_time_ms: None,
                },
                now,
            ));
            index += 1;
        }
        if plan.include_tool_result {
            facts.push(Change::new(
                Fact::ExternalTaskObserved {
                    task,
                    index,
                    output: ExecutorOutput::ToolResult {
                        tool_call_id: "tool-1".into(),
                        text: "SECRET_EXTERNAL_TOOL_OUTPUT".into(),
                        is_error: false,
                        details: None,
                    },
                    model_time_ms: None,
                },
                now,
            ));
            index += 1;
        }
        for chunk in plan.output_chunks {
            facts.push(Change::new(
                Fact::ExternalTaskObserved {
                    task,
                    index,
                    output: ExecutorOutput::OutputDelta {
                        message_id: plan.message_id.clone(),
                        text: chunk,
                    },
                    model_time_ms: None,
                },
                now,
            ));
            index += 1;
        }
        let end_fact = FactId::new();
        facts.push(Change {
            id: end_fact,
            at: now,
            fact: Fact::ExternalTaskObserved {
                task,
                index,
                output: ExecutorOutput::MessageEnd {
                    message_id: plan.message_id.clone(),
                },
                model_time_ms: None,
            },
        });
        facts.push(Change::new(
            Fact::ExternalTaskClosed {
                task,
                outcome: plan.outcome,
                diagnostic: None,
                final_message: plan.include_final_message.then_some(ExternalFinalMessage {
                    message_id: plan.message_id,
                    end: end_fact,
                }),
            },
            now,
        ));
        facts.push(Change::new(
            Fact::ExternalTaskCleanupObserved {
                task,
                cleanup: maka_plugin_core::operation::OperationCleanup::Confirmed,
            },
            now,
        ));
        for chunk in facts.chunks(512) {
            head = store
                .append(&claim, head, chunk.to_vec(), vec![])
                .await
                .expect("append task")
                .head;
        }
    }
    store
        .append(
            &claim,
            head,
            vec![Change::new(
                Fact::RunTerminated {
                    terminal: run_terminal,
                    diagnostic: None,
                },
                now,
            )],
            vec![],
        )
        .await
        .expect("terminate");
    turn_id
}

#[test]
fn truncate_utf8_bytes_head_and_tail_respect_multibyte_boundaries() {
    let sample = "你好世界🚀🔥abc";
    for limit in 0..=sample.len() + 4 {
        let head = truncate_utf8_bytes(sample, limit);
        assert!(head.len() <= limit, "head limit {limit}: {head:?}");
        assert!(std::str::from_utf8(head.as_bytes()).is_ok());
        let tail = truncate_utf8_bytes_tail(sample, limit);
        assert!(tail.len() <= limit, "tail limit {limit}: {tail:?}");
        assert!(std::str::from_utf8(tail.as_bytes()).is_ok());
    }
    assert_eq!(truncate_utf8_bytes(sample, sample.len()), sample);
    assert_eq!(truncate_utf8_bytes_tail(sample, sample.len()), sample);
    let kept_tail = truncate_utf8_bytes_tail(sample, 10);
    assert!(kept_tail.starts_with('…') && kept_tail.ends_with("🔥abc"));
}

#[test]
fn format_visible_dialogue_keeps_recent_turns_and_assistant_tail() {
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
    assert!(tight.len() <= 40 && tight.contains("assistant-8"));

    let long_assistant = format!("{}CLOSING_FOLLOWUP_QUESTION?", "A".repeat(3_000));
    let dialogue = format_visible_dialogue(
        &[VisibleTurn {
            user: Some("Short user request".into()),
            assistant: Some(long_assistant),
        }],
        MAX_FALLBACK_DIALOGUE_BYTES,
    )
    .unwrap();
    assert!(dialogue.contains("Assistant: …") && dialogue.contains("CLOSING_FOLLOWUP_QUESTION?"));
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
async fn native_with_memory_projection_and_makabaka_uses_visible_dialogue_fallback_and_strips_noise()
 {
    const MEMORY_SENTINEL: &str = "SECRET_MEMORY_PROJECTION_SENTINEL_789";
    const BAKA_THINKING: &str = "SECRET_BAKA_THINKING_NOISE";
    const BAKA_INTERNAL_TEXT: &str = "SECRET_BAKA_INTERNAL_MONOLOGUE";
    const ORDINARY_THINKING: &str = "SECRET_ORDINARY_THINKING_NOISE";

    let ordinary_saw_memory = Arc::new(AtomicBool::new(false));
    let baka_saw_memory = Arc::new(AtomicBool::new(false));
    let ordinary_tool_step = Arc::new(AtomicBool::new(false));
    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let ord_mem = ordinary_saw_memory.clone();
    let baka_mem = baka_saw_memory.clone();
    let ord_tool = ordinary_tool_step.clone();
    let seen = seen_predictions.clone();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
        let ord_mem = ord_mem.clone();
        let baka_mem = baka_mem.clone();
        let ord_tool = ord_tool.clone();
        let seen = seen.clone();
        async move {
            let full = all_request_text(&request);
            if request
                .system_text
                .as_deref()
                .is_some_and(|s| s.contains("long-term personal memory"))
            {
                return reply(r#"{"operations":[]}"#);
            }
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Check production metrics too"}"#);
            }
            if request.tools.iter().any(|t| t.name == "SendUser") {
                if full.contains(MEMORY_SENTINEL) {
                    baka_mem.store(true, Ordering::SeqCst);
                }
                if last_tool(&request).is_some() {
                    return Some(
                        TurnPlan::new()
                            .push_reasoning(BAKA_THINKING)
                            .push_text(BAKA_INTERNAL_TEXT)
                            .with_usage(Usage::new(20, 8))
                            .finish(FinishReason::Stop),
                    );
                }
                return Some(
                    TurnPlan::new()
                        .push_reasoning(BAKA_THINKING)
                        .push_text(BAKA_INTERNAL_TEXT)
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
            if last_tool(&request).is_none()
                && let Some(tool) = request
                    .tools
                    .iter()
                    .find(|t| t.name == "SettingsGet" || t.name == "NoteSearch")
            {
                ord_tool.store(true, Ordering::SeqCst);
                let args = if tool.name == "NoteSearch" {
                    json!({ "query": "test" })
                } else {
                    json!({})
                };
                return Some(
                    TurnPlan::new()
                        .push_reasoning(ORDINARY_THINKING)
                        .push_text("STALE_INTERMEDIATE_NARRATION")
                        .push_tool_call("step-1-tool", &tool.name, args)
                        .with_usage(Usage::new(25, 10))
                        .finish(FinishReason::ToolCalls),
                );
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

    // Ordinary sessions never project Baka memories, so they stay on the original wire-prefix path.
    let ordinary = create_session(&fx, "ordinary-mem", fx.backend(), None).await;
    let ord_turn = send_and_wait(&fx, &ordinary, json!("Did the test suite pass?")).await;
    assert!(!ordinary_saw_memory.load(Ordering::SeqCst));
    assert!(ordinary_tool_step.load(Ordering::SeqCst));
    assert_eq!(
        predict(&fx, &ordinary, &ord_turn).await["suggestion"],
        "Check production metrics too"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        let text = all_request_text(&captured[0]);
        assert!(
            text.contains("Did the test suite pass?")
                && text.contains("Tests are passing locally.")
                && !text.contains(MEMORY_SENTINEL)
        );
    }

    // Baka WITH memory projection uses visible-dialogue fallback and strips memory + internal noise.
    let baka_session = open_baka(&fx).await;
    let baka_turn_mem = send_and_wait(
        &fx,
        &baka_session,
        json!({ "message": "How did the staging deploy go?", "backend": fx.backend() }),
    )
    .await;
    assert!(baka_saw_memory.load(Ordering::SeqCst));
    assert_eq!(
        predict(&fx, &baka_session, &baka_turn_mem).await["suggestion"],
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
            !text.contains(MEMORY_SENTINEL)
                && !text.contains(BAKA_THINKING)
                && !text.contains(BAKA_INTERNAL_TEXT)
                && !text.contains("deploy-msg-1")
        );
    }

    // Baka WITHOUT memory read still uses visible-dialogue fallback and strips noise.
    set_memory_read(&fx, false).await;
    let baka_turn = send_and_wait(
        &fx,
        &baka_session,
        json!({ "message": "Any follow-up alerts?", "backend": fx.backend() }),
    )
    .await;
    assert_eq!(
        predict(&fx, &baka_session, &baka_turn).await["suggestion"],
        "Check production metrics too"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 3);
        assert!(captured[2].tools.is_empty());
        let text = all_request_text(&captured[2]);
        assert!(
            text.contains("Any follow-up alerts?")
                && text.contains("Staging deploy v2.4 is green.")
        );
        assert!(
            !text.contains(MEMORY_SENTINEL)
                && !text.contains(BAKA_THINKING)
                && !text.contains(BAKA_INTERNAL_TEXT)
                && !text.contains("deploy-msg-1")
        );
    }

    enable_predictions(&fx, true, None).await;
    assert!(predict(&fx, &baka_session, &baka_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 3);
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
            if request
                .system_text
                .as_deref()
                .is_some_and(|s| s.contains("long-term personal memory"))
            {
                return reply(r#"{"operations":[]}"#);
            }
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
            let send_user_reply = |id: &str, text: &str, final_input_tokens: u64| {
                if tools_after_last_user(&request) > 0 {
                    return Some(
                        TurnPlan::new()
                            .push_tool_call(format!("{id}-sleep"), "sleep", json!({}))
                            .with_usage(Usage::new(final_input_tokens, 1_000))
                            .finish(FinishReason::ToolCalls),
                    );
                }
                Some(
                    TurnPlan::new()
                        .push_tool_call(
                            id,
                            "SendUser",
                            json!({
                                "discovery": null,
                                "messageId": id,
                                "messages": [{ "text": text }]
                            }),
                        )
                        .with_usage(Usage::new(1_000, 200))
                        .finish(FinishReason::ToolCalls),
                )
            };
            if full.contains("MIDRUN_OVERFLOW_USER_PROMPT") {
                return send_user_reply(
                    "midrun-msg",
                    "Visible answer after mid-run compaction.",
                    1_000,
                );
            }
            if full.contains("Third normal turn") {
                return send_user_reply("third-msg", "Third visible reply.", 1_000);
            }
            // High input usage pushes the next turn over the 128k threshold so it runs an in-run Summary step.
            send_user_reply("first-msg", "First visible reply.", 125_000)
        }
    })
    .await;

    let fx = Boundary::open(mock, true).await;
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

    let session = open_baka(&fx).await;
    let _ = send_and_wait(
        &fx,
        &session,
        json!({ "message": "First normal turn", "backend": fx.backend() }),
    )
    .await;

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
    assert!(text.contains("Third normal turn") && text.contains("Third visible reply."));
    assert!(
        !text.contains("First normal turn")
            && !text.contains("MIDRUN_OVERFLOW_USER_PROMPT")
            && !text.contains(EXPLICIT_COMPACT_SUMMARY)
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

    let mut fx = Boundary::open_baka_with_external(mock, Some(codex_enabled())).await;
    let session = create_session(&fx, "codex-session", codex_backend(), Some(json!([]))).await;
    let baka_session = open_baka(&fx).await;
    let (turn_id, silent_turn) = seed_executor_history(&mut fx, async |history| {
        let turn_id = commit_executor_run(
            &history,
            &session,
            "Please refactor the parser module",
            None,
            Some((EXT_REASONING, EXT_REPLY)),
        )
        .await;
        let silent_turn = commit_executor_run(
            &history,
            &baka_session,
            "Scheduled background check: nothing urgent",
            Some(MessageOrigin::Automation {
                automation_id: "auto-patrol-1".into(),
                title: "Hourly patrol".into(),
            }),
            None,
        )
        .await;
        (turn_id, silent_turn)
    })
    .await;

    enable_predictions(&fx, false, None).await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 0);

    let fallback = ModelSelection {
        host_root_id: None,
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

    assert!(predict(&fx, &baka_session, &silent_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 1);

    let baka_visible_turn = seed_executor_history(&mut fx, async |history| {
        commit_executor_run(
            &history,
            &baka_session,
            "Check deployment health",
            None,
            Some(("hidden", "All healthy.")),
        )
        .await
    })
    .await;
    assert_eq!(
        predict(&fx, &baka_session, &baka_visible_turn).await["suggestion"],
        "Open a PR with the parser refactor"
    );
    assert_eq!(seen_predictions.lock().await.len(), 2);

    enable_predictions(&fx, true, Some(fallback)).await;
    assert!(predict(&fx, &baka_session, &baka_visible_turn).await["suggestion"].is_null());
    assert_eq!(seen_predictions.lock().await.len(), 2);
}

#[tokio::test]
async fn external_executor_handles_high_fact_stream_failed_retries_failed_history_and_baka_patrols()
{
    let seen_predictions = Arc::new(AsyncMutex::new(Vec::<NormalizedRequest>::new()));
    let seen = seen_predictions.clone();
    let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
        let seen = seen.clone();
        async move {
            if is_prediction_request(&request) {
                seen.lock().await.push(request);
                return reply(r#"{"suggestion":"Ship the release"}"#);
            }
            reply("unexpected non-prediction call")
        }
    })
    .await;

    let mut fx = Boundary::open_baka_with_external(mock, Some(codex_enabled())).await;
    enable_predictions(
        &fx,
        false,
        Some(ModelSelection {
            host_root_id: None,
            connection_id: fx.connection_id.clone(),
            model_id: MODEL.into(),
            service_tier: None,
        }),
    )
    .await;

    // 1. Failed historical run must be excluded; >4,500 facts + intermediate message must retain only the final closing tail.
    let session = create_session(&fx, "codex-scale", codex_backend(), Some(json!([]))).await;
    let boundary_turn = seed_executor_history(&mut fx, async |history| {
        let shared_msg_id = "shared-retry-msg".to_owned();
        let _ = commit_executor_run_with_task(
            &history,
            &session,
            "FAILED_HISTORY_USER",
            None,
            Terminal::Failed,
            Some(ExecutorTaskPlan {
                reasoning_deltas: vec![],
                intermediate_message: None,
                output_chunks: vec!["FAILED_HISTORY_REPLY".into()],
                message_id: shared_msg_id.clone(),
                outcome: Terminal::Failed,
                include_final_message: false,
                include_tool_result: false,
            }),
        )
        .await;

        let mut output_chunks: Vec<String> = (0..120)
            .map(|i| format!("chunk-{i:03}: {} ", "x".repeat(20)))
            .collect();
        output_chunks.push("FINAL_TAIL_QUESTION: Should we ship?".into());
        commit_executor_run_with_task(
            &history,
            &session,
            "Run the large refactor",
            None,
            Terminal::Completed,
            Some(ExecutorTaskPlan {
                reasoning_deltas: (0..4_500).map(|_| "r".to_owned()).collect(),
                intermediate_message: Some((
                    "mid-step-msg".into(),
                    "STALE_EXTERNAL_INTERMEDIATE_STEP".into(),
                )),
                output_chunks,
                message_id: shared_msg_id,
                outcome: Terminal::Completed,
                include_final_message: true,
                include_tool_result: false,
            }),
        )
        .await
    })
    .await;

    assert_eq!(
        predict(&fx, &session, &boundary_turn).await["suggestion"],
        "Ship the release"
    );
    {
        let captured = seen_predictions.lock().await;
        assert_eq!(captured.len(), 1);
        let text = all_request_text(&captured[0]);
        assert!(
            text.contains("Run the large refactor")
                && text.contains("FINAL_TAIL_QUESTION: Should we ship?")
        );
        assert!(
            !text.contains("FAILED_HISTORY_USER")
                && !text.contains("FAILED_HISTORY_REPLY")
                && !text.contains("STALE_EXTERNAL_INTERMEDIATE_STEP")
        );
    }

    // 2. MakaBaka with 30 silent patrols (> old 24-run cap) still recovers the prior visible user turn.
    let baka_session = open_baka(&fx).await;
    let followup_turn = seed_executor_history(&mut fx, async |history| {
        let _ = commit_executor_run(
            &history,
            &baka_session,
            "PRIOR_VISIBLE_BAKA_TOPIC",
            None,
            None,
        )
        .await;
        for i in 0..30 {
            let _ = commit_executor_run(
                &history,
                &baka_session,
                &format!("SILENT_PATROL_{i}"),
                Some(MessageOrigin::Automation {
                    automation_id: format!("auto-{i}"),
                    title: "Patrol".into(),
                }),
                None,
            )
            .await;
        }
        commit_executor_run(&history, &baka_session, "Any update on that?", None, None).await
    })
    .await;
    assert_eq!(
        predict(&fx, &baka_session, &followup_turn).await["suggestion"],
        "Ship the release"
    );
    let captured = seen_predictions.lock().await;
    assert_eq!(captured.len(), 2);
    let baka_text = all_request_text(&captured[1]);
    assert!(
        baka_text.contains("PRIOR_VISIBLE_BAKA_TOPIC") && baka_text.contains("Any update on that?")
    );
    assert!(!baka_text.contains("SILENT_PATROL_"));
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

    let mut fx = Boundary::open_with_external(mock, Some(codex_enabled())).await;
    let session = create_session(&fx, "codex-unavail", codex_backend(), Some(json!([]))).await;
    let turn_id = seed_executor_history(&mut fx, async |history| {
        commit_executor_run(
            &history,
            &session,
            "Summarize changes",
            None,
            Some(("Hidden", "External reply.")),
        )
        .await
    })
    .await;

    enable_predictions(
        &fx,
        false,
        Some(ModelSelection {
            host_root_id: None,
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
                        "packageId": "maka.codex",
                        "entryId": "maka.codex",
                        "scope": "profile",
                        "name": "chatgpt"
                    },
                    "configuration": { "baseUrl": "https://chatgpt.com/backend-api/codex" },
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
    let unauth_selection = ModelSelection {
        host_root_id: None,
        connection_id: unauth_conn.connection_id,
        model_id: MODEL.into(),
        service_tier: None,
    };
    assert!(
        matches!(
            crate::model::Source::select(
                fx.owner.configuration.clone(),
                fx.owner.catalog.clone(),
                fx.owner.credentials.clone(),
                unauth_selection.clone(),
                None,
                session.clone(),
                fx.owner.revision.clone(),
            )
            .await,
            Err(RunError::AuthenticationRequired)
        ),
        "unauthenticated chatgpt fallback must fail with RunError::AuthenticationRequired"
    );
    enable_predictions(&fx, false, Some(unauth_selection)).await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());

    return_401.store(true, Ordering::SeqCst);
    enable_predictions(
        &fx,
        false,
        Some(ModelSelection {
            host_root_id: None,
            connection_id: fx.connection_id.clone(),
            model_id: MODEL.into(),
            service_tier: None,
        }),
    )
    .await;
    assert!(predict(&fx, &session, &turn_id).await["suggestion"].is_null());
}

#[tokio::test]
async fn realtime_external_baka_trims_without_inference() {
    use crate::owner::realtime::{Boundary as CallBoundary, FinalSpeech, Host};
    use maka_agent_facts::durable::{FactId, UnixMillis};
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), |_, _, _| async { reply("unexpected") }).await;
    let mut fx = Boundary::open_baka_with_external(mock, Some(codex_enabled())).await;
    let session = open_baka(&fx).await;
    seed_executor_history(&mut fx, async |history| {
        commit_executor_run(&history, &session, "external", None, None).await
    })
    .await;
    let scope = maka_capabilities::call::Issuer::default()
        .issue(
            maka_capabilities::call::Identity::Native,
            tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
    let mut call = Host(Arc::downgrade(&fx.owner))
        .open(&scope, "minicpm".into(), "o5".into())
        .await
        .unwrap();
    let speech = FinalSpeech::User {
        text: format!("{}last", "甲乙".repeat(2500)),
        backchannel: false,
    };
    call.finalize(FactId::new(), UnixMillis(10), speech, false)
        .await
        .unwrap();
    let first = call
        .project(
            "window",
            CallBoundary::Open {
                effective_limit_tokens: Some(16_384),
            },
            &[],
        )
        .await
        .unwrap();
    let second = call
        .project(
            "window",
            CallBoundary::Prewarm {
                effective_limit_tokens: Some(16_384),
            },
            &[],
        )
        .await
        .unwrap();
    assert_eq!(first.bootstrap, second.bootstrap);
    assert!(first.bootstrap.recent.last().unwrap().ends_with("last"));
    assert!(!first.bootstrap.digest.contains("甲乙"));
    assert!(first.bootstrap.digest.len() <= 7200);
    assert!(first.refresh.is_none() && second.refresh.is_none());
    assert_eq!(script.calls.load(Ordering::SeqCst), 0);
    call.close().await.unwrap();
    fx.shutdown().await;
}
