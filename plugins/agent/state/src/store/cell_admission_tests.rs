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

use super::stop_tests::{open, spec};
use super::*;
use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    cells::*,
    composition::{CompositionSurface, RequestComposition, SourceKind, SourceRevision},
    context::ModelPurpose,
    execution::ModelBinding,
    interaction::{Decision, InteractionOutcome, InteractionRecord, InteractionRequest},
    model::{ModelPart, ModelToolCall, ToolInput},
    operation::RecordedOperationReply,
    tool_call::ToolSettlement,
    tools::ToolSemantics,
};
use maka_plugin_core::{
    composition::InstanceId,
    contract::Transport,
    deployment::DeploymentRef,
    operation::{
        OperationCleanup, OperationOutcome, Receipt, RecoveryContract, RecoveryProtocol,
        RecoveryRef,
    },
};
use std::collections::BTreeSet;
use std::time::Instant;
use uuid::Uuid;

fn test_recovery_ref(deployment: Uuid, op: Uuid) -> RecoveryRef {
    RecoveryRef {
        source: DeploymentRef {
            state_domain: "a".repeat(64),
            deployment,
            revision: 1,
        },
        namespace: InstanceId(vec![Uuid::new_v4()]),
        export: "shell".into(),
        method: "run".into(),
        operation: op,
        fingerprint: format!("sha256-{}", "0".repeat(64)),
        contract: RecoveryContract {
            name: "shell.run".into(),
            version: 1,
            transport: Transport::Local,
            digest: format!("sha256-{}", "0".repeat(64)),
        },
        recovery: RecoveryProtocol::JournalV1,
    }
}

struct SeedSession(String, maka_sandbox::workspace::PermissionBasis);
impl Statement for SeedSession {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        let binding = self.1.binding;
        c.execute(
            "INSERT OR IGNORE INTO workspace_bindings(id,owner_scope,selection_digest,workspace_json,permission_epoch,metadata_epoch) VALUES(?,'scope','digest','{}',?,0)",
            rusqlite::params![binding.id.to_string(), binding.permission_epoch as i64],
        )?;
        let config = serde_json::json!({
            "workspace": maka_sandbox::workspace::BindingRef {
                id: binding.id,
                permission_epoch_at_attach: binding.permission_epoch,
                metadata_epoch_at_attach: 0,
            },
            "boundary_revision": self.1.boundary_revision,
            "permissions": { "access": "workspace_write" },
        });
        c.execute(
            "INSERT INTO session_control(id,fingerprint,revision,created_at,updated_at,archived,configuration) VALUES(?,'fp',1,1,1,0,?)",
            rusqlite::params![self.0, config.to_string()],
        )?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

struct BumpPermissionEpoch(Uuid);
impl Statement for BumpPermissionEpoch {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        c.execute(
            "UPDATE workspace_bindings SET permission_epoch = permission_epoch + 1 WHERE id=?",
            [self.0.to_string()],
        )?;
        Ok(Prepared {
            value: (),
            changed: true,
            notification: Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

async fn setup_running_cell(
    store: &Store,
) -> (
    RunId,
    DriverClaim,
    CellId,
    CellOwner,
    String,
    Uuid,
    String,
    maka_sandbox::workspace::PermissionBasis,
) {
    let (spec, contents) = spec();
    let deployment = spec.owner.deployment;
    let session = spec.session_id.clone();
    let turn_id = spec.turn_id.clone();
    let basis = spec.permission_basis;
    store
        .data
        .write(SeedSession(session.clone(), basis))
        .await
        .unwrap();
    let admission = Admission::new(spec, UnixMillis(10), contents);
    let run = admission.run();
    store.admit(admission).await.unwrap();
    let claim = store.claim(run).await.unwrap();

    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        sources: vec![SourceRevision {
            kind: SourceKind::ModelAdapter,
            package_id: "maka.test".into(),
            name: "test".into(),
            entry_id: "test".into(),
            activation: "act".into(),
            revision: "1".into(),
        }],
        tools: vec![],
    })
    .unwrap();
    let blob = ContentBlob::json(&serde_json::json!({"ok": true})).unwrap();
    let req = RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface.reference().clone(),
            tool_catalog_digest:
                "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
            dynamic_context: vec![],
            provider_options: None,
            max_output_tokens: Some(1024),
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: blob.reference().clone(),
        source_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        effective_source_digest:
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
        provenance: blob.reference().clone(),
        tool_contracts: None,
        projection: None,
        adjudications: vec![],
        steering: vec![],
        request: blob.reference().clone(),
        protocol: "test".into(),
        protocol_version: 1,
        recovery_contract: blob.reference().clone(),
        request_contents: vec![],
        accounting: ModelEvidence {
            binding: ModelBinding {
                connection_id: "conn".into(),
                connection_slug: "conn".into(),
                model: "test-model".into(),
            },
            model_id: "test-model".into(),
            purpose: ModelPurpose::Main,
            quote: None,
        },
    };
    let req_blob = ContentBlob::json(&req).unwrap();
    let call_id = "exec-call-1".to_string();
    let tool_key = ToolKey {
        attempt,
        call: call_id.clone(),
    };
    let tool_input = ContentBlob::json(&serde_json::json!({"code": "parallel"})).unwrap();
    let view = store.frontier(run).await.unwrap();
    store
        .append(
            &claim,
            Head::from(&view),
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step,
                        request: req_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(11),
                ),
                Change::new(Fact::ModelAttemptPrepared { attempt, step }, UnixMillis(11)),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt,
                        upstream: serde_json::Value::Null,
                    },
                    UnixMillis(11),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt,
                        index: 0,
                        part: ModelPart::ToolCall {
                            call: ModelToolCall {
                                id: call_id.clone(),
                                name: "exec".into(),
                                input: ToolInput::Json(serde_json::json!({"code": "parallel"})),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    UnixMillis(11),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: serde_json::json!({
                            "finishReason": "tool_calls",
                            "providerOptions": null,
                            "responseId": null,
                            "model": null,
                            "timestamp": null,
                            "compaction": null,
                            "summary": null
                        }),
                    },
                    UnixMillis(11),
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    UnixMillis(11),
                ),
                Change::new(
                    Fact::ToolDecided {
                        tool: tool_key.clone(),
                        decision: ToolDecision::Approved {
                            input: tool_input.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display: Default::default(),
                            semantics: ToolSemantics::Parallel,
                        },
                    },
                    UnixMillis(12),
                ),
                Change::new(Fact::ToolAdmitted { tool: tool_key }, UnixMillis(12)),
            ],
            vec![surface, blob, req_blob, tool_input],
        )
        .await
        .unwrap();

    let link = AgentStepLink { run, step, attempt };
    let cell = CellId::for_agent(link, &call_id);
    let owner = CellOwner::Agent {
        link,
        call: call_id,
    };
    let source = ContentBlob::json(&serde_json::json!({"code": "Promise.all(64)"})).unwrap();
    let view = store.frontier(run).await.unwrap();
    store
        .append(
            &claim,
            Head::from(&view),
            vec![Change {
                id: cell.started_fact_id(),
                at: UnixMillis(13),
                fact: Fact::Cell {
                    event: CellEvent::Started {
                        cell,
                        owner: owner.clone(),
                        source: source.reference().clone(),
                    },
                },
            }],
            vec![source],
        )
        .await
        .unwrap();
    (run, claim, cell, owner, session, deployment, turn_id, basis)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_64_sibling_child_admissions_succeed_with_zero_conflicts_and_unique_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let (root, store) = open(dir.path(), true).await;
    let (run, claim, cell, owner, session, deployment, _turn, _basis) =
        setup_running_cell(&store).await;

    const N: usize = 64;
    let t0 = Instant::now();
    let mut handles = Vec::with_capacity(N);
    let barrier = Arc::new(tokio::sync::Barrier::new(N));
    for i in 0..N {
        let store = store.clone();
        let claim = claim.clone();
        let owner = owner.clone();
        let barrier = barrier.clone();
        handles.push(tokio::spawn(async move {
            let op = Uuid::new_v4();
            let input_blob =
                ContentBlob::json(&serde_json::json!({"cmd": format!("echo {i}")})).unwrap();
            let input_ref = input_blob.reference().clone();
            let admission = CellChildAdmission {
                cell,
                owner,
                operation: op,
                input: input_ref.clone(),
            };
            let prep_changes = vec![Change::new(
                Fact::Cell {
                    event: CellEvent::ChildPrepared {
                        cell,
                        operation: op,
                        name: "Shell".into(),
                        semantics: ToolSemantics::Parallel,
                        input: input_ref,
                        resources: vec![],
                    },
                },
                UnixMillis(20),
            )];
            barrier.wait().await;
            let CellChildAdmissionOutcome::Committed(_) = store
                .append_cell_child_admission(
                    &claim,
                    admission.clone(),
                    prep_changes,
                    vec![input_blob],
                )
                .await
                .unwrap()
            else {
                panic!("ChildPrepared unexpectedly rejected");
            };

            let admit_changes = vec![
                Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildDisplayRecorded {
                            cell,
                            operation: op,
                            display: ToolDisplay {
                                title: Some(format!("Shell {i}")),
                                presentation: None,
                            },
                        },
                    },
                    UnixMillis(21),
                ),
                Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildAdmitted {
                            cell,
                            operation: op,
                        },
                    },
                    UnixMillis(21),
                ),
            ];
            let CellChildAdmissionOutcome::Committed(commit) = store
                .append_cell_child_admission(&claim, admission, admit_changes, vec![])
                .await
                .unwrap()
            else {
                panic!("ChildAdmitted unexpectedly rejected");
            };
            let admit_rev = commit.facts.last().unwrap().revision;
            (op, admit_rev)
        }));
    }
    let mut ops = Vec::with_capacity(N);
    let mut admit_revs = BTreeSet::new();
    for h in handles {
        let (op, rev) = h.await.unwrap();
        ops.push(op);
        assert!(
            admit_revs.insert(rev),
            "every child must receive its own distinct ChildAdmitted revision"
        );
    }
    let _admit_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(admit_revs.len(), N);

    // Measure 64 x 3-event child returns on the 64-child CellView (single-fold flush).
    let t1 = Instant::now();
    for (i, op) in ops.into_iter().enumerate() {
        let reference = test_recovery_ref(deployment, op);
        let reply = RecordedOperationReply {
            reference: reference.clone(),
            receipt: Receipt::Recorded {
                outcome: OperationOutcome::Returned {
                    result: maka_agent_facts::operation::RecordedOperationResult::Success {
                        value: serde_json::json!({"ok": i}),
                    },
                },
                cleanup: OperationCleanup::Confirmed,
            },
        };
        let stored_return = maka_agent_facts::artifact::ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: StoredCellReturn::Operation(Box::new(
                maka_agent_facts::tool_output::StoredOperationReturn {
                    operation: reply.clone(),
                    projection: maka_agent_facts::tool_output::OperationProjection::Result,
                    is_error: false,
                    loaded_tools: Default::default(),
                },
            )),
        };
        let result_blob = ContentBlob::json(&stored_return).unwrap();
        let changes = vec![
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildBound {
                        cell,
                        operation: op,
                        reference,
                    },
                },
                UnixMillis(22),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildObserved {
                        cell,
                        operation: op,
                        reply,
                    },
                },
                UnixMillis(22),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildResultRecorded {
                        cell,
                        operation: op,
                        result: result_blob.reference().clone(),
                        is_error: false,
                    },
                },
                UnixMillis(22),
            ),
        ];
        store
            .observe_artifacts(run, changes, vec![result_blob], vec![])
            .await
            .unwrap();
    }
    let _return_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let final_cell = store.cells().read(&session, cell).await.unwrap().unwrap();
    assert_eq!(final_cell.children.len(), N);
    assert!(
        final_cell
            .children
            .values()
            .all(|c| c.admitted && c.known())
    );
    root.shutdown().await.unwrap();
}

#[tokio::test]
async fn narrow_child_admission_enforces_stop_quarantine_finish_takeover_approval_and_idempotency()
{
    // 1. Stop rejects fresh admission.
    {
        let dir = tempfile::tempdir().unwrap();
        let (root, store) = open(dir.path(), true).await;
        let (run, claim, cell, owner, _, _, _, _) = setup_running_cell(&store).await;
        store
            .data
            .write(StopRun {
                retract_pending: true,
                run,
                change: Change::new(
                    Fact::StopRequested {
                        diagnostic: "user stop".into(),
                        requester: StopRequester::User,
                    },
                    UnixMillis(20),
                ),
            })
            .await
            .unwrap();
        let op = Uuid::new_v4();
        let input_blob = ContentBlob::json(&serde_json::json!({"x": 1})).unwrap();
        let outcome = store
            .append_cell_child_admission(
                &claim,
                CellChildAdmission {
                    cell,
                    owner,
                    operation: op,
                    input: input_blob.reference().clone(),
                },
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation: op,
                            name: "Shell".into(),
                            semantics: ToolSemantics::Parallel,
                            input: input_blob.reference().clone(),
                            resources: vec![],
                        },
                    },
                    UnixMillis(21),
                )],
                vec![input_blob],
            )
            .await
            .unwrap();
        assert!(matches!(outcome, CellChildAdmissionOutcome::Rejected(_)));
        root.shutdown().await.unwrap();
    }

    // 2. Quarantine (VmCleanupUnconfirmed) rejects fresh admission.
    {
        let dir = tempfile::tempdir().unwrap();
        let (root, store) = open(dir.path(), true).await;
        let (run, claim, cell, owner, _, _, _, _) = setup_running_cell(&store).await;
        let view = store.frontier(run).await.unwrap();
        store
            .append(
                &claim,
                Head::from(&view),
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::VmCleanupUnconfirmed {
                            cell,
                            binding: None,
                            diagnostic: "vm cleanup unconfirmed".into(),
                        },
                    },
                    UnixMillis(20),
                )],
                vec![],
            )
            .await
            .unwrap();
        let op = Uuid::new_v4();
        let input_blob = ContentBlob::json(&serde_json::json!({"x": 2})).unwrap();
        let outcome = store
            .append_cell_child_admission(
                &claim,
                CellChildAdmission {
                    cell,
                    owner,
                    operation: op,
                    input: input_blob.reference().clone(),
                },
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation: op,
                            name: "Shell".into(),
                            semantics: ToolSemantics::Parallel,
                            input: input_blob.reference().clone(),
                            resources: vec![],
                        },
                    },
                    UnixMillis(21),
                )],
                vec![input_blob],
            )
            .await
            .unwrap();
        assert!(matches!(outcome, CellChildAdmissionOutcome::Rejected(_)));
        root.shutdown().await.unwrap();
    }

    // 3. FinishTurn child completion rejects fresh sibling admission.
    {
        let dir = tempfile::tempdir().unwrap();
        let (root, store) = open(dir.path(), true).await;
        let (run, claim, cell, owner, _, _, _, _) = setup_running_cell(&store).await;
        let finish_op = Uuid::new_v4();
        let finish_in = ContentBlob::json(&serde_json::json!({"done": true})).unwrap();
        let finish_adm = CellChildAdmission {
            cell,
            owner: owner.clone(),
            operation: finish_op,
            input: finish_in.reference().clone(),
        };
        assert!(matches!(
            store
                .append_cell_child_admission(
                    &claim,
                    finish_adm.clone(),
                    vec![Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildPrepared {
                                cell,
                                operation: finish_op,
                                name: "Finish".into(),
                                semantics: ToolSemantics::FinishTurn,
                                input: finish_in.reference().clone(),
                                resources: vec![],
                            },
                        },
                        UnixMillis(20),
                    )],
                    vec![finish_in],
                )
                .await
                .unwrap(),
            CellChildAdmissionOutcome::Committed(_)
        ));
        assert!(matches!(
            store
                .append_cell_child_admission(
                    &claim,
                    finish_adm,
                    vec![
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildDisplayRecorded {
                                    cell,
                                    operation: finish_op,
                                    display: Default::default(),
                                },
                            },
                            UnixMillis(21),
                        ),
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildAdmitted {
                                    cell,
                                    operation: finish_op,
                                },
                            },
                            UnixMillis(21),
                        ),
                    ],
                    vec![],
                )
                .await
                .unwrap(),
            CellChildAdmissionOutcome::Committed(_)
        ));
        let ok_blob = ContentBlob::json(&maka_agent_facts::artifact::ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: StoredCellReturn::Inline(CellReturnedResult {
                output: maka_agent_facts::tool_output::ToolOutput::Json(
                    serde_json::json!({"finished": true}),
                ),
                projection: None,
                is_error: false,
            }),
        })
        .unwrap();
        store
            .observe_artifacts(
                run,
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::LocalChildReturned {
                            cell,
                            operation: finish_op,
                            settlement: ToolSettlement::Returned,
                            result: ok_blob.reference().clone(),
                            is_error: false,
                        },
                    },
                    UnixMillis(22),
                )],
                vec![ok_blob],
                vec![],
            )
            .await
            .unwrap();

        let late_op = Uuid::new_v4();
        let late_in = ContentBlob::json(&serde_json::json!({"x": 3})).unwrap();
        let outcome = store
            .append_cell_child_admission(
                &claim,
                CellChildAdmission {
                    cell,
                    owner,
                    operation: late_op,
                    input: late_in.reference().clone(),
                },
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation: late_op,
                            name: "Shell".into(),
                            semantics: ToolSemantics::Parallel,
                            input: late_in.reference().clone(),
                            resources: vec![],
                        },
                    },
                    UnixMillis(23),
                )],
                vec![late_in],
            )
            .await
            .unwrap();
        assert!(matches!(outcome, CellChildAdmissionOutcome::Rejected(_)));
        root.shutdown().await.unwrap();
    }

    // 4. Takeover supersedes old claim -> Err(InvalidTransition), not fake Rejected.
    {
        let dir = tempfile::tempdir().unwrap();
        let (root, store) = open(dir.path(), true).await;
        let (run, old_claim, cell, owner, _, _, _, _) = setup_running_cell(&store).await;
        let _new_claim = store.claim(run).await.unwrap();
        let op = Uuid::new_v4();
        let input_blob = ContentBlob::json(&serde_json::json!({"x": 4})).unwrap();
        let err = store
            .append_cell_child_admission(
                &old_claim,
                CellChildAdmission {
                    cell,
                    owner,
                    operation: op,
                    input: input_blob.reference().clone(),
                },
                vec![Change::new(
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation: op,
                            name: "Shell".into(),
                            semantics: ToolSemantics::Parallel,
                            input: input_blob.reference().clone(),
                            resources: vec![],
                        },
                    },
                    UnixMillis(24),
                )],
                vec![input_blob],
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("superseded driver claim"), "{err}");
        root.shutdown().await.unwrap();
    }

    // 5. Missing/invalid approval rejects ChildAdmitted; valid approval succeeds; idempotent retry returns original revision.
    {
        let dir = tempfile::tempdir().unwrap();
        let (root, store) = open(dir.path(), true).await;
        let (run, claim, cell, owner, session, _, turn_id, basis) =
            setup_running_cell(&store).await;
        let op = Uuid::new_v4();
        let input_blob = ContentBlob::json(&serde_json::json!({"cmd": "rm"})).unwrap();
        let input_ref = input_blob.reference().clone();
        let admission = CellChildAdmission {
            cell,
            owner,
            operation: op,
            input: input_ref.clone(),
        };
        assert!(matches!(
            store
                .append_cell_child_admission(
                    &claim,
                    admission.clone(),
                    vec![Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildPrepared {
                                cell,
                                operation: op,
                                name: "Shell".into(),
                                semantics: ToolSemantics::Parallel,
                                input: input_ref.clone(),
                                resources: vec![],
                            },
                        },
                        UnixMillis(20),
                    )],
                    vec![input_blob],
                )
                .await
                .unwrap(),
            CellChildAdmissionOutcome::Committed(_)
        ));

        let approval = ApprovalId::new();
        let req_id = format!("req-{}", approval.as_uuid());
        let view = store.frontier(run).await.unwrap();
        store
            .interactions()
            .establish(
                &claim,
                Head::from(&view),
                InteractionRecord {
                    request_id: req_id.clone(),
                    execution: ExecutionIdentity {
                        session_id: session.clone(),
                        turn_id,
                        run_id: run,
                    },
                    created_at: 21,
                    request: InteractionRequest::ClientCapability {
                        tool_use_id: maka_agent_facts::tool_call::tool_use_id(
                            run,
                            &format!("cell:{cell}:{op}"),
                        ),
                        target: maka_agent_facts::interaction::GrantTarget {
                            provider_id: "shell".into(),
                            contract_id: "shell_run".into(),
                            server_id: "local".into(),
                            tool_name: "Shell".into(),
                            capability: maka_agent_facts::interaction::GrantCapability::Mcp,
                            scope: maka_agent_facts::interaction::GrantScope::McpTool {
                                server_id: "local".into(),
                                tool_name: "Shell".into(),
                            },
                        },
                        basis: Some(basis),
                    },
                    outcome: None,
                },
                Some(crate::interactions::ApprovalBinding {
                    approval,
                    target: AuthorizationObligation::Cell {
                        cell,
                        operation: op,
                    },
                    input: input_ref.clone(),
                    resources: vec![],
                    phase: crate::interactions::ApprovalPhase::Preparation,
                }),
                vec![],
            )
            .await
            .unwrap();
        store
            .interactions()
            .commit_outcome(
                &session,
                &req_id,
                InteractionOutcome::ClientCapabilityDecision {
                    decision: Decision::Allow,
                    committed_at: 22,
                },
            )
            .await
            .unwrap();

        // Attempting admission WITHOUT consuming the recorded approval must be Rejected.
        let missing_consume = store
            .append_cell_child_admission(
                &claim,
                admission.clone(),
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: op,
                                display: Default::default(),
                            },
                        },
                        UnixMillis(23),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: op,
                            },
                        },
                        UnixMillis(23),
                    ),
                ],
                vec![],
            )
            .await
            .unwrap();
        assert!(matches!(
            missing_consume,
            CellChildAdmissionOutcome::Rejected(_)
        ));

        // Consuming the exact approval admits the child, and replaying the exact FactIds
        // (unknown commit recovery) returns the original ChildAdmitted revision without duplicating.
        let admit_changes = vec![
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildDisplayRecorded {
                        cell,
                        operation: op,
                        display: Default::default(),
                    },
                },
                UnixMillis(24),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildApprovalConsumed {
                        cell,
                        operation: op,
                        approval,
                    },
                },
                UnixMillis(24),
            ),
            Change::new(
                Fact::Cell {
                    event: CellEvent::ChildAdmitted {
                        cell,
                        operation: op,
                    },
                },
                UnixMillis(24),
            ),
        ];
        let CellChildAdmissionOutcome::Committed(first) = store
            .append_cell_child_admission(&claim, admission.clone(), admit_changes.clone(), vec![])
            .await
            .unwrap()
        else {
            panic!("valid approved child admission must commit");
        };
        let original_rev = first.facts.last().unwrap().revision;
        let CellChildAdmissionOutcome::Committed(replayed) = store
            .append_cell_child_admission(&claim, admission.clone(), admit_changes, vec![])
            .await
            .unwrap()
        else {
            panic!("idempotent replay must return Committed");
        };
        assert_eq!(replayed.facts.last().unwrap().revision, original_rev);
        assert_eq!(replayed.facts.len(), first.facts.len());
        // Cold reopen after admission: original admitted child is preserved and cannot be re-admitted
        // under a fresh FactId, so recovery only observes the original operation without re-executing.
        drop((claim, store));
        root.close().await.unwrap();
        let (reopened_root, reopened_store) = open(dir.path(), false).await;
        let reopened_cell = reopened_store
            .cells()
            .read(&session, cell)
            .await
            .unwrap()
            .unwrap();
        assert!(reopened_cell.children[&op].admitted);
        let reopened_claim = reopened_store.claim(run).await.unwrap();
        let duplicate_attempt = reopened_store
            .append_cell_child_admission(
                &reopened_claim,
                admission,
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: op,
                                display: Default::default(),
                            },
                        },
                        UnixMillis(25),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: op,
                            },
                        },
                        UnixMillis(25),
                    ),
                ],
                vec![],
            )
            .await
            .unwrap();
        assert!(matches!(
            duplicate_attempt,
            CellChildAdmissionOutcome::Rejected(_)
        ));

        // 6. Approval invalidated by permission boundary change rejects ChildAdmitted cleanly.
        let op2 = Uuid::new_v4();
        let in2 = ContentBlob::json(&serde_json::json!({"cmd": "deploy"})).unwrap();
        let in2_ref = in2.reference().clone();
        let adm2 = CellChildAdmission {
            cell,
            owner: reopened_cell.owner,
            operation: op2,
            input: in2_ref.clone(),
        };
        assert!(matches!(
            reopened_store
                .append_cell_child_admission(
                    &reopened_claim,
                    adm2.clone(),
                    vec![Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildPrepared {
                                cell,
                                operation: op2,
                                name: "Shell".into(),
                                semantics: ToolSemantics::Parallel,
                                input: in2_ref.clone(),
                                resources: vec![],
                            },
                        },
                        UnixMillis(26),
                    )],
                    vec![in2],
                )
                .await
                .unwrap(),
            CellChildAdmissionOutcome::Committed(_)
        ));
        let appr2 = ApprovalId::new();
        let req2 = format!("req-{}", appr2.as_uuid());
        let view2 = reopened_store.frontier(run).await.unwrap();
        reopened_store
            .interactions()
            .establish(
                &reopened_claim,
                Head::from(&view2),
                InteractionRecord {
                    request_id: req2.clone(),
                    execution: ExecutionIdentity {
                        session_id: session.clone(),
                        turn_id: view2.spec.turn_id.clone(),
                        run_id: run,
                    },
                    created_at: 27,
                    request: InteractionRequest::ClientCapability {
                        tool_use_id: maka_agent_facts::tool_call::tool_use_id(
                            run,
                            &format!("cell:{cell}:{op2}"),
                        ),
                        target: maka_agent_facts::interaction::GrantTarget {
                            provider_id: "shell".into(),
                            contract_id: "shell_run".into(),
                            server_id: "local".into(),
                            tool_name: "Shell".into(),
                            capability: maka_agent_facts::interaction::GrantCapability::Mcp,
                            scope: maka_agent_facts::interaction::GrantScope::McpTool {
                                server_id: "local".into(),
                                tool_name: "Shell".into(),
                            },
                        },
                        basis: Some(basis),
                    },
                    outcome: None,
                },
                Some(crate::interactions::ApprovalBinding {
                    approval: appr2,
                    target: AuthorizationObligation::Cell {
                        cell,
                        operation: op2,
                    },
                    input: in2_ref,
                    resources: vec![],
                    phase: crate::interactions::ApprovalPhase::Preparation,
                }),
                vec![],
            )
            .await
            .unwrap();
        reopened_store
            .interactions()
            .commit_outcome(
                &session,
                &req2,
                InteractionOutcome::ClientCapabilityDecision {
                    decision: Decision::Allow,
                    committed_at: 28,
                },
            )
            .await
            .unwrap();
        // Bump permission epoch so the previously granted approval is now stale.
        reopened_store
            .data
            .write(BumpPermissionEpoch(basis.binding.id))
            .await
            .unwrap();
        let stale_approval = reopened_store
            .append_cell_child_admission(
                &reopened_claim,
                adm2.clone(),
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: op2,
                                display: Default::default(),
                            },
                        },
                        UnixMillis(29),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildApprovalConsumed {
                                cell,
                                operation: op2,
                                approval: appr2,
                            },
                        },
                        UnixMillis(29),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: op2,
                            },
                        },
                        UnixMillis(29),
                    ),
                ],
                vec![],
            )
            .await
            .unwrap();
        assert!(matches!(
            stale_approval,
            CellChildAdmissionOutcome::Rejected(_)
        ));

        // Missing boundary_revision in session_control.configuration is an unverifiable
        // storage/config error and MUST propagate as Err, never as business Rejected.
        struct DropBoundaryRevision(String);
        impl maka_event_log::writeback::Statement for DropBoundaryRevision {
            type Value = ();
            type Output = ();
            fn execute(
                &self,
                c: &rusqlite::Connection,
            ) -> Result<maka_event_log::writeback::Prepared<()>, StoreError> {
                let raw: String = c.query_row(
                    "SELECT configuration FROM session_control WHERE id = ?",
                    [&self.0],
                    |r| r.get(0),
                )?;
                let mut config: serde_json::Value = serde_json::from_str(&raw)?;
                config.as_object_mut().unwrap().remove("boundary_revision");
                c.execute(
                    "UPDATE session_control SET configuration = ? WHERE id = ?",
                    rusqlite::params![serde_json::to_string(&config)?, &self.0],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::NONE,
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        reopened_store
            .data
            .write(DropBoundaryRevision(session.clone()))
            .await
            .unwrap();
        let missing_boundary_err = reopened_store
            .append_cell_child_admission(
                &reopened_claim,
                adm2.clone(),
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: op2,
                                display: Default::default(),
                            },
                        },
                        UnixMillis(30),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildApprovalConsumed {
                                cell,
                                operation: op2,
                                approval: appr2,
                            },
                        },
                        UnixMillis(30),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: op2,
                            },
                        },
                        UnixMillis(30),
                    ),
                ],
                vec![],
            )
            .await
            .expect_err("missing boundary_revision must propagate as Err, not Rejected");
        assert!(
            matches!(
                missing_boundary_err.underlying(),
                StoreError::InvalidTransition(msg) if msg.contains("Session permission boundary missing")
            ),
            "expected missing permission boundary StoreError, got {missing_boundary_err:?}"
        );

        // Corrupt approval record JSON in SQLite: storage/codec failures must propagate as Err
        // rather than masquerading as business Rejected (which would persist PolicyDenied).
        struct CorruptApprovalRecord(ApprovalId);
        impl maka_event_log::writeback::Statement for CorruptApprovalRecord {
            type Value = ();
            type Output = ();
            fn execute(
                &self,
                c: &rusqlite::Connection,
            ) -> Result<maka_event_log::writeback::Prepared<()>, StoreError> {
                c.execute(
                    "UPDATE agent_interaction_requests SET record_json = '{}' WHERE approval = ?",
                    [self.0.to_string()],
                )?;
                Ok(Prepared {
                    value: (),
                    changed: true,
                    notification: Notification::NONE,
                })
            }
            fn committed(_: ()) {}
            fn isolated_rejection(_: &StoreError) -> bool {
                false
            }
        }
        reopened_store
            .data
            .write(CorruptApprovalRecord(appr2))
            .await
            .unwrap();
        let err = reopened_store
            .append_cell_child_admission(
                &reopened_claim,
                adm2,
                vec![
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildDisplayRecorded {
                                cell,
                                operation: op2,
                                display: Default::default(),
                            },
                        },
                        UnixMillis(30),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildApprovalConsumed {
                                cell,
                                operation: op2,
                                approval: appr2,
                            },
                        },
                        UnixMillis(30),
                    ),
                    Change::new(
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted {
                                cell,
                                operation: op2,
                            },
                        },
                        UnixMillis(30),
                    ),
                ],
                vec![],
            )
            .await
            .expect_err("corrupt approval JSON must propagate as StoreError, not Rejected");
        assert!(
            matches!(err.underlying(), StoreError::Json(_)),
            "expected StoreError::Json, got {err:?}"
        );
        reopened_root.shutdown().await.unwrap();
    }
}
