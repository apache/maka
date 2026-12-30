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

//! Protected Layer-1 state-machine invariants for `maka-agent-engine::reconcile`.
//!
//! Model-checks `RunView::apply` atomicity and `reconcile::next`, `budget_exhausted`,
//! and `output_limit_exhausted` across multi-step durable `Fact` sequences and `Live` work sets.

use super::*;
use maka_agent_facts::{
    accounting::Outcome,
    cells::{CellEvent, CellVmBinding, SessionPublication},
    context::ModelPurpose,
    durable::{Terminal, ToolDecision, ToolDisplay},
    execution::ModelBinding,
    model::{ModelFinishReason, ModelToolCall, ToolInput},
    tools::ToolSemantics,
};
use maka_agent_state::ContentBlob;
use maka_plugin_core::{composition::InstanceId, operation::OperationCleanup};
use maka_sandbox::workspace::{BindingStamp, PermissionBasis};
use proptest::prelude::*;
use std::collections::BTreeMap;
use uuid::Uuid;

fn policy_view(tokens: Option<u64>) -> RunView {
    let source = ContentBlob::new(Vec::new()).reference().clone();
    RunView::admitted(
        RunId::new(),
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: "cell-policy".into(),
            owner: RunOwner {
                deployment: Uuid::new_v4(),
                namespace: InstanceId(vec![Uuid::new_v4()]),
            },
            turn_id: "cell-policy-turn".into(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: "original-message".into(),
            },
            workspace: "/".into(),
            permission_basis: PermissionBasis {
                boundary_revision: 0,
                binding: BindingStamp {
                    id: Uuid::new_v4(),
                    permission_epoch: 0,
                },
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            host_capabilities: Default::default(),
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: BackendSpec::Model {
                binding: ModelBinding {
                    host_root_id: None,
                    connection_id: "policy".into(),
                    connection_slug: "policy".into(),
                    model: "policy".into(),
                },
                descriptor: source.clone(),
            },
            collaboration: Default::default(),
            language: Default::default(),
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            automatic_memory_epoch: None,
            memory_admission: Default::default(),
            memory_projection: None,
            work_facts_delta: None,
            system_prompt: source.clone(),
            tool_selection: source.clone(),
            input: source.clone(),
            budget: Budget {
                tokens,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        },
    )
    .unwrap()
}

fn apply_policy_fact(view: &mut RunView, fact: Fact) {
    let recorded = RecordedFact {
        schema_version: SCHEMA_VERSION,
        id: FactId::new(),
        run: view.run,
        revision: view.revision + 1,
        at: UnixMillis(1),
        fact,
    };
    view.apply(&recorded).unwrap();
}

fn try_model_closure(
    view: &mut RunView,
    purpose: ModelPurpose,
    finish_reason: ModelFinishReason,
    outcome: Outcome,
    with_tool: bool,
) -> Option<(RequestSpec, ModelAttemptId)> {
    let mut trial = view.clone();
    let source = trial.spec.input.clone();
    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let binding = match &trial.spec.backend {
        BackendSpec::Model { binding, .. } => binding.clone(),
        _ => unreachable!(),
    };
    let request = RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: maka_agent_facts::composition::RequestComposition {
            surface: source.clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: source.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: source.clone(),
        source_digest: source.digest.clone(),
        effective_source_digest: source.digest.clone(),
        provenance: source.clone(),
        tool_contracts: None,
        projection: None,
        adjudications: Vec::new(),
        steering: Vec::new(),
        request: source.clone(),
        protocol: "policy".into(),
        protocol_version: 1,
        recovery_contract: source.clone(),
        request_contents: Vec::new(),
        accounting: maka_agent_facts::accounting::ModelEvidence {
            model_id: binding.model.clone(),
            binding,
            purpose,
            quote: None,
        },
    };
    let encoded = ContentBlob::json(&request).unwrap();
    let mut facts = vec![
        Fact::StepPrepared {
            step,
            request: encoded.reference().clone(),
            adjudications: Vec::new(),
        },
        Fact::ModelAttemptPrepared { attempt, step },
        Fact::ModelAttemptAdmitted {
            attempt,
            upstream: serde_json::Value::Null,
        },
    ];
    if with_tool {
        facts.push(Fact::ModelObserved {
            attempt,
            index: 0,
            continuation: None,
            part: maka_agent_facts::model::ModelPart::ToolCall {
                call: ModelToolCall {
                    id: "continuation".into(),
                    name: "candidate".into(),
                    input: ToolInput::Json(serde_json::Value::Null),
                    provider_options: None,
                    provider_executed: false,
                },
            },
        });
    }
    let protocol = serde_json::to_value(ModelClosureProtocol {
        model_time_ms: None,
        finish_reason,
        provider_options: None,
        cache_read_reported: None,
        response_id: None,
        model: None,
        timestamp: None,
        compaction: None,
        summary: None,
    })
    .unwrap();
    facts.push(Fact::ModelClosed {
        attempt,
        outcome,
        diagnostic: None,
        usage: maka_agent_facts::model::ModelUsage {
            input_tokens: Some(100),
            output_tokens: Some(10),
            ..Default::default()
        },
        protocol,
    });
    facts.push(Fact::ModelCleanupObserved {
        attempt,
        cleanup: OperationCleanup::Confirmed,
    });
    for fact in facts {
        if !try_apply_fact(&mut trial, fact) {
            return None;
        }
    }
    *view = trial;
    Some((request, attempt))
}

fn model_closure(
    mut view: RunView,
    purpose: ModelPurpose,
    finish_reason: ModelFinishReason,
    outcome: Outcome,
    with_tool: bool,
) -> (RunView, RequestSpec, ModelAttemptId) {
    let (request, attempt) =
        try_model_closure(&mut view, purpose, finish_reason, outcome, with_tool)
            .expect("legal model closure");
    (view, request, attempt)
}

fn action_signature(action: &Action) -> String {
    match action {
        Action::Prepare(p) => format!("Prepare({p:?})"),
        Action::PrepareProactiveSummary => "PrepareProactiveSummary".into(),
        Action::ObserveCell(c) => format!("ObserveCell({c:?})"),
        Action::AcceptCellFinal(c) => format!("AcceptCellFinal({c:?})"),
        Action::ReportCellInterruption(c) => format!("ReportCellInterruption({c:?})"),
        Action::Compact(m) => format!("Compact({m:?})"),
        Action::AdoptCandidate(o) => format!("AdoptCandidate({o:?})"),
        Action::PreparePublication(p) => format!("PreparePublication({p:?})"),
        Action::ValidatePublication(p) => format!("ValidatePublication({p:?})"),
        Action::LookupPublication(p) => format!("LookupPublication({p:?})"),
        Action::ObservePublication(p, _) => format!("ObservePublication({p:?})"),
        Action::AbandonPublication(p) => format!("AbandonPublication({p:?})"),
        Action::PrepareExternal(e) => format!("PrepareExternal({e:?})"),
        Action::StartExternal(e) => format!("StartExternal({e:?})"),
        Action::ObserveExternal(e, _) => format!("ObserveExternal({e:?})"),
        Action::Attempt(s) => format!("Attempt({s:?})"),
        Action::Start(m) => format!("Start({m:?})"),
        Action::Assess(m) => format!("Assess({m:?})"),
        Action::ObserveModel(m, _) => format!("ObserveModel({m:?})"),
        Action::Interrupt(m, _) => format!("Interrupt({m:?})"),
        Action::CancelModel(m) => format!("CancelModel({m:?})"),
        Action::Decide(k) => format!("Decide({k:?})"),
        Action::Lookup(k) => format!("Lookup({k:?})"),
        Action::Observe(k) => format!("Observe({k:?})"),
        Action::Reject(k, _) => format!("Reject({k:?})"),
        Action::Accept(k, _) => format!("Accept({k:?})"),
        Action::ChargeRetry(s, _) => format!("ChargeRetry({s:?})"),
        Action::SelectTransport(s, _) => format!("SelectTransport({s:?})"),
        Action::Wait(w, _) => format!("Wait({w:?})"),
        Action::Satisfy(w) => format!("Satisfy({w:?})"),
        Action::CancelWait(w) => format!("CancelWait({w:?})"),
        Action::Block(b) => format!("Block({b:?})"),
        Action::Terminate(t) => format!("Terminate({t:?})"),
        Action::Idle => "Idle".into(),
    }
}

#[derive(Clone, Debug)]
enum ModelOp {
    ChargeBudget(u64),
    MainClosure {
        finish: u8,
        outcome: u8,
        with_tool: bool,
    },
    AdmitLatestTool,
    StartCellForLatestTool,
    ToggleToolBusy,
    ToggleCellBusy,
    ClearLive,
    TerminateRun,
}

fn model_op_strategy() -> impl Strategy<Value = ModelOp> {
    prop_oneof![
        (1u64..150u64).prop_map(ModelOp::ChargeBudget),
        (0u8..3u8, 0u8..4u8, any::<bool>()).prop_map(|(finish, outcome, with_tool)| {
            ModelOp::MainClosure {
                finish,
                outcome,
                with_tool,
            }
        }),
        Just(ModelOp::AdmitLatestTool),
        Just(ModelOp::StartCellForLatestTool),
        Just(ModelOp::ToggleToolBusy),
        Just(ModelOp::ToggleCellBusy),
        Just(ModelOp::ClearLive),
        Just(ModelOp::TerminateRun),
    ]
}

fn try_apply_fact(view: &mut RunView, fact: Fact) -> bool {
    let recorded = RecordedFact {
        schema_version: SCHEMA_VERSION,
        id: FactId::new(),
        run: view.run,
        revision: view.revision + 1,
        at: UnixMillis(1),
        fact,
    };
    view.apply(&recorded).is_ok()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn output_limit_continuations_exhaust_and_latch_monotonically(
        extra_closures in 1usize..4usize,
    ) {
        let mut view = policy_view(None);
        let spec = ContentBlob::json(&view.spec).expect("spec blob");
        apply_policy_fact(
            &mut view,
            Fact::RunAdmitted {
                spec: spec.reference().clone(),
            },
        );
        prop_assert!(!output_limit_exhausted(&view));

        let total = (MAX_OUTPUT_LIMIT_CONTINUATIONS as usize) + extra_closures;
        let mut flipped = false;
        for _ in 0..total {
            let (next_view, _, _) = model_closure(
                view,
                ModelPurpose::Main,
                ModelFinishReason::Length,
                Outcome::Success,
                false,
            );
            view = next_view;
            if output_limit_exhausted(&view) {
                flipped = true;
            } else {
                prop_assert!(!flipped, "output_limit_exhausted regressed from true to false");
            }
        }
        prop_assert!(
            flipped && output_limit_exhausted(&view),
            "exceeding MAX_OUTPUT_LIMIT_CONTINUATIONS must flip output_limit_exhausted to true"
        );
    }

    #[test]
    fn reconcile_policy_satisfies_determinism_exclusion_monotonicity_and_terminal_stability(
        budget_limit in prop_oneof![Just(None), (50u64..400u64).prop_map(Some)],
        ops in prop::collection::vec(model_op_strategy(), 1..20),
        cancel_requested in any::<bool>(),
        now_ms in 1i64..100_000i64,
    ) {
        let mut view = policy_view(budget_limit);
        let spec = ContentBlob::json(&view.spec).expect("spec blob");
        apply_policy_fact(
            &mut view,
            Fact::RunAdmitted {
                spec: spec.reference().clone(),
            },
        );
        let mut live = Live::default();
        let mut latest_tool: Option<(ToolKey, StepId)> = None;
        let mut latest_cell: Option<CellId> = None;
        let mut ever_budget_exhausted = budget_exhausted(&view);
        let mut ever_output_limit_exhausted = output_limit_exhausted(&view);

        for op in ops {
            let prev_rev = view.revision;
            match op {
                ModelOp::ChargeBudget(tokens) => {
                    let applied = try_apply_fact(&mut view, Fact::BudgetCharged { tokens });
                    if applied {
                        prop_assert_eq!(view.revision, prev_rev + 1);
                    } else {
                        prop_assert_eq!(view.revision, prev_rev);
                    }
                }
                ModelOp::MainClosure {
                    finish,
                    outcome,
                    with_tool,
                } => {
                    // Allow multi-step model loops (up to 6 attempts) so retries & output-limit paths are exercised.
                    if view.attempts.len() < 6 && !budget_exhausted(&view) && view.terminal.is_none() {
                        let finish_reason = match finish % 3 {
                            0 => ModelFinishReason::Stop,
                            1 => ModelFinishReason::ToolCalls,
                            _ => ModelFinishReason::Length,
                        };
                        let out = match outcome % 4 {
                            0 => Outcome::Success,
                            1 => Outcome::Error,
                            2 => Outcome::Aborted,
                            _ => Outcome::Unknown,
                        };
                        let emit_tool = with_tool && finish_reason == ModelFinishReason::ToolCalls;
                        if let Some((request, attempt)) = try_model_closure(
                            &mut view,
                            ModelPurpose::Main,
                            finish_reason,
                            out,
                            emit_tool,
                        ) && emit_tool
                        {
                            latest_tool = Some((
                                ToolKey {
                                    attempt,
                                    call: "continuation".into(),
                                },
                                request.step,
                            ));
                        }
                    }
                }
                ModelOp::AdmitLatestTool => {
                    // Transition tool admission exclusively through durable Facts, never mutating private fields.
                    if let Some((ref key, _)) = latest_tool {
                        let input = view.spec.input.clone();
                        let _ = try_apply_fact(
                            &mut view,
                            Fact::ToolDecided {
                                tool: key.clone(),
                                decision: ToolDecision::Approved {
                                    input,
                                    resources: Vec::new(),
                                    approval: None,
                                    display: ToolDisplay {
                                        title: None,
                                        presentation: None,
                                    },
                                    semantics: ToolSemantics::Parallel,
                                },
                            },
                        );
                        let _ = try_apply_fact(
                            &mut view,
                            Fact::ToolAdmitted { tool: key.clone() },
                        );
                    }
                }
                ModelOp::StartCellForLatestTool => {
                    if let Some((ref key, step)) = latest_tool {
                        let link = AgentStepLink {
                            run: view.run,
                            step,
                            attempt: key.attempt,
                        };
                        let cell = CellId::for_agent(link, &key.call);
                        if !view.cells.contains_key(&cell) {
                            let source = view.spec.input.clone();
                            let started = try_apply_fact(
                                &mut view,
                                Fact::Cell {
                                    event: CellEvent::Started {
                                        cell,
                                        owner: CellOwner::Agent {
                                            link,
                                            call: key.call.clone(),
                                        },
                                        source: source.clone(),
                                    },
                                },
                            );
                            if started {
                                let _ = try_apply_fact(
                                    &mut view,
                                    Fact::Cell {
                                        event: CellEvent::VmBound {
                                            cell,
                                            binding: CellVmBinding {
                                                runtime: "v8".into(),
                                                version: 1,
                                                descriptor: source.clone(),
                                            },
                                        },
                                    },
                                );
                                let _ = try_apply_fact(
                                    &mut view,
                                    Fact::Cell {
                                        event: CellEvent::Completed {
                                            cell,
                                            result: source,
                                            publication: SessionPublication {
                                                values: BTreeMap::new(),
                                                loaded_tools: None,
                                            },
                                        },
                                    },
                                );
                                latest_cell = Some(cell);
                            }
                        }
                    }
                }
                ModelOp::ToggleToolBusy => {
                    if let Some((ref key, _)) = latest_tool
                        && view
                            .tools
                            .get(&maka_agent_state::fold::tool_key(key))
                            .is_some_and(|tool| tool.admitted)
                    {
                        let wk = WorkKey::Tool(key.clone());
                        if !live.work.remove(&wk) {
                            live.work.insert(wk);
                        }
                    }
                }
                ModelOp::ToggleCellBusy => {
                    if let Some(cell) = latest_cell {
                        let wk = WorkKey::Cell(cell);
                        if !live.work.remove(&wk) {
                            live.work.insert(wk);
                            live.cells_observed.insert(cell);
                        }
                    }
                }
                ModelOp::ClearLive => {
                    live.work.clear();
                    live.cells_observed.clear();
                }
                ModelOp::TerminateRun => {
                    if view.terminal.is_none()
                        && try_apply_fact(
                            &mut view,
                            Fact::RunTerminated {
                                terminal: Terminal::Completed,
                                diagnostic: None,
                            },
                        )
                    {
                        live.work.clear();
                    }
                }
            }

            // Invariant 1: Budget exhaustion is strictly monotonic under positive charges.
            let now_budget_exhausted = budget_exhausted(&view);
            if ever_budget_exhausted {
                prop_assert!(
                    now_budget_exhausted,
                    "budget_exhausted regressed from true to false"
                );
            }
            ever_budget_exhausted = now_budget_exhausted;

            // Invariant 2: Output-limit exhaustion is strictly monotonic.
            let now_output_exhausted = output_limit_exhausted(&view);
            if ever_output_limit_exhausted {
                prop_assert!(
                    now_output_exhausted,
                    "output_limit_exhausted regressed from true to false"
                );
            }
            ever_output_limit_exhausted = now_output_exhausted;

            // Invariant 3: reconcile::next is deterministic across repeated calls.
            let a1 = next(&view, &live, UnixMillis(now_ms), None, cancel_requested);
            let a2 = next(&view, &live, UnixMillis(now_ms), None, cancel_requested);
            prop_assert_eq!(action_signature(&a1), action_signature(&a2));

            // Invariant 4: Busy live work is never double-dispatched or re-observed.
            match &a1 {
                Action::Decide(k)
                | Action::Lookup(k)
                | Action::Observe(k)
                | Action::Reject(k, _)
                | Action::Accept(k, _) => {
                    prop_assert!(
                        !live.tool_busy(k),
                        "reconcile::next emitted {} while tool {k:?} is busy in live.work",
                        action_signature(&a1)
                    );
                }
                Action::ObserveCell(c) => {
                    prop_assert!(
                        !live.work.contains(&WorkKey::Cell(*c)),
                        "reconcile::next emitted ObserveCell({c:?}) while cell is already in live.work"
                    );
                }
                _ => {}
            }

            // Invariant 5: Once terminated with drained live work, reconcile::next MUST be Idle.
            if view.terminal.is_some() && live.work.is_empty() {
                prop_assert!(
                    matches!(a1, Action::Idle),
                    "terminated run with empty live work emitted non-Idle action: {}",
                    action_signature(&a1)
                );
            }
        }
    }
}
