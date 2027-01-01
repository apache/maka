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

use maka_agent_facts::{
    accounting::{ModelEvidence, Outcome},
    composition::{CompositionSurface, RequestComposition},
    context::{
        CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
        ModelClosureProtocol, ModelPurpose, PreparedContextBreakdown, SummaryResult, TextSummary,
    },
    durable::{
        AdjudicationBasis, AuthorityStage, BackendSpec, BlockerId, BlockerKind, Budget, ContentRef,
        Fact, ModelAttemptId, RequestSpec, RiskActionScope, RiskDecision, RunId, RunOrigin,
        RunOwner, RunSpec, SCHEMA_VERSION, StepId, ToolKey, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    history_snapshot::RequestSource,
    language::Language,
    model::{ModelFinishReason, ModelPart, ModelToolCall, ModelUsage, ToolInput},
};
use maka_agent_state::{
    Admission, Change, ContentBlob, DriverDomain, Store,
    session_history::{ProjectBase, SessionHistory},
};
use maka_event_log::{
    RootStore,
    root::{RootNamespaces, RootOwner},
};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

async fn open_store(base: &std::path::Path) -> (Arc<RootStore>, Store) {
    let ns = RootNamespaces {
        ownership: base.join("owners"),
        control: base.join("control"),
    };
    let owner = Arc::new(RootOwner::create(&base.join("root"), &ns).unwrap());
    let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    let root = Arc::new(RootStore::open(owner, &catalog).await.unwrap());
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    (root, store)
}

fn binding() -> ModelBinding {
    ModelBinding {
        host_root_id: None,
        connection_id: "conn-1".into(),
        connection_slug: "fixture".into(),
        model: "fixture".into(),
    }
}

fn run_spec(
    owner: RunOwner,
    session_id: &str,
    backend: BackendSpec,
    origin: RunOrigin,
    blob_ref: ContentRef,
) -> RunSpec {
    RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session_id.into(),
        owner,
        turn_id: Uuid::new_v4().to_string(),
        origin,
        trigger: if matches!(backend, BackendSpec::Historical {}) {
            Trigger::HistorySource
        } else {
            Trigger::ContextCompact
        },
        workspace: "/tmp".into(),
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
        backend,
        collaboration: CollaborationMode::Agent,
        language: Language::EN,
        tool_discovery: false,
        allowed_tools: None,
        mcp_revision: None,
        compaction_prompt: None,
        memory_projection: None,
        work_facts_delta: None,
        memory_admission: Default::default(),
        automatic_memory_epoch: None,
        system_prompt: blob_ref.clone(),
        tool_selection: blob_ref.clone(),
        input: blob_ref,
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    }
}

fn local_backend(descriptor: ContentRef) -> BackendSpec {
    BackendSpec::Model {
        binding: binding(),
        descriptor,
    }
}

fn request_spec_with_purpose(
    step: StepId,
    surface_ref: ContentRef,
    source_capture: ContentRef,
    provenance: ContentRef,
    blob_ref: ContentRef,
    adjudications: Vec<AdjudicationBasis>,
    purpose: ModelPurpose,
) -> RequestSpec {
    RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface_ref,
            dynamic_context: Vec::new(),
            tool_catalog_digest: blob_ref.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture,
        source_digest: blob_ref.digest.clone(),
        effective_source_digest: blob_ref.digest.clone(),
        provenance,
        tool_contracts: None,
        projection: None,
        adjudications,
        steering: Vec::new(),
        request: blob_ref.clone(),
        protocol: "maka.agent.native.model/v1".into(),
        protocol_version: 1,
        recovery_contract: blob_ref.clone(),
        request_contents: vec![blob_ref],
        accounting: ModelEvidence {
            binding: binding(),
            model_id: "fixture".into(),
            purpose,
            quote: None,
        },
    }
}

fn request_spec(
    step: StepId,
    surface_ref: ContentRef,
    blob_ref: ContentRef,
    adjudications: Vec<AdjudicationBasis>,
) -> RequestSpec {
    request_spec_with_purpose(
        step,
        surface_ref,
        blob_ref.clone(),
        blob_ref.clone(),
        blob_ref,
        adjudications,
        ModelPurpose::Main,
    )
}

/// Reference backward scan mirroring the snapshot-mode loop in driver_model.rs.
async fn reference_base_plan(
    history: &SessionHistory,
    cut: &maka_agent_facts::history_snapshot::HistoryCut,
) -> (
    Option<(&'static str, u64, RunId)>,
    BTreeMap<u64, (RunId, u64)>,
) {
    let mut order = BTreeMap::new();
    let mut base: Option<(&'static str, u64, RunId)> = None;
    let mut before = None;
    'scan: loop {
        let page = history.previous_page(cut, before, 16).await.unwrap();
        if page.items.is_empty() {
            break;
        }
        for item in page.items.into_iter().rev() {
            order
                .entry(item.admission_sequence)
                .and_modify(|(_, revision): &mut (RunId, u64)| {
                    *revision = (*revision).max(item.recorded.revision);
                })
                .or_insert((item.recorded.run, item.recorded.revision));
            match &item.recorded.fact {
                Fact::ContextCompacted { .. } => {
                    base = Some(("compacted", item.sequence, item.recorded.run));
                    break 'scan;
                }
                Fact::StepPrepared { step, .. } => {
                    let (req, _) = history
                        .request_preparation(cut, item.recorded.run, *step)
                        .await
                        .unwrap();
                    if !req.adjudications.is_empty() {
                        base = Some(("request", item.sequence, item.recorded.run));
                        break 'scan;
                    }
                }
                Fact::RunAdmitted { .. } => {
                    let source = history.run_source(item.recorded.run).await.unwrap();
                    if matches!(source.spec.backend, BackendSpec::Historical {}) {
                        base = Some(("snapshot", item.sequence, item.recorded.run));
                        break 'scan;
                    }
                    if source.spec.origin != RunOrigin::Local {
                        base = Some(("non_local", item.sequence, item.recorded.run));
                        break 'scan;
                    }
                }
                _ => {}
            }
        }
        before = page.next;
        if before.is_none() {
            break;
        }
    }
    (base, order)
}

fn tag_base(base: &ProjectBase) -> Option<(&'static str, u64, RunId)> {
    match base {
        ProjectBase::None => None,
        ProjectBase::Compacted { sequence, run, .. } => Some(("compacted", *sequence, *run)),
        ProjectBase::Request { sequence, run, .. } => Some(("request", *sequence, *run)),
        ProjectBase::Snapshot { sequence, run } => Some(("snapshot", *sequence, *run)),
        ProjectBase::UnsupportedNonLocal { sequence, run } => Some(("non_local", *sequence, *run)),
    }
}

#[tokio::test]
async fn project_base_plan_matches_reference_scan_and_verifies_tail_and_ambiguous_tools() {
    let temp = tempfile::tempdir().unwrap();
    let (_root, store) = open_store(temp.path()).await;
    let owner: RunOwner = serde_json::from_value(
        json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
    )
    .unwrap();
    let session = "diff-session";
    let history = store.session_history(owner.clone(), session.into());

    let dummy = ContentBlob::json(&maka_agent_facts::input::RunInput::ContextCompact {
        request_fingerprint: "fp-local".into(),
    })
    .unwrap();
    let dummy_ref = dummy.reference().clone();
    let surface_blob = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let surface_ref = surface_blob.reference().clone();
    let hist_input = ContentBlob::json(&maka_agent_facts::input::RunInput::HistorySource {
        source: dummy_ref.clone(),
        resume_discovery: false,
    })
    .unwrap();

    // Run 1: plain local run with a regular StepPrepared (no adjudications -> ProjectBase::None).
    let run1 = RunId::new();
    let c1 = store
        .admit(Admission::with_identity(
            run1,
            run_spec(
                owner.clone(),
                session,
                local_backend(dummy_ref.clone()),
                RunOrigin::Local,
                dummy_ref.clone(),
            ),
            UnixMillis(10),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim1 = store.claim(run1).await.unwrap();
    let step1 = StepId::new();
    let req1 = ContentBlob::json(&request_spec(
        step1,
        surface_ref.clone(),
        dummy_ref.clone(),
        vec![],
    ))
    .unwrap();
    store
        .append(
            &claim1,
            c1.head,
            vec![Change::new(
                Fact::StepPrepared {
                    step: step1,
                    request: req1.reference().clone(),
                    adjudications: vec![],
                },
                UnixMillis(11),
            )],
            vec![surface_blob.clone(), req1],
        )
        .await
        .unwrap();
    let cut1 = history.capture().await.unwrap();
    let plan1 = history.project_base_plan(&cut1).await.unwrap();
    let (ref_base1, ref_order1) = reference_base_plan(&history, &cut1).await;
    assert_eq!(tag_base(&plan1.base), ref_base1);
    assert_eq!(plan1.order, ref_order1);
    assert!(tag_base(&plan1.base).is_none());

    // verify_single_run_tail: run1 alone from sequence 0 matches cut1.
    assert!(
        history
            .verify_single_run_tail(&cut1, 0, run1, &cut1)
            .await
            .unwrap()
    );
    let mut bad_digest_cut = cut1.clone();
    bad_digest_cut.digest = "sha256:0000".into();
    assert!(
        !history
            .verify_single_run_tail(&cut1, 0, run1, &bad_digest_cut)
            .await
            .unwrap()
    );

    // Run 2: StepPrepared with adjudication -> ProjectBase::Request wins.
    let run2 = RunId::new();
    let c2 = store
        .admit(Admission::with_identity(
            run2,
            run_spec(
                owner.clone(),
                session,
                local_backend(dummy_ref.clone()),
                RunOrigin::Local,
                dummy_ref.clone(),
            ),
            UnixMillis(20),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim2 = store.claim(run2).await.unwrap();
    let step2_base = StepId::new();
    let attempt2_base = ModelAttemptId::new();
    let req2_base = ContentBlob::json(&request_spec(
        step2_base,
        surface_ref.clone(),
        dummy_ref.clone(),
        vec![],
    ))
    .unwrap();
    let step2 = StepId::new();
    let blocker = BlockerId::new();
    let adj = AdjudicationBasis {
        blocker,
        evidence: dummy_ref.clone(),
    };
    let req2 = ContentBlob::json(&request_spec(
        step2,
        surface_ref.clone(),
        dummy_ref.clone(),
        vec![adj],
    ))
    .unwrap();
    store
        .append(
            &claim2,
            c2.head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: step2_base,
                        request: req2_base.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(21),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt2_base,
                        step: step2_base,
                    },
                    UnixMillis(22),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker,
                        reason: BlockerKind::CurrentAuthorityUnavailable {
                            stage: AuthorityStage::CurrentSession,
                            diagnostic: "replan test".into(),
                        },
                    },
                    UnixMillis(23),
                ),
                Change::new(
                    Fact::RiskAdjudicated {
                        blocker,
                        decision: RiskDecision::AuthorizeReplan {
                            evidence: dummy_ref.clone(),
                        },
                        scope: RiskActionScope::ModelReplan {
                            attempt: attempt2_base,
                            base_step: step2_base,
                        },
                    },
                    UnixMillis(24),
                ),
                Change::new(
                    Fact::StepPrepared {
                        step: step2,
                        request: req2.reference().clone(),
                        adjudications: vec![blocker],
                    },
                    UnixMillis(25),
                ),
            ],
            vec![surface_blob.clone(), req2_base, req2],
        )
        .await
        .unwrap();
    let cut2 = history.capture().await.unwrap();
    let plan2 = history.project_base_plan(&cut2).await.unwrap();
    let (ref_base2, ref_order2) = reference_base_plan(&history, &cut2).await;
    assert_eq!(tag_base(&plan2.base), ref_base2);
    assert_eq!(plan2.order, ref_order2);
    assert_eq!(tag_base(&plan2.base).unwrap().0, "request");

    // verify_single_run_tail rejects run1 because run2 intervened after sequence 0,
    // while accepting run2 strictly after cut1.through_sequence.
    assert!(
        !history
            .verify_single_run_tail(&cut2, 0, run1, &cut1)
            .await
            .unwrap()
    );
    assert!(
        history
            .verify_single_run_tail(&cut2, cut1.through_sequence, run2, &cut2)
            .await
            .unwrap()
    );

    // Run 3: Historical backend -> ProjectBase::Snapshot wins over older Request base.
    let run3 = RunId::new();
    store
        .admit(Admission::with_identity(
            run3,
            run_spec(
                owner.clone(),
                session,
                BackendSpec::Historical {},
                RunOrigin::Imported {
                    source: dummy_ref.clone(),
                },
                hist_input.reference().clone(),
            ),
            UnixMillis(30),
            vec![dummy.clone(), hist_input.clone()],
        ))
        .await
        .unwrap();
    let cut3 = history.capture().await.unwrap();
    let plan3 = history.project_base_plan(&cut3).await.unwrap();
    let (ref_base3, ref_order3) = reference_base_plan(&history, &cut3).await;
    assert_eq!(tag_base(&plan3.base), ref_base3);
    assert_eq!(plan3.order, ref_order3);
    assert_eq!(tag_base(&plan3.base).unwrap().0, "snapshot");

    // Run 4: ContextCompacted -> ProjectBase::Compacted wins over older Snapshot & Request bases.
    let run4 = RunId::new();
    let c4 = store
        .admit(Admission::with_identity(
            run4,
            run_spec(
                owner.clone(),
                session,
                local_backend(dummy_ref.clone()),
                RunOrigin::Local,
                dummy_ref.clone(),
            ),
            UnixMillis(40),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim4 = store.claim(run4).await.unwrap();
    let summary_step = StepId::new();
    let summary_attempt = ModelAttemptId::new();
    let source_capture_blob = ContentBlob::json(&RequestSource {
        cut: cut3.clone(),
        current: cut3.clone(),
        current_revision: 1,
    })
    .unwrap();
    let provenance_blob = ContentBlob::json(&json!({
        "resumeModel": null,
        "compactionRequest": null,
        "codexPreflight": null,
        "routeIdentity": null,
        "requestCompression": null,
        "estimatedInputTokens": 100,
        "breakdown": PreparedContextBreakdown::default(),
        "modelContext": null,
        "previousCheckpointId": null,
    }))
    .unwrap();
    let summary_req = ContentBlob::json(&request_spec_with_purpose(
        summary_step,
        surface_ref.clone(),
        source_capture_blob.reference().clone(),
        provenance_blob.reference().clone(),
        dummy_ref.clone(),
        vec![],
        ModelPurpose::Summary,
    ))
    .unwrap();
    let summary_text = "compacted summary body".to_string();
    let summary_closure = serde_json::to_value(&ModelClosureProtocol {
        model_time_ms: Some(10),
        finish_reason: ModelFinishReason::Stop,
        provider_options: None,
        cache_read_reported: None,
        response_id: None,
        model: Some("fixture".into()),
        timestamp: None,
        compaction: None,
        summary: Some(SummaryResult::Text {
            summary: TextSummary {
                text: summary_text.clone(),
            },
        }),
    })
    .unwrap();
    let baseline = ContentBlob::json(&CompactedContext {
        source_capture: source_capture_blob.reference().clone(),
        checkpoint: ContextCheckpoint {
            mode: CheckpointMode::Standalone,
            covered_through: cut3.through_sequence,
            source_digest: dummy_ref.digest.clone(),
            previous_checkpoint_id: None,
            summary: CheckpointContent::Text(summary_text),
            summary_step_id: summary_step,
        },
        native: None,
        summary_origin: None,
        memory_projection: None,
        work_facts_delta: None,
    })
    .unwrap();
    store
        .append(
            &claim4,
            c4.head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: summary_step,
                        request: summary_req.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(41),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: summary_attempt,
                        step: summary_step,
                    },
                    UnixMillis(42),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: summary_attempt,
                        upstream: json!({}),
                    },
                    UnixMillis(43),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt: summary_attempt,
                        outcome: Outcome::Success,
                        diagnostic: None,
                        usage: ModelUsage {
                            input_tokens: Some(100),
                            output_tokens: Some(20),
                            cache_read_tokens: None,
                            cache_write_tokens: None,
                            reasoning_tokens: None,
                        },
                        protocol: summary_closure,
                    },
                    UnixMillis(44),
                ),
                Change::new(
                    Fact::ContextCompacted {
                        baseline: baseline.reference().clone(),
                    },
                    UnixMillis(45),
                ),
            ],
            vec![
                surface_blob.clone(),
                source_capture_blob,
                provenance_blob,
                summary_req,
                baseline,
            ],
        )
        .await
        .unwrap();
    let cut4 = history.capture().await.unwrap();
    let plan4 = history.project_base_plan(&cut4).await.unwrap();
    let (ref_base4, ref_order4) = reference_base_plan(&history, &cut4).await;
    assert_eq!(tag_base(&plan4.base), ref_base4);
    assert_eq!(plan4.order, ref_order4);
    assert_eq!(tag_base(&plan4.base).unwrap().0, "compacted");

    // Run 5: duplicate ModelToolCall facts in one attempt. runs_replay_batch must retain unique
    // tool calls and omit ambiguous duplicates so callers fall back to canonical sql::tool_call.
    let run5 = RunId::new();
    let c5 = store
        .admit(Admission::with_identity(
            run5,
            run_spec(
                owner.clone(),
                session,
                local_backend(dummy_ref.clone()),
                RunOrigin::Local,
                dummy_ref.clone(),
            ),
            UnixMillis(50),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim5 = store.claim(run5).await.unwrap();
    let step5 = StepId::new();
    let attempt5 = ModelAttemptId::new();
    let req5 = ContentBlob::json(&request_spec(
        step5,
        surface_ref.clone(),
        dummy_ref.clone(),
        vec![],
    ))
    .unwrap();
    let dup_call = ModelToolCall {
        id: "dup-1".into(),
        name: "shell".into(),
        input: ToolInput::Json(json!({"cmd": "echo hi"})),
        provider_executed: false,
        provider_options: None,
    };
    let unique_call = ModelToolCall {
        id: "uniq-1".into(),
        name: "shell".into(),
        input: ToolInput::Json(json!({"cmd": "echo ok"})),
        provider_executed: false,
        provider_options: None,
    };
    store
        .append(
            &claim5,
            c5.head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: step5,
                        request: req5.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(51),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt5,
                        step: step5,
                    },
                    UnixMillis(52),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: attempt5,
                        upstream: json!({}),
                    },
                    UnixMillis(53),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt: attempt5,
                        index: 0,
                        part: ModelPart::ToolCall {
                            call: dup_call.clone(),
                        },
                        continuation: None,
                    },
                    UnixMillis(54),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt: attempt5,
                        index: 1,
                        part: ModelPart::ToolCall { call: dup_call },
                        continuation: None,
                    },
                    UnixMillis(55),
                ),
                Change::new(
                    Fact::ModelObserved {
                        attempt: attempt5,
                        index: 2,
                        part: ModelPart::ToolCall {
                            call: unique_call.clone(),
                        },
                        continuation: None,
                    },
                    UnixMillis(56),
                ),
            ],
            vec![surface_blob.clone(), req5],
        )
        .await
        .unwrap();
    let cut5 = history.capture().await.unwrap();
    let plan5 = history.project_base_plan(&cut5).await.unwrap();
    let (ref_base5, ref_order5) = reference_base_plan(&history, &cut5).await;
    assert_eq!(tag_base(&plan5.base), ref_base5);
    assert_eq!(plan5.order, ref_order5);
    let (&adm5, &(r5, rev5)) = plan5.order.iter().next_back().unwrap();
    assert_eq!(r5, run5);
    let batch = history
        .runs_replay_batch(&cut5, None, vec![(adm5, r5, rev5)], 4 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(batch.entries.len(), 1);
    assert_eq!(batch.consumed, 1);
    let entry = &batch.entries[0];
    let dup_key = ToolKey {
        attempt: attempt5,
        call: "dup-1".into(),
    };
    let uniq_key = ToolKey {
        attempt: attempt5,
        call: "uniq-1".into(),
    };
    assert!(
        !entry.tool_calls.contains_key(&dup_key),
        "ambiguous duplicate tool call must be omitted from batched map"
    );
    assert_eq!(entry.tool_calls.get(&uniq_key), Some(&unique_call));
    assert!(
        history.tool_call(&cut5, run5, &dup_key).await.is_err(),
        "canonical sql::tool_call rejects ambiguous duplicate"
    );

    // Byte-budget enforcement: resuming from batch.consumed across tight-budget batches
    // must materialize every ordered run 1-to-1 with zero skips or duplicates.
    let all_ordered: Vec<(u64, RunId, u64)> = plan5
        .order
        .iter()
        .map(|(&adm, &(r, rev))| (adm, r, rev))
        .collect();
    assert!(
        all_ordered.len() >= 2,
        "expected at least 2 runs in plan5.order to exercise multi-batch resumption"
    );
    let full_batch = history
        .runs_replay_batch(&cut5, None, all_ordered.clone(), 4 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(full_batch.consumed, all_ordered.len());
    let expected_runs: Vec<RunId> = full_batch.entries.iter().map(|e| e.run).collect();

    let mut resumed_runs = Vec::new();
    let mut iterations = 0usize;
    let mut idx = 0usize;
    while idx < all_ordered.len() {
        let tight_batch = history
            .runs_replay_batch(&cut5, None, all_ordered[idx..].to_vec(), 1)
            .await
            .unwrap();
        assert_eq!(tight_batch.entries.len(), 1);
        assert_eq!(tight_batch.consumed, 1);
        assert!(
            tight_batch.entries[0].steps.is_empty(),
            "step blobs exceeding byte_budget must be omitted for on-demand fallback"
        );
        resumed_runs.push(tight_batch.entries[0].run);
        idx += tight_batch.consumed;
        iterations += 1;
    }
    assert!(
        iterations > 1,
        "tight byte_budget must split replay across multiple batches"
    );
    assert_eq!(
        resumed_runs, expected_runs,
        "resuming from batch.consumed must match full batch runs 1-to-1"
    );

    // Run 6: newer Request base ABOVE older Compacted base (Run 4) -> Request must win!
    let run6 = RunId::new();
    let c6 = store
        .admit(Admission::with_identity(
            run6,
            run_spec(
                owner.clone(),
                session,
                local_backend(dummy_ref.clone()),
                RunOrigin::Local,
                dummy_ref.clone(),
            ),
            UnixMillis(60),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim6 = store.claim(run6).await.unwrap();
    let step6_base = StepId::new();
    let attempt6_base = ModelAttemptId::new();
    let blocker6 = BlockerId::new();
    let step6 = StepId::new();
    let req6_base = ContentBlob::json(&request_spec(
        step6_base,
        surface_ref.clone(),
        dummy_ref.clone(),
        vec![],
    ))
    .unwrap();
    let req6 = ContentBlob::json(&request_spec(
        step6,
        surface_ref.clone(),
        dummy_ref.clone(),
        vec![AdjudicationBasis {
            blocker: blocker6,
            evidence: dummy_ref.clone(),
        }],
    ))
    .unwrap();
    store
        .append(
            &claim6,
            c6.head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: step6_base,
                        request: req6_base.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(61),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: attempt6_base,
                        step: step6_base,
                    },
                    UnixMillis(62),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker: blocker6,
                        reason: BlockerKind::CurrentAuthorityUnavailable {
                            stage: AuthorityStage::CurrentSession,
                            diagnostic: "replan above compacted".into(),
                        },
                    },
                    UnixMillis(63),
                ),
                Change::new(
                    Fact::RiskAdjudicated {
                        blocker: blocker6,
                        decision: RiskDecision::AuthorizeReplan {
                            evidence: dummy_ref.clone(),
                        },
                        scope: RiskActionScope::ModelReplan {
                            attempt: attempt6_base,
                            base_step: step6_base,
                        },
                    },
                    UnixMillis(64),
                ),
                Change::new(
                    Fact::StepPrepared {
                        step: step6,
                        request: req6.reference().clone(),
                        adjudications: vec![blocker6],
                    },
                    UnixMillis(65),
                ),
            ],
            vec![surface_blob.clone(), req6_base, req6],
        )
        .await
        .unwrap();
    let cut6 = history.capture().await.unwrap();
    let plan6 = history.project_base_plan(&cut6).await.unwrap();
    let (ref_base6, ref_order6) = reference_base_plan(&history, &cut6).await;
    assert_eq!(tag_base(&plan6.base), ref_base6);
    assert_eq!(plan6.order, ref_order6);
    assert_eq!(
        tag_base(&plan6.base).unwrap().0,
        "request",
        "newer Request base must override older Compacted base"
    );

    // Run 7: newer Snapshot base ABOVE older Request (Run 6) and Compacted (Run 4) -> Snapshot wins!
    let run7 = RunId::new();
    let _c7 = store
        .admit(Admission::with_identity(
            run7,
            run_spec(
                owner.clone(),
                session,
                BackendSpec::Historical {},
                RunOrigin::Imported {
                    source: dummy_ref.clone(),
                },
                hist_input.reference().clone(),
            ),
            UnixMillis(70),
            vec![dummy.clone(), hist_input.clone()],
        ))
        .await
        .unwrap();
    let cut7 = history.capture().await.unwrap();
    let plan7 = history.project_base_plan(&cut7).await.unwrap();
    let (ref_base7, ref_order7) = reference_base_plan(&history, &cut7).await;
    assert_eq!(tag_base(&plan7.base), ref_base7);
    assert_eq!(plan7.order, ref_order7);
    assert_eq!(
        tag_base(&plan7.base).unwrap().0,
        "snapshot",
        "newer Snapshot base must override older Request and Compacted bases"
    );

    // Run 8: non-local RunOrigin with non-Historical backend -> ProjectBase::UnsupportedNonLocal.
    let run8 = RunId::new();
    let _c8 = store
        .admit(Admission::with_identity(
            run8,
            run_spec(
                owner,
                session,
                local_backend(dummy_ref.clone()),
                RunOrigin::Imported {
                    source: dummy_ref.clone(),
                },
                dummy_ref,
            ),
            UnixMillis(80),
            vec![dummy],
        ))
        .await
        .unwrap();
    let cut8 = history.capture().await.unwrap();
    let plan8 = history.project_base_plan(&cut8).await.unwrap();
    let (ref_base8, ref_order8) = reference_base_plan(&history, &cut8).await;
    assert_eq!(tag_base(&plan8.base), ref_base8);
    assert_eq!(plan8.order, ref_order8);
    assert_eq!(
        tag_base(&plan8.base).unwrap().0,
        "non_local",
        "non-local Run with non-Historical backend must return UnsupportedNonLocal"
    );
}
