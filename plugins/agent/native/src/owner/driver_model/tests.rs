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
use crate::owner::settings_test_support::{Boundary, Script};
use maka_agent_facts::{
    cells::{CellEvent, CellId, CellOwner},
    configuration::CatalogMutationResult,
    durable::{
        AcceptedResult, AgentStepLink, Fact, FactId, ModelAttemptId, RecordedFact, RunId,
        SCHEMA_VERSION, StepId, ToolKey, UnixMillis,
    },
    model::{ModelPart, ModelToolCall, ToolInput},
    provider::Credential,
};
use maka_agent_state::{ContentBlob, DriverDomain, Store};
use maka_capabilities::call::Identity;
use maka_config::{
    ConfigurationStore,
    oauth::enrollment::{LoginCompletion, LoginPreparation},
};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{RootNamespaces, RootOwner},
};
use maka_host_runtime::application::{
    Attachments, NativeActivation, NativeRegistry, NativeServices,
    host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
};
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry, NormalizedRequest,
    TurnPlan, Usage,
};
use maka_packages::Package;
use maka_plugin_core::{
    contract::{Availability, Cardinality, Export, Import},
    operation::{OperationOutcome, OperationResult, Receipt},
    package::{Declaration, EntryDeclaration, Implementation},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn test_pkg(id: &str, declaration: Declaration) -> Package {
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "displayName": id,
        "description": "test",
        "application": declaration,
    });
    let files = BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&manifest).expect("manifest json"),
    )]);
    Package::new(files).expect("test package")
}

fn returned_result(reply: &maka_plugin_core::operation::OperationReply) -> Result<Value, String> {
    match &reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            ..
        } => Ok(value.clone()),
        Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Failure { diagnostic },
                },
            ..
        } => Err(diagnostic.clone()),
        other => panic!("unexpected operation receipt: {other:?}"),
    }
}

struct OpenedHost {
    host: Arc<Host>,
    services: NativeServices,
    store: Arc<RootStore>,
}

async fn open_host(
    dir: &std::path::Path,
    _ws_dir: &std::path::Path,
    existing_deployment: Option<Uuid>,
) -> (OpenedHost, Uuid) {
    let root = Arc::new(
        RootOwner::open(
            &dir.join("root"),
            &RootNamespaces {
                ownership: dir.join("ownership"),
                control: dir.join("control"),
            },
        )
        .expect("open root"),
    );
    let mut migrations = ROOT_MIGRATIONS.to_vec();
    migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
    let store = Arc::new(
        RootStore::open(root, &migrations)
            .await
            .expect("open store"),
    );
    let data = store.data_writer().expect("data writer");
    let state = Store::new(
        data.clone(),
        DriverDomain::new(data).expect("driver domain"),
    )
    .expect("agent state");

    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let mut native = NativeRegistry::default();
    crate::provide(
        &mut native,
        Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
        )),
        state,
        std::env::current_exe().expect("current exe"),
    )
    .expect("provide agent");
    native
        .insert(
            "test.gateway".into(),
            Arc::new(move |ctx, _| {
                let tx = tx.clone();
                Box::pin(async move {
                    if let Some(sender) = tx.lock().await.take() {
                        let _ = sender.send(ctx.services());
                    }
                    NativeActivation {
                        exports: Ok(BTreeMap::new()),
                        owner: Arc::new(()),
                    }
                })
            }),
        )
        .expect("insert gateway");

    let gateway_key = Uuid::from_u128(1);
    let configuration = HostConfiguration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "agent": {
                "consumer": [gateway_key],
                "import": "agent",
                "grant": {
                    "methods": [
                        "create",
                        "send",
                        "work",
                        "workReadiness",
                        "imports",
                        "import"
                    ],
                    "recovery": false
                }
            }
        }))
        .expect("endpoints"),
        product_methods: Default::default(),
    };

    let deployment = match existing_deployment {
        Some(existing) => existing,
        None => {
            let agent_pkg = test_pkg(
                "test.agent",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: crate::IMPLEMENTATION.into(),
                        },
                        configuration: crate::configuration_schema().into(),
                        imports: BTreeMap::new(),
                        exports: BTreeMap::from([(
                            crate::EXPORT.into(),
                            Export {
                                contract: crate::contract(),
                                availability: Availability::Required,
                            },
                        )]),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            let gateway_pkg = test_pkg(
                "test.gateway",
                Declaration {
                    host: Some(EntryDeclaration {
                        implementation: Implementation::Native {
                            implementation: "test.gateway".into(),
                        },
                        configuration: json!({"type": "object"}).into(),
                        imports: BTreeMap::from([(
                            "agent".into(),
                            Import {
                                contract: crate::contract(),
                                cardinality: Cardinality::One,
                            },
                        )]),
                        exports: BTreeMap::new(),
                    }),
                    hosts: BTreeMap::new(),
                    ui: None,
                    composition: None,
                },
            );
            // The agent doesn't start with an import root that is missing.
            let sources = dir.join("sources");
            let import_roots = if sources.is_dir() {
                json!([{"label": "Sources", "path": sources.to_string_lossy()}])
            } else {
                json!([])
            };
            let deployment = Uuid::new_v4();
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": Uuid::from_u128(2),
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": {
                                    "values": {
                                        "importRoots": import_roots,
                                        "permissions": {
                                            "access": "read_only",
                                            "requestPermissions": false
                                        },
                                        "tools": []
                                    }
                                }
                            },
                            "gateway": {
                                "key": gateway_key,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{"kind": "instance", "path": ["agent"], "export": crate::EXPORT}]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");
            deployment
        }
    };

    let host = Host::open_with_options(
        store.clone(),
        deployment,
        native,
        None,
        configuration,
        Options {
            lifecycle_mode: LifecycleMode::Ephemeral,
            ..Default::default()
        },
    )
    .await
    .expect("open host");

    let services = rx.await.expect("gateway services");
    (
        OpenedHost {
            host,
            services,
            store,
        },
        deployment,
    )
}

async fn mutate(services: &NativeServices, method: &str, payload: Value) -> Value {
    let req = services
        .request(
            Identity::Remote {
                request_id: Uuid::new_v4(),
            },
            CancellationToken::new(),
        )
        .expect("user request");
    let reply = req
        .mutate(
            "agent",
            0,
            method.into(),
            payload,
            Uuid::new_v4(),
            json!({}),
            Attachments::new(),
        )
        .expect("mutate")
        .await
        .expect("reply");
    returned_result(&reply).expect("ok result")
}

pub(in crate::owner) async fn query(
    services: &NativeServices,
    method: &str,
    payload: Value,
) -> Value {
    let req = services
        .request(
            Identity::Remote {
                request_id: Uuid::new_v4(),
            },
            CancellationToken::new(),
        )
        .expect("user request");
    req.call("agent", 0, method.into(), payload, Attachments::new())
        .expect("query")
        .await
        .expect("reply")
}

pub(in crate::owner) async fn wait_run(
    services: &NativeServices,
    session_id: &str,
    message_id: &str,
) {
    let target = json!({"kind": "message", "messageId": message_id});
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let run_id = loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run completion"
        );
        let work = query(
            services,
            "work",
            json!({"sessionId": session_id, "target": target}),
        )
        .await;
        if work["kind"] == "delivered" {
            let state = work["execution"]["state"]["kind"].as_str().unwrap();
            if state == "completed" {
                break work["execution"]["runId"].clone();
            }
            assert!(
                matches!(state, "admitted" | "running" | "waiting"),
                "unexpected run state: {work}"
            );
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let run_target = json!({"kind": "run", "runId": run_id});
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run readiness"
        );
        let ready = query(
            services,
            "workReadiness",
            json!({"sessionId": session_id, "target": run_target}),
        )
        .await;
        if ready["kind"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

pub(in crate::owner) async fn setup_connection(
    dir: &std::path::Path,
    base_url: &str,
    context_window: u64,
    code_mode: bool,
) -> String {
    setup_protocol_connections(
        dir,
        base_url,
        &[ProtocolConnectionSpec {
            slug: "driver-model-test",
            provider: "openai-compatible",
            default_model: "fixture-default",
            models: vec![(
                "fixture-default",
                json!({
                    "contextWindow": context_window,
                    "codeMode": code_mode,
                    "codeModeLanguage": "javascript",
                    "apiProtocol": "openai-chat-completions",
                }),
            )],
        }],
    )
    .await
    .into_iter()
    .next()
    .expect("connection id")
}

#[test]
fn recorded_inputs_folds_active_cells_recovery_and_duplicate_tool_calls_incrementally() {
    let run_id = RunId::new();
    let step = StepId::new();
    let attempt = ModelAttemptId::new();
    let link = AgentStepLink {
        run: run_id,
        step,
        attempt,
    };
    let cell = CellId::for_agent(link, "uniq");
    let dummy_ref = ContentBlob::json(&json!({"v": 1}))
        .unwrap()
        .reference()
        .clone();
    let dup_call = ModelToolCall {
        id: "dup".into(),
        name: "exec".into(),
        input: ToolInput::Json(json!({})),
        provider_executed: false,
        provider_options: None,
    };
    let uniq_call = ModelToolCall {
        id: "uniq".into(),
        name: "exec".into(),
        input: ToolInput::Json(json!({})),
        provider_executed: false,
        provider_options: None,
    };
    let make_fact = |revision: u64, fact: Fact| -> RecordedFact {
        RecordedFact {
            schema_version: SCHEMA_VERSION,
            id: FactId::new(),
            run: run_id,
            revision,
            at: UnixMillis(revision as i64),
            fact,
        }
    };
    let facts = vec![
        make_fact(
            1,
            Fact::ModelObserved {
                attempt,
                index: 0,
                part: ModelPart::ToolCall {
                    call: dup_call.clone(),
                },
                continuation: None,
            },
        ),
        make_fact(
            2,
            Fact::ModelObserved {
                attempt,
                index: 1,
                part: ModelPart::ToolCall {
                    call: uniq_call.clone(),
                },
                continuation: None,
            },
        ),
        make_fact(
            3,
            Fact::Cell {
                event: CellEvent::Started {
                    cell,
                    owner: CellOwner::Agent {
                        link,
                        call: "uniq".into(),
                    },
                    source: dummy_ref.clone(),
                },
            },
        ),
        make_fact(
            4,
            Fact::ModelObserved {
                attempt,
                index: 2,
                part: ModelPart::ToolCall { call: dup_call },
                continuation: None,
            },
        ),
        make_fact(
            5,
            Fact::ToolResultAccepted {
                tool: ToolKey {
                    attempt,
                    call: "uniq".into(),
                },
                outcome: AcceptedResult::CellRecovered { cell },
                result: dummy_ref,
            },
        ),
    ];

    // Incremental fold matching StepPromptPrefix: Step B receives ONLY `inc: RecordedInputs`,
    // starting with fresh per-step `tool_calls` and `recovered` maps (just like `semantic_tail_from`).
    let mut inc = recovered::RecordedInputs::default();
    let mut step_a_tools = BTreeMap::new();
    let mut step_a_recovered = BTreeMap::new();
    for fact in &facts[..3] {
        recovered::fold_recorded_fact(fact, &mut inc, &mut step_a_recovered, &mut step_a_tools)
            .unwrap();
    }
    assert!(
        inc.active_cells.contains_key(&cell),
        "started cell must be tracked in active_cells"
    );
    assert!(step_a_recovered.is_empty());
    assert!(
        step_a_tools.contains_key(&ToolKey {
            attempt,
            call: "dup".into()
        }),
        "first occurrence of dup tool call is cached before second arrives"
    );
    assert_eq!(
        step_a_tools.get(&ToolKey {
            attempt,
            call: "uniq".into()
        }),
        Some(&uniq_call)
    );

    // Step B starts with empty per-step maps; only `inc` carries state across the prefix frontier.
    let mut step_b_tools = BTreeMap::new();
    let mut step_b_recovered = BTreeMap::new();
    for fact in &facts[3..] {
        recovered::fold_recorded_fact(fact, &mut inc, &mut step_b_recovered, &mut step_b_tools)
            .unwrap();
    }
    assert!(
        !step_b_tools.contains_key(&ToolKey {
            attempt,
            call: "dup".into()
        }),
        "second occurrence of dup across steps must be omitted via RecordedInputs::seen_tool_calls"
    );
    inc.cells.extend(step_b_recovered);
    assert!(
        inc.active_cells.is_empty(),
        "recovered cell must leave active_cells"
    );
    assert_eq!(inc.cells.get(&cell).map(|k| k.through), Some(5));

    // Cold fold from 0 must produce the same recovered cell knowledge and omit dup.
    let mut cold = recovered::RecordedInputs::default();
    let mut cold_tools = BTreeMap::new();
    let mut cold_recovered = BTreeMap::new();
    for fact in &facts {
        recovered::fold_recorded_fact(fact, &mut cold, &mut cold_recovered, &mut cold_tools)
            .unwrap();
    }
    cold.cells.extend(cold_recovered);
    assert_eq!(inc.active_cells.len(), cold.active_cells.len());
    assert_eq!(inc.cells.len(), cold.cells.len());
    assert_eq!(
        inc.cells
            .get(&cell)
            .map(|k| (k.cell, k.through, k.children.len())),
        cold.cells
            .get(&cell)
            .map(|k| (k.cell, k.through, k.children.len()))
    );
    assert!(!cold_tools.contains_key(&ToolKey {
        attempt,
        call: "dup".into()
    }));
    assert_eq!(
        cold_tools.get(&ToolKey {
            attempt,
            call: "uniq".into()
        }),
        Some(&uniq_call)
    );
}

#[tokio::test]
async fn project_base_plan_matches_production_snapshot_scan() {
    use maka_agent_facts::{
        accounting::{ModelEvidence, Outcome},
        composition::{CompositionSurface, RequestComposition},
        context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
            ModelClosureProtocol, ModelPurpose, PreparedContextBreakdown, SummaryResult,
            TextSummary,
        },
        durable::{
            AdjudicationBasis, AuthorityStage, BackendSpec, BlockerId, BlockerKind, Budget,
            RequestSpec, RiskActionScope, RiskDecision, RunOrigin, RunOwner, RunSpec, Trigger,
        },
        execution::{CollaborationMode, ModelBinding},
        history_snapshot::RequestSource,
        language::Language,
        model::{ModelFinishReason, ModelUsage},
    };
    use maka_agent_state::{Admission, Change, session_history::ProjectBase};

    let dir = tempfile::tempdir().unwrap();
    let ns = RootNamespaces {
        ownership: dir.path().join("owners"),
        control: dir.path().join("control"),
    };
    let owner_root = Arc::new(RootOwner::create(&dir.path().join("root"), &ns).unwrap());
    let mut catalog = ROOT_MIGRATIONS.to_vec();
    catalog.extend_from_slice(maka_agent_state::MIGRATIONS);
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let data = root.data_writer().unwrap();
    let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();

    let run_owner = RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };
    let session = "prod-scan-diff";
    let history = store.session_history(run_owner.clone(), session.into());
    let dummy = ContentBlob::json(&maka_agent_facts::input::RunInput::ContextCompact {
        request_fingerprint: "fp-local".into(),
    })
    .unwrap();
    let dummy_ref = dummy.reference().clone();
    let surface = ContentBlob::json(&CompositionSurface {
        system_prompt: None,
        tools: Vec::new(),
        sources: Vec::new(),
    })
    .unwrap();
    let surface_ref = surface.reference().clone();
    let hist_input = ContentBlob::json(&maka_agent_facts::input::RunInput::HistorySource {
        source: dummy_ref.clone(),
        resume_discovery: false,
    })
    .unwrap();

    let make_spec = |backend: BackendSpec, origin: RunOrigin, input_ref: ContentRef| RunSpec {
        schema_version: SCHEMA_VERSION,
        session_id: session.into(),
        owner: run_owner.clone(),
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
        system_prompt: dummy_ref.clone(),
        tool_selection: dummy_ref.clone(),
        input: input_ref,
        budget: Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        budget_basis: None,
    };
    let local_backend = || BackendSpec::Model {
        binding: ModelBinding {
            host_root_id: None,
            connection_id: "c1".into(),
            connection_slug: "fix".into(),
            model: "fix".into(),
        },
        descriptor: dummy_ref.clone(),
    };
    let make_req = |step: StepId, purpose: ModelPurpose, adj: Vec<BlockerId>| RequestSpec {
        schema_version: SCHEMA_VERSION,
        step,
        composition: RequestComposition {
            surface: surface_ref.clone(),
            dynamic_context: Vec::new(),
            tool_catalog_digest: dummy_ref.digest.clone(),
            provider_options: None,
            max_output_tokens: None,
        },
        summary_repair_of: None,
        compaction_recovery: None,
        required_tool_choice: false,
        required_tool_fallback_of: None,
        source_capture: dummy_ref.clone(),
        source_digest: dummy_ref.digest.clone(),
        effective_source_digest: dummy_ref.digest.clone(),
        provenance: dummy_ref.clone(),
        tool_contracts: None,
        projection: None,
        adjudications: adj
            .into_iter()
            .map(|blocker| AdjudicationBasis {
                blocker,
                evidence: dummy_ref.clone(),
            })
            .collect(),
        steering: Vec::new(),
        request: dummy_ref.clone(),
        protocol: PROTOCOL.into(),
        protocol_version: VERSION,
        recovery_contract: dummy_ref.clone(),
        request_contents: Vec::new(),
        accounting: ModelEvidence {
            binding: ModelBinding {
                host_root_id: None,
                connection_id: "c1".into(),
                connection_slug: "fix".into(),
                model: "fix".into(),
            },
            model_id: "fix".into(),
            purpose,
            quote: None,
        },
    };
    let tag_prod = |b: Option<&ProjectScanBase>| match b {
        None => None,
        Some(ProjectScanBase::Compacted { id, run, .. }) => {
            Some(("compacted", 0u64, *run, Some(*id)))
        }
        Some(ProjectScanBase::Request { sequence, run, .. }) => {
            Some(("request", *sequence, *run, None))
        }
        Some(ProjectScanBase::Snapshot { sequence, run }) => {
            Some(("snapshot", *sequence, *run, None))
        }
    };
    let tag_sql = |b: &ProjectBase| match b {
        ProjectBase::None => None,
        ProjectBase::Compacted { id, run, .. } => Some(("compacted", 0u64, *run, Some(*id))),
        ProjectBase::Request { sequence, run, .. } => Some(("request", *sequence, *run, None)),
        ProjectBase::Snapshot { sequence, run } => Some(("snapshot", *sequence, *run, None)),
        ProjectBase::UnsupportedNonLocal { sequence, run } => {
            Some(("unsupported", *sequence, *run, None))
        }
    };

    // 1. Plain local run (None)
    let r1 = RunId::new();
    let _ = store
        .admit(Admission::with_identity(
            r1,
            make_spec(local_backend(), RunOrigin::Local, dummy_ref.clone()),
            UnixMillis(10),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let cut1 = history.capture().await.unwrap();
    let sql1 = history.project_base_plan(&cut1).await.unwrap();
    let (scan_b1, scan_o1, _) = scan_snapshot_base_plan(&HistorySource::live(&store, &cut1))
        .await
        .unwrap();
    assert_eq!(tag_sql(&sql1.base), tag_prod(scan_b1.as_ref()));
    assert_eq!(sql1.order, scan_o1);

    // 2. Compacted run
    let r2 = RunId::new();
    let c2 = store
        .admit(Admission::with_identity(
            r2,
            make_spec(local_backend(), RunOrigin::Local, dummy_ref.clone()),
            UnixMillis(20),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim2 = store.claim(r2).await.unwrap();
    let sum_step = StepId::new();
    let sum_attempt = ModelAttemptId::new();
    let sum_source = ContentBlob::json(&RequestSource {
        cut: cut1.clone(),
        current: cut1.clone(),
        current_revision: 1,
    })
    .unwrap();
    let sum_prov = ContentBlob::json(&json!({
        "trigger": null,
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
    let mut sum_req_spec = make_req(sum_step, ModelPurpose::Summary, vec![]);
    sum_req_spec.source_capture = sum_source.reference().clone();
    sum_req_spec.provenance = sum_prov.reference().clone();
    let sum_req = ContentBlob::json(&sum_req_spec).unwrap();
    let summary_text = "summary".to_string();
    let summary_closure = serde_json::to_value(&ModelClosureProtocol {
        model_time_ms: Some(10),
        finish_reason: ModelFinishReason::Stop,
        provider_options: None,
        cache_read_reported: None,
        response_id: None,
        model: Some("fix".into()),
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
        source_capture: sum_source.reference().clone(),
        checkpoint: ContextCheckpoint {
            mode: CheckpointMode::Standalone,
            covered_through: cut1.through_sequence,
            source_digest: dummy_ref.digest.clone(),
            previous_checkpoint_id: None,
            summary: CheckpointContent::Text(summary_text),
            summary_step_id: sum_step,
        },
        native: None,
        summary_origin: None,
        memory_projection: None,
        work_facts_delta: None,
    })
    .unwrap();
    store
        .append(
            &claim2,
            c2.head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: sum_step,
                        request: sum_req.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(21),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: sum_attempt,
                        step: sum_step,
                    },
                    UnixMillis(22),
                ),
                Change::new(
                    Fact::ModelAttemptAdmitted {
                        attempt: sum_attempt,
                        upstream: json!({}),
                    },
                    UnixMillis(23),
                ),
                Change::new(
                    Fact::ModelClosed {
                        attempt: sum_attempt,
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
                    UnixMillis(24),
                ),
                Change::new(
                    Fact::ContextCompacted {
                        baseline: baseline.reference().clone(),
                    },
                    UnixMillis(25),
                ),
            ],
            vec![surface.clone(), sum_source, sum_prov, sum_req, baseline],
        )
        .await
        .unwrap();
    let cut2 = history.capture().await.unwrap();
    let sql2 = history.project_base_plan(&cut2).await.unwrap();
    let (scan_b2, scan_o2, _) = scan_snapshot_base_plan(&HistorySource::live(&store, &cut2))
        .await
        .unwrap();
    assert_eq!(tag_sql(&sql2.base), tag_prod(scan_b2.as_ref()));
    assert_eq!(sql2.order, scan_o2);
    assert_eq!(tag_sql(&sql2.base).unwrap().0, "compacted");

    // 3. Newer Request base ABOVE Compacted
    let r3 = RunId::new();
    let c3 = store
        .admit(Admission::with_identity(
            r3,
            make_spec(local_backend(), RunOrigin::Local, dummy_ref.clone()),
            UnixMillis(30),
            vec![dummy.clone()],
        ))
        .await
        .unwrap();
    let claim3 = store.claim(r3).await.unwrap();
    let s3_base = StepId::new();
    let a3_base = ModelAttemptId::new();
    let blocker = BlockerId::new();
    let s3 = StepId::new();
    let r3_base_blob = ContentBlob::json(&make_req(s3_base, ModelPurpose::Main, vec![])).unwrap();
    let r3_blob = ContentBlob::json(&make_req(s3, ModelPurpose::Main, vec![blocker])).unwrap();
    store
        .append(
            &claim3,
            c3.head,
            vec![
                Change::new(
                    Fact::StepPrepared {
                        step: s3_base,
                        request: r3_base_blob.reference().clone(),
                        adjudications: vec![],
                    },
                    UnixMillis(31),
                ),
                Change::new(
                    Fact::ModelAttemptPrepared {
                        attempt: a3_base,
                        step: s3_base,
                    },
                    UnixMillis(32),
                ),
                Change::new(
                    Fact::Blocked {
                        blocker,
                        reason: BlockerKind::CurrentAuthorityUnavailable {
                            stage: AuthorityStage::CurrentSession,
                            diagnostic: "replan".into(),
                        },
                    },
                    UnixMillis(33),
                ),
                Change::new(
                    Fact::RiskAdjudicated {
                        blocker,
                        decision: RiskDecision::AuthorizeReplan {
                            evidence: dummy_ref.clone(),
                        },
                        scope: RiskActionScope::ModelReplan {
                            attempt: a3_base,
                            base_step: s3_base,
                        },
                    },
                    UnixMillis(34),
                ),
                Change::new(
                    Fact::StepPrepared {
                        step: s3,
                        request: r3_blob.reference().clone(),
                        adjudications: vec![blocker],
                    },
                    UnixMillis(35),
                ),
            ],
            vec![surface.clone(), r3_base_blob, r3_blob],
        )
        .await
        .unwrap();
    let cut3 = history.capture().await.unwrap();
    let sql3 = history.project_base_plan(&cut3).await.unwrap();
    let (scan_b3, scan_o3, _) = scan_snapshot_base_plan(&HistorySource::live(&store, &cut3))
        .await
        .unwrap();
    assert_eq!(tag_sql(&sql3.base), tag_prod(scan_b3.as_ref()));
    assert_eq!(sql3.order, scan_o3);
    assert_eq!(tag_sql(&sql3.base).unwrap().0, "request");

    // 4. Newer Snapshot base ABOVE Request
    let r4 = RunId::new();
    let _ = store
        .admit(Admission::with_identity(
            r4,
            make_spec(
                BackendSpec::Historical {},
                RunOrigin::Imported {
                    source: dummy_ref.clone(),
                },
                hist_input.reference().clone(),
            ),
            UnixMillis(40),
            vec![dummy.clone(), hist_input],
        ))
        .await
        .unwrap();
    let cut4 = history.capture().await.unwrap();
    let sql4 = history.project_base_plan(&cut4).await.unwrap();
    let (scan_b4, scan_o4, _) = scan_snapshot_base_plan(&HistorySource::live(&store, &cut4))
        .await
        .unwrap();
    assert_eq!(tag_sql(&sql4.base), tag_prod(scan_b4.as_ref()));
    assert_eq!(sql4.order, scan_o4);
    assert_eq!(tag_sql(&sql4.base).unwrap().0, "snapshot");

    // 5. UnsupportedNonLocal: both SQL plan and production snapshot scan reject identically.
    let r5 = RunId::new();
    let _ = store
        .admit(Admission::with_identity(
            r5,
            make_spec(
                local_backend(),
                RunOrigin::Imported {
                    source: dummy_ref.clone(),
                },
                dummy_ref.clone(),
            ),
            UnixMillis(50),
            vec![dummy],
        ))
        .await
        .unwrap();
    let cut5 = history.capture().await.unwrap();
    let sql5 = history.project_base_plan(&cut5).await.unwrap();
    assert!(matches!(
        sql5.base,
        ProjectBase::UnsupportedNonLocal { run, .. } if run == r5
    ));
    let scan5 = scan_snapshot_base_plan(&HistorySource::live(&store, &cut5)).await;
    assert!(
        scan5.is_err(),
        "production snapshot scan must also reject UnsupportedNonLocal"
    );

    drop(store);
    Arc::try_unwrap(root)
        .ok()
        .expect("unique root")
        .close()
        .await
        .unwrap();
}

#[tokio::test]
async fn discovered_code_mode_sends_the_budgeted_prefix_and_calls_deferred_goals() {
    use crate::owner::settings_test_support::{ExtraService, last_tool, mock_ai, reply, tool_call};
    use maka_agent_facts::{context::measure::json_tokens, durable::BackendSpec};
    let mock = mock_ai(Arc::new(Script::default()), |_, request, _| async move {
        if request.tools.iter().any(|tool| tool.name == super::super::baka::SLEEP) {
            return tool_call("sleep".into(), super::super::baka::SLEEP, json!({}));
        }
        if let Some(output) = last_tool(&request) {
            assert!(output.contains("goal-finished"), "{output}");
            return reply("Done.");
        }
        tool_call("finish-goal".into(), "exec", json!({"code": r#"
            for (const name of ["CreateGoal", "ProcessStop", "mcp__fixture__list"]) {
                if (!ALL_TOOLS.some(tool => tool.name === name)) throw Error(name);
            }
            const goal = await tools.CreateGoal({objective: "Verify discovery"});
            if (goal.current?.objective !== "Verify discovery") throw Error(JSON.stringify(goal));
            const finished = await tools.GoalStatus({status: "achieved", note: "Discovery verified"});
            if (finished.current?.status !== "achieved") throw Error(JSON.stringify(finished));
            text("goal-finished");
        "#}))
    }).await;
    let fx = Boundary::open_with_extra_service(mock, ExtraService::skill_declarations()).await;
    let ordinary = fx
        .create_session_with_tools(
            "Discovery",
            &[
                "Read",
                "CreateGoal",
                "GetGoal",
                "GoalStatus",
                "Shell",
                "ProcessInput",
                "ProcessStop",
                "AskUserQuestion",
                "mcp__fixture__list",
            ],
        )
        .await;
    let baka = super::super::baka::prompt_tests::open_baka_on(&fx).await;
    fx.mutate(
        "changeMemory",
        json!({"kind": "create", "content": "Keep responses concise", "pinned": true}),
    )
    .await;
    let owner = &fx.owner;
    for (session, resources_only) in [(ordinary.as_str(), false), (baka.as_str(), true)] {
        let sent = fx
            .send(
                session,
                json!({"message": "Verify discovery", "backend": fx.backend()}),
            )
            .await;
        tokio::time::timeout(Duration::from_secs(30), fx.wait_done(session, &sent))
            .await
            .unwrap();
        let view = owner.latest_session_run(session).await.unwrap().unwrap();
        let BackendSpec::Model { descriptor, .. } = &view.spec.backend else {
            panic!("expected a model run")
        };
        let model: crate::model::AcceptedModel =
            owner.run_content(view.run, descriptor).await.unwrap();
        let catalog = owner.select_run_tools(
            &owner.tools,
            session,
            view.spec.allowed_tools.as_deref(),
            model.editing_tools,
            true,
        );
        let budget = owner.tool_catalog.fixed_schema_tokens(
            &model,
            true,
            resources_only,
            catalog.as_catalog(),
        );
        let requests = owner.durable.step_requests(view.run).await.unwrap();
        assert_eq!(requests.len(), if resources_only { 1 } else { 2 });
        let first: RequestSpec = owner.run_content(view.run, &requests[0]).await.unwrap();
        if !resources_only {
            let next: RequestSpec = owner.run_content(view.run, &requests[1]).await.unwrap();
            assert_eq!(first.composition.surface, next.composition.surface);
        }
        let surface: CompositionSurface = owner
            .run_content(view.run, &first.composition.surface)
            .await
            .unwrap();
        let exec = &surface.tools[0].description;
        if resources_only {
            assert!(
                exec.contains("Read a Maka resource by URI") && exec.contains("Skill, SkillSearch")
            );
            assert_eq!(budget, json_tokens(&surface.tools));
            let (mut basis, _) = owner.restored_data(&view).await.unwrap();
            let memory = basis.memory.as_ref().unwrap();
            let system = basis.behavior.as_ref().unwrap();
            let messages = [
                Message::System {
                    content: system.text.clone(),
                    provider_options: None,
                },
                Message::user(memory.active_memories_block().unwrap()),
            ];
            let limit = maka_agent_facts::context::measure::estimate(&messages) + budget;
            basis.model.as_mut().unwrap().input_limit = Some(limit);
            let error = owner.check_pinned_model(session, &basis).unwrap_err();
            assert!(error.starts_with("active memory exceeds"), "{error}");
            basis.model.as_mut().unwrap().input_limit = Some(limit + 1);
            owner.check_pinned_model(session, &basis).unwrap();
        } else {
            assert!(exec.contains("Shell(input:") && !exec.contains("mcp__fixture__list"));
            let deferred = exec
                .lines()
                .find(|line| line.starts_with("// Deferred tools"));
            let (_, deferred) = deferred.unwrap().split_once(": ").unwrap();
            for name in "CreateGoal GetGoal GoalStatus ProcessInput ProcessStop".split_whitespace()
            {
                assert!(!exec.contains(&format!("{name}(input:")), "{name}");
                assert!(deferred.split(", ").any(|tool| tool == name), "{name}");
            }
            let bare = maka_tools::CodeCells::initial_definitions(
                &Default::default(),
                Some(model.code_language),
            );
            assert!(json_tokens(&bare) < budget && budget < json_tokens(&surface.tools));
            let direct = maka_tools::CodeCells::initial_definitions(
                &catalog.as_catalog().clone().with_discovery(),
                None,
            );
            assert!(direct.iter().any(|tool| tool.name == "CreateGoal"));
            assert!(!direct.iter().any(|tool| tool.name == "ProcessStop"));
            let search = direct
                .iter()
                .find(|tool| tool.name == "tool_search")
                .unwrap();
            assert!(search.description.contains("ProcessStop"));
            assert_eq!(
                fx.query("goal", json!({"sessionId": session})).await["current"]["status"],
                "achieved"
            );
        }
    }
    fx.shutdown().await;
}

#[tokio::test]
async fn active_background_cell_and_compacted_baseline_prefix_match_cold_reopen() {
    let main_step = Arc::new(AtomicUsize::new(0));
    let main_step_c = main_step.clone();
    let captured_requests = Arc::new(StdMutex::new(Vec::<(bool, Vec<Value>)>::new()));
    let captured_c = captured_requests.clone();
    let session_id_slot = Arc::new(StdMutex::new(None::<String>));
    let session_id_c = session_id_slot.clone();
    let pre_compact_stats = Arc::new(StdMutex::new(
        Vec::<(usize, replay_cache::PrefixReuseStats)>::new(),
    ));
    let pre_compact_c = pre_compact_stats.clone();

    let mock: MockAiServer = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            let is_summary = req.tools.is_empty();
            let raw_msgs = req
                .raw_body
                .get("messages")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            captured_c.lock().unwrap().push((is_summary, raw_msgs));
            if is_summary {
                return TurnPlan::new()
                    .push_text("CHECKPOINT_SUMMARY_BODY")
                    .with_usage(Usage::new(1500, 40))
                    .finish(FinishReason::Stop);
            }
            let n = main_step_c.fetch_add(1, Ordering::SeqCst);
            if matches!(n, 1 | 2) {
                let sid = session_id_c
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("session id populated before send");
                pre_compact_c
                    .lock()
                    .unwrap()
                    .push((n, replay_cache::peek_session_prefix_stats(&sid)));
            }
            match n {
                0 => TurnPlan::new()
                    .push_tool_call(
                        "bg-cell",
                        "exec",
                        json!({
                            "code": "await new Promise(r => setTimeout(r, 2500)); text('bg-done');",
                            "yield_time_ms": 50,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(1000, 40))
                    .finish(FinishReason::ToolCalls),
                1 => TurnPlan::new()
                    .push_tool_call(
                        "fg-while-bg-1",
                        "exec",
                        json!({
                            "code": "text('fg-step-1');",
                            "yield_time_ms": 5000,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(1200, 40))
                    .finish(FinishReason::ToolCalls),
                2 => TurnPlan::new()
                    .push_tool_call(
                        "fg-while-bg-2",
                        "exec",
                        json!({
                            "code": "text('fg-step-2');",
                            "yield_time_ms": 5000,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(10_500, 40))
                    .finish(FinishReason::ToolCalls),
                3 => TurnPlan::new()
                    .push_tool_call(
                        "fg-after-compact",
                        "exec",
                        json!({
                            "code": "text('fg-step-3');",
                            "yield_time_ms": 5000,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(2000, 40))
                    .finish(FinishReason::ToolCalls),
                4 => TurnPlan::new()
                    .push_text("RUN1_DONE")
                    .with_usage(Usage::new(2200, 20))
                    .finish(FinishReason::Stop),
                5 => TurnPlan::new()
                    .push_text("RUN2_WARM_DONE")
                    .with_usage(Usage::new(2400, 20))
                    .finish(FinishReason::Stop),
                _ => TurnPlan::new()
                    .push_text("RUN3_COLD_DONE")
                    .with_usage(Usage::new(2600, 20))
                    .finish(FinishReason::Stop),
            }
        })
        .start()
        .await
        .expect("start mock");

    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let conn_id = setup_connection(dir.path(), &mock.base_url(), 12_000, true).await;

    let (opened, deployment) = open_host(dir.path(), &ws_dir, None).await;
    let created = mutate(
        &opened.services,
        "create",
        json!({
            "title": "Active Cell + Compacted Prefix Test",
            "automaticTitle": false,
            "labels": [],
            "tools": [],
            "workspace": { "kind": "directory", "path": ws_dir.to_string_lossy() },
            "backend": {
                "kind": "model",
                "connectionId": conn_id,
                "modelId": "fixture-default"
            }
        }),
    )
    .await;
    let session_id = created["session"]["id"].as_str().unwrap().to_owned();
    *session_id_slot.lock().unwrap() = Some(session_id.clone());

    // Run 1: spawns active background cell + runs two steps while cell is active + triggers compaction.
    let m1 = mutate(
        &opened.services,
        "send",
        json!({"sessionId": session_id, "message": "start background cell and compact"}),
    )
    .await;
    wait_run(
        &opened.services,
        &session_id,
        m1["messageId"].as_str().unwrap(),
    )
    .await;
    let pre_compact = pre_compact_stats.lock().unwrap().clone();
    assert_eq!(
        pre_compact.len(),
        2,
        "expected pre-compaction stats at steps 1 and 2"
    );
    assert_eq!(
        (
            pre_compact[0].1.prompt_hits,
            pre_compact[0].1.wire_hits,
            pre_compact[0].1.wire_misses,
        ),
        (1, 1, 0),
        "step 1 must reuse StepPromptPrefix and ChatWirePrefix when folding active bg-cell, got {:?}",
        pre_compact[0].1
    );
    assert_eq!(
        (
            pre_compact[1].1.prompt_hits,
            pre_compact[1].1.wire_hits,
            pre_compact[1].1.wire_misses,
        ),
        (2, 2, 0),
        "step 2 must reuse StepPromptPrefix and ChatWirePrefix carrying active_cells before compaction, got {:?}",
        pre_compact[1].1
    );
    let _run1_stats = replay_cache::take_session_prefix_stats(&session_id);

    // Run 2 (warm): inherits the compacted baseline prefix into a new Run.
    let m2 = mutate(
        &opened.services,
        "send",
        json!({"sessionId": session_id, "message": "follow up after compacted run"}),
    )
    .await;
    wait_run(
        &opened.services,
        &session_id,
        m2["messageId"].as_str().unwrap(),
    )
    .await;
    let run2_stats = replay_cache::take_session_prefix_stats(&session_id);
    assert!(
        run2_stats.inherited_hits >= 1,
        "expected Run 2 to inherit the compacted baseline prefix, got {run2_stats:?}"
    );
    assert!(
        run2_stats.inherited_wire_hits >= 1,
        "expected Run 2 to inherit the compacted wire prefix, got {run2_stats:?}"
    );

    let OpenedHost {
        host,
        services,
        store,
    } = opened;
    drop(services);
    host.shutdown().await.unwrap();
    drop(host);
    Arc::try_unwrap(store)
        .ok()
        .expect("unique store")
        .close()
        .await
        .unwrap();

    // Run 3 (cold reopen): replays from SQLite after shutdown and must match Run 2's warm prefix.
    let (reopened, _) = open_host(dir.path(), &ws_dir, Some(deployment)).await;
    let m3 = mutate(
        &reopened.services,
        "send",
        json!({"sessionId": session_id, "message": "cold reopen check"}),
    )
    .await;
    wait_run(
        &reopened.services,
        &session_id,
        m3["messageId"].as_str().unwrap(),
    )
    .await;

    let OpenedHost {
        host,
        services,
        store,
    } = reopened;
    drop(services);
    host.shutdown().await.unwrap();
    drop(host);
    Arc::try_unwrap(store)
        .ok()
        .expect("unique reopened store")
        .close()
        .await
        .unwrap();

    let reqs = captured_requests.lock().unwrap();
    assert!(
        reqs.iter().any(|(is_summary, _)| *is_summary),
        "expected compaction summary request to run"
    );
    let main_reqs: Vec<&Vec<Value>> = reqs
        .iter()
        .filter(|(is_summary, _)| !*is_summary)
        .map(|(_, msgs)| msgs)
        .collect();
    // Prove the background cell remained active (running, not completed) across steps 1 and 2.
    for step_idx in [1usize, 2] {
        let has_running_cell = main_reqs[step_idx].iter().any(|m| {
            m.get("role").and_then(|v| v.as_str()) == Some("tool")
                && m.get("content")
                    .and_then(|v| v.as_str())
                    .is_some_and(|c| c.contains("\"running\"") && !c.contains("bg-done"))
        });
        assert!(
            has_running_cell,
            "expected background cell to be active during step {step_idx}, got: {:?}",
            main_reqs[step_idx]
        );
    }

    // Select Run 2 and Run 3 requests explicitly by user message content (no fragile indexing).
    let run2_msgs = main_reqs
        .iter()
        .find(|msgs| {
            msgs.iter()
                .any(|m| m.to_string().contains("follow up after compacted run"))
        })
        .expect("Run 2 request");
    let run3_msgs = main_reqs
        .iter()
        .find(|msgs| {
            msgs.iter()
                .any(|m| m.to_string().contains("cold reopen check"))
        })
        .expect("Run 3 request");
    assert!(
        run3_msgs.len() > run2_msgs.len(),
        "Run 3 must extend Run 2's messages"
    );
    assert_eq!(
        &run3_msgs[..run2_msgs.len()],
        &run2_msgs[..],
        "cold reopen full JSON messages must match warm inherited compacted prefix verbatim"
    );
}

#[tokio::test]
async fn parallel_tool_images_retain_chat_wire_prefix_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    for idx in 0..6u64 {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15 ^ (idx + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mut img = image::RgbImage::new(128, 128);
        for px in img.pixels_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            px.0 = [
                (seed & 0xff) as u8,
                ((seed >> 8) & 0xff) as u8,
                ((seed >> 16) & 0xff) as u8,
            ];
        }
        img.save_with_format(
            ws_dir.join(format!("p_{idx:02}.png")),
            image::ImageFormat::Png,
        )
        .unwrap();
    }

    let step_counter = Arc::new(AtomicUsize::new(0));
    let sc = step_counter.clone();
    let final_images = Arc::new(AtomicUsize::new(0));
    let fi = final_images.clone();

    let mock: MockAiServer = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            let n = sc.fetch_add(1, Ordering::SeqCst);
            if n < 3 {
                let a = n * 2;
                let b = a + 1;
                TurnPlan::new()
                    .push_tool_call(
                        format!("c-{a}"),
                        "Read",
                        json!({"path": format!("p_{a:02}.png")}),
                    )
                    .push_tool_call(
                        format!("c-{b}"),
                        "Read",
                        json!({"path": format!("p_{b:02}.png")}),
                    )
                    .with_usage(Usage::new(1000 + (n as u64) * 500, 30))
                    .finish(FinishReason::ToolCalls)
            } else {
                let count = req
                    .raw_body
                    .to_string()
                    .matches("data:image/png;base64,")
                    .count();
                fi.store(count, Ordering::SeqCst);
                TurnPlan::new()
                    .push_text("PARALLEL_IMAGES_DONE")
                    .with_usage(Usage::new(4000, 20))
                    .finish(FinishReason::Stop)
            }
        })
        .start()
        .await
        .expect("start mock");

    let conn_id = setup_connection(dir.path(), &mock.base_url(), 2_000_000, false).await;

    let root = Arc::new(
        RootOwner::open(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("ownership"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let mut migrations = ROOT_MIGRATIONS.to_vec();
    migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
    let store = Arc::new(RootStore::open(root, &migrations).await.unwrap());
    let data = store.data_writer().unwrap();
    let state = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let mut native = NativeRegistry::default();
    crate::provide(
        &mut native,
        Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled().unwrap(),
        )),
        state,
        std::env::current_exe().unwrap(),
    )
    .unwrap();
    maka_files_native::provide(&mut native).unwrap();
    native
        .insert(
            "test.gateway".into(),
            Arc::new(move |ctx, _| {
                let tx = tx.clone();
                Box::pin(async move {
                    if let Some(sender) = tx.lock().await.take() {
                        let _ = sender.send(ctx.services());
                    }
                    NativeActivation {
                        exports: Ok(BTreeMap::new()),
                        owner: Arc::new(()),
                    }
                })
            }),
        )
        .unwrap();

    let gateway_key = Uuid::from_u128(1);
    let configuration = HostConfiguration::PublicHost {
        endpoints: serde_json::from_value(json!({
            "agent": {
                "consumer": [gateway_key],
                "import": "agent",
                "grant": {
                    "methods": ["create", "send", "work", "workReadiness"],
                    "recovery": false
                }
            }
        }))
        .unwrap(),
        product_methods: Default::default(),
    };
    let agent_pkg = test_pkg(
        "test.agent",
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: crate::IMPLEMENTATION.into(),
                },
                configuration: crate::configuration_schema().into(),
                imports: BTreeMap::from([(
                    "files".into(),
                    Import {
                        contract: maka_workspace_api::files::contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::from([(
                    crate::EXPORT.into(),
                    Export {
                        contract: crate::contract(),
                        availability: Availability::Required,
                    },
                )]),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
    );
    let files_pkg = test_pkg(
        "test.files",
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: maka_workspace_api::files::IMPLEMENTATION.into(),
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::new(),
                exports: BTreeMap::from([(
                    maka_workspace_api::files::EXPORT.into(),
                    Export {
                        contract: maka_workspace_api::files::contract(),
                        availability: Availability::Required,
                    },
                )]),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
    );
    let gateway_pkg = test_pkg(
        "test.gateway",
        Declaration {
            host: Some(EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: "test.gateway".into(),
                },
                configuration: json!({"type": "object"}).into(),
                imports: BTreeMap::from([(
                    "agent".into(),
                    Import {
                        contract: crate::contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
                exports: BTreeMap::new(),
            }),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
    );

    let deployment = Uuid::new_v4();
    let source = store
        .commit_application(
            deployment,
            0,
            serde_json::from_value(json!({
                "instances": {
                    "files": {
                        "key": Uuid::from_u128(3),
                        "package": { "source": "pinned", "package": files_pkg.application_ref() },
                        "usePackage": "host"
                    },
                    "agent": {
                        "key": Uuid::from_u128(2),
                        "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                        "usePackage": "host",
                        "configuration": {
                            "values": {
                                "permissions": {
                                    "access": "read_only",
                                    "requestPermissions": false
                                },
                                "tools": [{
                                    "name": "Read",
                                    "description": "Read a file or image",
                                    "target": { "kind": "import", "name": "files" },
                                    "method": "read",
                                    "result": "image",
                                    "confirmation": "preapproved"
                                }]
                            }
                        },
                        "bindings": {
                            "files": [{"kind": "instance", "path": ["files"], "export": maka_workspace_api::files::EXPORT}]
                        }
                    },
                    "gateway": {
                        "key": gateway_key,
                        "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                        "usePackage": "host",
                        "bindings": {
                            "agent": [{"kind": "instance", "path": ["agent"], "export": crate::EXPORT}]
                        }
                    }
                }
            }))
            .unwrap(),
            vec![],
            vec![files_pkg, agent_pkg, gateway_pkg],
        )
        .await
        .unwrap();
    store
        .select_committed_application_launch(source, serde_json::to_value(&configuration).unwrap())
        .await
        .unwrap();
    let host = Host::open_with_options(
        store.clone(),
        deployment,
        native,
        None,
        configuration,
        Options {
            lifecycle_mode: LifecycleMode::Ephemeral,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let services = rx.await.unwrap();

    let created = mutate(
        &services,
        "create",
        json!({
            "title": "Parallel Read Images Wire Prefix",
            "automaticTitle": false,
            "labels": [],
            "tools": ["Read"],
            "workspace": { "kind": "directory", "path": ws_dir.to_string_lossy() },
            "backend": {
                "kind": "model",
                "connectionId": conn_id,
                "modelId": "fixture-default"
            }
        }),
    )
    .await;
    let session_id = created["session"]["id"].as_str().unwrap().to_owned();
    let m1 = mutate(
        &services,
        "send",
        json!({"sessionId": session_id, "message": "read 6 images in pairs"}),
    )
    .await;
    wait_run(&services, &session_id, m1["messageId"].as_str().unwrap()).await;

    let stats = replay_cache::take_session_prefix_stats(&session_id);
    assert_eq!(
        final_images.load(Ordering::SeqCst),
        6,
        "expected all 6 parallel PNGs in final request"
    );
    assert!(
        stats.wire_hits >= 3 && stats.wire_misses == 0,
        "parallel tool-image steps must retain ChatWirePrefix without bailing, got {stats:?}"
    );
    assert!(
        stats.prompt_hits >= 3,
        "parallel tool-image steps must reuse StepPromptPrefix, got {stats:?}"
    );

    drop(services);
    host.shutdown().await.unwrap();
    drop(host);
    Arc::try_unwrap(store).ok().unwrap().close().await.unwrap();
}

async fn wait_execution_run(services: &NativeServices, session_id: &str, run_id: &Value) {
    let target = json!({"kind": "run", "runId": run_id});
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run completion"
        );
        let work = query(
            services,
            "work",
            json!({"sessionId": session_id, "target": target}),
        )
        .await;
        if work["kind"] == "delivered" {
            let state = work["execution"]["state"]["kind"].as_str().unwrap();
            if state == "completed" {
                break;
            }
            assert!(
                matches!(state, "admitted" | "running" | "waiting"),
                "unexpected run state: {work}"
            );
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run readiness"
        );
        let ready = query(
            services,
            "workReadiness",
            json!({"sessionId": session_id, "target": target}),
        )
        .await;
        if ready["kind"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

struct ProtocolConnectionSpec<'a> {
    slug: &'a str,
    provider: &'a str,
    default_model: &'a str,
    models: Vec<(&'a str, Value)>,
}

async fn setup_protocol_connections(
    dir: &std::path::Path,
    base_url: &str,
    specs: &[ProtocolConnectionSpec<'_>],
) -> Vec<String> {
    let root = Arc::new(
        RootOwner::create(
            &dir.join("root"),
            &RootNamespaces {
                ownership: dir.join("ownership"),
                control: dir.join("control"),
            },
        )
        .expect("create root"),
    );
    let config = Arc::new(ConfigurationStore::for_root(root).await.expect("open cfg"));
    let ids = register_protocol_connections(&config, base_url, specs).await;
    config.shutdown().await.unwrap();
    ids
}

async fn register_protocol_connections(
    config: &Arc<ConfigurationStore>,
    base_url: &str,
    specs: &[ProtocolConnectionSpec<'_>],
) -> Vec<String> {
    let mut ids = Vec::with_capacity(specs.len());
    for (idx, spec) in specs.iter().enumerate() {
        let ProtocolConnectionSpec {
            slug,
            provider: provider_name,
            default_model,
            models,
        } = spec;
        let rev = config.catalog().await.unwrap().revision;
        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": provider_name
        });
        let enabled_ids: Vec<&str> = models.iter().map(|(id, _)| *id).collect();
        let mut overrides = serde_json::Map::new();
        for (id, ov) in models {
            overrides.insert((*id).to_owned(), ov.clone());
        }
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": rev,
                    "connection": {
                        "slug": slug,
                        "name": slug,
                        "provider": provider,
                        "configuration": {"baseUrl": base_url},
                        "enabled": true,
                        "enabledModelIds": enabled_ids,
                        "modelOverrides": overrides,
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap()
        else {
            panic!("expected committed connection for {slug}");
        };
        let LoginPreparation::Ready(login) = config
            .prepare_oauth_login(
                serde_json::from_value(json!({
                    "expectedCredential": null,
                    "attemptId": Uuid::new_v4(),
                    "target": {
                        "kind": "existing",
                        "expected": {
                            "connectionId": connection.connection_id,
                            "revision": connection.revision,
                            "provider": provider,
                            "slug": slug,
                            "configuration": {"baseUrl": base_url}
                        },
                        "configuration": {"baseUrl": base_url}
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": {"apiKey": "test-key"}
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap()
        else {
            panic!("expected ready login for {slug}");
        };
        assert!(login.claim().await.unwrap());
        assert!(matches!(
            login
                .complete(
                    Credential {
                        secret: "test-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .unwrap(),
            LoginCompletion::Committed(_)
        ));
        if idx == 0 {
            let rev = config.catalog().await.unwrap().revision;
            assert!(matches!(
                config
                    .set_default_target(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": rev,
                            "target": {
                                "connectionId": connection.connection_id,
                                "modelId": default_model
                            }
                        }))
                        .unwrap(),
                    )
                    .await
                    .unwrap(),
                CatalogMutationResult::Committed { .. }
            ));
        }
        ids.push(connection.connection_id);
    }
    ids
}

async fn close_opened_host(opened: OpenedHost) {
    let OpenedHost {
        host,
        services,
        store,
    } = opened;
    drop(services);
    host.shutdown().await.unwrap();
    drop(host);
    Arc::try_unwrap(store)
        .ok()
        .expect("unique store")
        .close()
        .await
        .unwrap();
}

fn normalize_session_id_bytes(raw: &[u8], from_session_id: &str, to_session_id: &str) -> Vec<u8> {
    let text = String::from_utf8(raw.to_vec()).expect("UTF-8 JSON wire payload");
    text.replace(from_session_id, to_session_id).into_bytes()
}

#[tokio::test]
async fn cross_run_wire_prefix_reuses_and_matches_cold_reopen_for_all_protocols() {
    let protocols = [
        (
            "openai-chat",
            "openai-compatible",
            "openai-chat-completions",
            maka_mock_ai::Protocol::OpenaiChatCompletions,
        ),
        (
            "openai-responses",
            "openai-responses-compatible",
            "openai-responses",
            maka_mock_ai::Protocol::OpenaiResponsesHttp,
        ),
        (
            "anthropic",
            "anthropic-compatible",
            "anthropic-messages",
            maka_mock_ai::Protocol::AnthropicMessages,
        ),
    ];

    let turns = [
        ("Turn 1 question about alpha", "Turn 1 answer alpha"),
        ("Turn 2 follow-up about beta", "Turn 2 answer beta"),
        ("Turn 3 final check about gamma", "Turn 3 answer gamma"),
    ];

    for (label, provider_name, api_protocol, expected_wire_protocol) in protocols {
        let ws_dir = tempfile::tempdir().unwrap();

        let run_scenario = |cold_between_turns: bool| {
            let ws_path = ws_dir.path().to_path_buf();
            async move {
                let captured = Arc::new(StdMutex::new(
                    Vec::<(maka_mock_ai::Protocol, Vec<u8>)>::new(),
                ));
                let captured_c = captured.clone();
                let turn_idx = Arc::new(AtomicUsize::new(0));
                let turn_idx_c = turn_idx.clone();
                let mock: MockAiServer = MockAiBuilder::new()
                    .control(ControlPlaneConfig {
                        models: vec![ModelEntry::simple("fixture-default")],
                        ..Default::default()
                    })
                    .handler_fn(move |req: &NormalizedRequest, _ctx| {
                        captured_c
                            .lock()
                            .unwrap()
                            .push((req.protocol, req.raw_wire_bytes.to_vec()));
                        let idx = turn_idx_c.fetch_add(1, Ordering::SeqCst);
                        let reply = turns
                            .get(idx)
                            .map(|(_, answer)| *answer)
                            .unwrap_or("fallback");
                        TurnPlan::new()
                            .push_text(reply)
                            .with_usage(Usage::new(100 + idx as u64 * 50, 20))
                            .finish(FinishReason::Stop)
                    })
                    .start()
                    .await
                    .expect("start mock");

                let dir = tempfile::tempdir().unwrap();
                let conn_ids = setup_protocol_connections(
                    dir.path(),
                    &mock.base_url(),
                    &[ProtocolConnectionSpec {
                        slug: label,
                        provider: provider_name,
                        default_model: "fixture-default",
                        models: vec![(
                            "fixture-default",
                            json!({
                                "contextWindow": 128_000,
                                "codeMode": false,
                                "apiProtocol": api_protocol,
                            }),
                        )],
                    }],
                )
                .await;
                let conn_id = conn_ids[0].clone();

                let (mut opened, deployment) = open_host(dir.path(), &ws_path, None).await;
                let created = mutate(
                    &opened.services,
                    "create",
                    json!({
                        "title": format!("Cross-Run Wire {label}"),
                        "automaticTitle": false,
                        "labels": [],
                        "tools": [],
                        "workspace": { "kind": "directory", "path": ws_path.to_string_lossy() },
                        "backend": {
                            "kind": "model",
                            "connectionId": conn_id,
                            "modelId": "fixture-default"
                        }
                    }),
                )
                .await;
                let session_id = created["session"]["id"].as_str().unwrap().to_owned();
                let mut per_turn_stats = Vec::new();

                for (idx, (prompt_text, _)) in turns.iter().enumerate() {
                    if cold_between_turns && idx > 0 {
                        close_opened_host(opened).await;
                        (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
                    }
                    let sent = mutate(
                        &opened.services,
                        "send",
                        json!({"sessionId": session_id, "message": prompt_text}),
                    )
                    .await;
                    wait_run(
                        &opened.services,
                        &session_id,
                        sent["messageId"].as_str().unwrap(),
                    )
                    .await;
                    per_turn_stats.push(replay_cache::take_session_prefix_stats(&session_id));
                }

                close_opened_host(opened).await;
                let requests = captured.lock().unwrap().clone();
                (session_id, per_turn_stats, requests)
            }
        };

        let (warm_session, warm_stats, warm_reqs) = run_scenario(false).await;
        let (cold_session, cold_stats, cold_reqs) = run_scenario(true).await;

        assert_eq!(warm_reqs.len(), 3, "{label}: expected 3 warm requests");
        assert_eq!(cold_reqs.len(), 3, "{label}: expected 3 cold requests");

        for (idx, (proto, _)) in warm_reqs.iter().enumerate() {
            let matches_proto = match expected_wire_protocol {
                maka_mock_ai::Protocol::OpenaiResponsesHttp => matches!(
                    *proto,
                    maka_mock_ai::Protocol::OpenaiResponsesHttp
                        | maka_mock_ai::Protocol::OpenaiResponsesWs
                ),
                other => *proto == other,
            };
            assert!(
                matches_proto,
                "{label}: turn {idx} hit unexpected protocol {proto:?} (expected {expected_wire_protocol:?})"
            );
        }

        assert_eq!(
            (
                warm_stats[0].inherited_wire_hits,
                warm_stats[0].inherited_wire_reused_messages,
            ),
            (0, 0),
            "{label}: turn 1 must encode cold from message 0"
        );
        for (idx, expected_reused) in [(1usize, 2usize), (2usize, 4usize)] {
            assert_eq!(
                warm_stats[idx].inherited_hits,
                1,
                "{label}: turn {} must hit inherited prompt prefix, got {:?}",
                idx + 1,
                warm_stats[idx]
            );
            assert_eq!(
                (
                    warm_stats[idx].inherited_wire_hits,
                    warm_stats[idx].inherited_wire_reused_messages,
                ),
                (1, expected_reused),
                "{label}: turn {} must reuse {expected_reused} already-encoded messages in ChatWirePrefix::prepare, got {:?}",
                idx + 1,
                warm_stats[idx]
            );
            assert_eq!(
                (
                    cold_stats[idx].inherited_wire_hits,
                    cold_stats[idx].inherited_wire_reused_messages,
                ),
                (0, 0),
                "{label}: cold turn {} must encode from prior = None, got {:?}",
                idx + 1,
                cold_stats[idx]
            );
            let normalized_cold =
                normalize_session_id_bytes(&cold_reqs[idx].1, &cold_session, &warm_session);
            assert_eq!(
                warm_reqs[idx].1,
                normalized_cold,
                "{label}: warm cross-run wire bytes on turn {} must match cold prior=None byte-for-byte",
                idx + 1
            );
        }
    }
}

#[tokio::test]
async fn cross_run_wire_prefix_invalidates_and_matches_cold_on_model_system_compaction_and_rollback()
 {
    let ws_dir = tempfile::tempdir().unwrap();

    let run_sequence = |cold_between_turns: bool| {
        let ws_path = ws_dir.path().to_path_buf();
        async move {
            let captured = Arc::new(StdMutex::new(Vec::<(bool, Vec<u8>)>::new()));
            let captured_c = captured.clone();
            let step_counter = Arc::new(AtomicUsize::new(0));
            let step_counter_c = step_counter.clone();
            let mock: MockAiServer = MockAiBuilder::new()
                .control(ControlPlaneConfig {
                    models: vec![
                        ModelEntry::simple("fixture-chat-a"),
                        ModelEntry::simple("fixture-chat-b"),
                        ModelEntry::simple("fixture-responses"),
                    ],
                    ..Default::default()
                })
                .handler_fn(move |req: &NormalizedRequest, _ctx| {
                    let is_summary = req
                        .raw_wire_bytes
                        .windows(b"CUSTOM_COMPACT_MARKER".len())
                        .any(|w| w == b"CUSTOM_COMPACT_MARKER");
                    captured_c
                        .lock()
                        .unwrap()
                        .push((is_summary, req.raw_wire_bytes.to_vec()));
                    if is_summary {
                        return TurnPlan::new()
                            .push_text("MANUAL_COMPACT_SUMMARY_BODY")
                            .with_usage(Usage::new(200, 30))
                            .finish(FinishReason::Stop);
                    }
                    let n = step_counter_c.fetch_add(1, Ordering::SeqCst);
                    TurnPlan::new()
                        .push_text(format!("REPLY_{n}"))
                        .with_usage(Usage::new(120 + n as u64 * 20, 20))
                        .finish(FinishReason::Stop)
                })
                .start()
                .await
                .expect("start mock");

            let dir = tempfile::tempdir().unwrap();
            let conn_ids = setup_protocol_connections(
                dir.path(),
                &mock.base_url(),
                &[
                    ProtocolConnectionSpec {
                        slug: "chat-conn",
                        provider: "openai-compatible",
                        default_model: "fixture-chat-a",
                        models: vec![
                            (
                                "fixture-chat-a",
                                json!({
                                    "contextWindow": 128_000,
                                    "codeMode": false,
                                    "apiProtocol": "openai-chat-completions",
                                }),
                            ),
                            (
                                "fixture-chat-b",
                                json!({
                                    "contextWindow": 128_000,
                                    "codeMode": false,
                                    "apiProtocol": "openai-chat-completions",
                                }),
                            ),
                        ],
                    },
                    ProtocolConnectionSpec {
                        slug: "responses-conn",
                        provider: "openai-responses-compatible",
                        default_model: "fixture-responses",
                        models: vec![(
                            "fixture-responses",
                            json!({
                                "contextWindow": 128_000,
                                "codeMode": false,
                                "apiProtocol": "openai-responses",
                            }),
                        )],
                    },
                ],
            )
            .await;
            let chat_conn = conn_ids[0].clone();
            let responses_conn = conn_ids[1].clone();

            let (mut opened, deployment) = open_host(dir.path(), &ws_path, None).await;
            let created = mutate(
                &opened.services,
                "create",
                json!({
                    "title": "Invalidation Matrix",
                    "automaticTitle": false,
                    "labels": [],
                    "tools": [],
                    "workspace": { "kind": "directory", "path": ws_path.to_string_lossy() },
                    "backend": {
                        "kind": "model",
                        "connectionId": chat_conn,
                        "modelId": "fixture-chat-a"
                    }
                }),
            )
            .await;
            let session_id = created["session"]["id"].as_str().unwrap().to_owned();
            let mut stats = Vec::new();

            async fn send_turn(
                opened: &OpenedHost,
                sid: &str,
                msg: &str,
            ) -> replay_cache::PrefixReuseStats {
                let sent = mutate(
                    &opened.services,
                    "send",
                    json!({"sessionId": sid, "message": msg}),
                )
                .await;
                wait_run(&opened.services, sid, sent["messageId"].as_str().unwrap()).await;
                replay_cache::take_session_prefix_stats(sid)
            }

            // Turn 1: cold Chat model A.
            stats.push(send_turn(&opened, &session_id, "T1 initial chat-a").await);

            // Turn 2: switch to Chat model B (same wire codec, different model ID ->
            // StepPromptPrefix misses on target_digest, WirePrefixHandoff MUST still hit).
            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            let _ = mutate(
                &opened.services,
                "selectBackend",
                json!({
                    "sessionId": session_id,
                    "backend": {
                        "kind": "model",
                        "connectionId": chat_conn,
                        "modelId": "fixture-chat-b"
                    }
                }),
            )
            .await;
            stats.push(send_turn(&opened, &session_id, "T2 same-codec chat-b").await);

            // Turn 3: switch to Responses protocol (codec changes -> wire handoff must miss and re-seed).
            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            let _ = mutate(
                &opened.services,
                "selectBackend",
                json!({
                    "sessionId": session_id,
                    "backend": {
                        "kind": "model",
                        "connectionId": responses_conn,
                        "modelId": "fixture-responses"
                    }
                }),
            )
            .await;
            stats.push(send_turn(&opened, &session_id, "T3 switched to responses").await);

            // Turn 4: follow-up on Responses -> must reuse the freshly seeded Responses wire.
            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            stats.push(send_turn(&opened, &session_id, "T4 responses reuse").await);

            // Turn 5: change system prompt -> prefix_identity at index 0 changes -> wire must miss and re-seed.
            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            let current_sys = query(
                &opened.services,
                "systemPrompt",
                json!({"sessionId": session_id}),
            )
            .await;
            let set_sys = mutate(
                &opened.services,
                "setSystemPrompt",
                json!({
                    "sessionId": session_id,
                    "expectedRevision": current_sys["revision"],
                    "prompt": "Updated system instruction for invalidation check."
                }),
            )
            .await;
            assert_eq!(
                set_sys["kind"], "committed",
                "setSystemPrompt failed: {set_sys}"
            );
            stats.push(send_turn(&opened, &session_id, "T5 after system prompt change").await);

            // Turn 6: follow-up with updated system prompt -> must hit wire reuse again.
            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            stats.push(send_turn(&opened, &session_id, "T6 reuse after system change").await);

            // Manual compaction -> Turn 7 must miss pre-compaction wire and match cold byte-for-byte.
            let compacted = mutate(
                &opened.services,
                "compact",
                json!({
                    "sessionId": session_id,
                    "model": {
                        "connectionId": responses_conn,
                        "modelId": "fixture-responses"
                    },
                    "thinkingLevel": null,
                    "prompt": "CUSTOM_COMPACT_MARKER"
                }),
            )
            .await;
            assert_eq!(compacted["kind"], "started", "compact failed: {compacted}");
            wait_execution_run(
                &opened.services,
                &session_id,
                &compacted["execution"]["runId"],
            )
            .await;
            let _ = replay_cache::take_session_prefix_stats(&session_id);

            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            stats.push(send_turn(&opened, &session_id, "T7 after manual compaction").await);

            // Turn 8: follow-up after compaction -> must hit post-compaction wire reuse.
            if cold_between_turns {
                close_opened_host(opened).await;
                (opened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
            }
            stats.push(send_turn(&opened, &session_id, "T8 reuse after compaction").await);

            close_opened_host(opened).await;
            let main_reqs: Vec<Vec<u8>> = captured
                .lock()
                .unwrap()
                .iter()
                .filter(|(is_summary, _)| !*is_summary)
                .map(|(_, bytes)| bytes.clone())
                .collect();
            (session_id, stats, main_reqs)
        }
    };

    let (warm_session, warm_stats, warm_reqs) = run_sequence(false).await;
    let (cold_session, cold_stats, cold_reqs) = run_sequence(true).await;

    assert_eq!(warm_reqs.len(), 8, "expected 8 main warm requests");
    assert_eq!(cold_reqs.len(), 8, "expected 8 main cold requests");

    assert_eq!(
        warm_stats[1].inherited_hits, 0,
        "model switch must miss StepPromptPrefix, got {:?}",
        warm_stats[1]
    );
    assert_eq!(
        warm_stats[1].inherited_wire_hits, 1,
        "StepPromptPrefix miss must not discard WirePrefixHandoff on same codec, got {:?}",
        warm_stats[1]
    );
    assert_eq!(
        warm_stats[2].inherited_wire_hits, 0,
        "codec change must miss"
    );
    assert_eq!(
        warm_stats[3].inherited_wire_hits, 1,
        "turn after codec change must hit"
    );
    assert_eq!(
        warm_stats[4].inherited_wire_hits, 0,
        "system prompt change must miss"
    );
    assert_eq!(
        warm_stats[5].inherited_wire_hits, 1,
        "turn after system prompt change must hit"
    );
    assert_eq!(
        warm_stats[6].inherited_wire_hits, 0,
        "compaction must invalidate pre-compaction wire"
    );
    assert_eq!(
        warm_stats[7].inherited_wire_hits, 1,
        "turn after compaction must hit"
    );

    for idx in 0..8 {
        assert_eq!(
            cold_stats[idx].inherited_wire_hits,
            0,
            "cold turn {} must encode from prior=None",
            idx + 1
        );
        let normalized_cold =
            normalize_session_id_bytes(&cold_reqs[idx], &cold_session, &warm_session);
        assert_eq!(
            warm_reqs[idx],
            normalized_cold,
            "turn {} warm wire payload must match cold prior=None byte-for-byte",
            idx + 1
        );
    }

    // History rollback & diverged prefix boundary check on WirePrefixHandoff::extend:
    let resources = ModelPreparationResources::new(
        maka_capabilities::model_preparation::PreparationPolicy::default(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (prep_root, prep_lease, io) = test_preparation_io(dir.path()).await;
    let provider = test_chat_provider_config();
    let options = json!({});
    let settings = maka_agent_engine::preparation::PromptSettings {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        codex: None,
        language: maka_agent_facts::language::Language::EN,
        provider: &provider,
        options: &options,
        context_window: None,
        tool_choice: maka_agent_facts::model::request::ToolChoiceMode::Auto,
    };
    let cancel = CancellationToken::new();
    let settings_ref = &settings;
    let make_snapshot = |msgs: Vec<maka_model::prompt::Message>| {
        let io = io.clone();
        let resources = resources.clone();
        let cancel = cancel.clone();
        async move {
            let mut builder = preparation::PromptBuilder::new(io, resources, &cancel)
                .await
                .unwrap();
            for m in msgs {
                builder.append(m).await.unwrap();
            }
            let (prompt, snapshot) = preparation::prepare_dispatch_prompt(
                builder,
                settings_ref,
                &cancel,
                Arc::new("sys".into()),
            )
            .await
            .unwrap();
            (prompt, snapshot.expect("shared snapshot"))
        }
    };

    let assistant_msg = |text: &str| maka_model::prompt::Message::Assistant {
        content: vec![maka_model::prompt::AssistantPart::Text {
            text: text.into(),
            provider_options: None,
        }],
        provider_options: None,
    };
    let (mut p_base, snap_base) = make_snapshot(vec![
        maka_model::prompt::Message::user("u1"),
        assistant_msg("a1"),
    ])
    .await;
    let base_wire = snap_base
        .prepare_chat_wire(&mut p_base, &settings, &[], None, &cancel)
        .await
        .unwrap()
        .expect("base wire");
    let base_root = snap_base
        .prefix_identity(base_wire.messages())
        .await
        .unwrap()
        .expect("base root");
    let owner = maka_agent_facts::durable::RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };
    let encoding =
        maka_model::WireEncoding::new(settings.language, settings.provider, settings.options, &[])
            .unwrap();
    let mk_handoff = |wire: maka_model::ChatWirePrefix| {
        wire_prefix::WirePrefixHandoff::from_parts(
            owner.clone(),
            "sess-1".into(),
            wire,
            base_root.clone(),
        )
    };

    drop(snap_base);
    drop(base_wire);
    p_base.close().await.unwrap();
    drop(p_base);

    let other_owner = maka_agent_facts::durable::RunOwner {
        deployment: Uuid::new_v4(),
        namespace: owner.namespace.clone(),
    };
    let cases = [
        (
            "rolled-back shorter history",
            &owner,
            "sess-1",
            encoding.codec(),
            vec![maka_model::prompt::Message::user("u1")],
        ),
        (
            "diverged history prefix",
            &owner,
            "sess-1",
            encoding.codec(),
            vec![
                maka_model::prompt::Message::user("u1-edited"),
                assistant_msg("a1"),
                maka_model::prompt::Message::user("u2"),
            ],
        ),
        (
            "owner mismatch",
            &other_owner,
            "sess-1",
            encoding.codec(),
            vec![
                maka_model::prompt::Message::user("u1"),
                assistant_msg("a1"),
                maka_model::prompt::Message::user("u2"),
            ],
        ),
        (
            "session mismatch",
            &owner,
            "sess-other",
            encoding.codec(),
            vec![
                maka_model::prompt::Message::user("u1"),
                assistant_msg("a1"),
                maka_model::prompt::Message::user("u2"),
            ],
        ),
        (
            "codec mismatch",
            &owner,
            "sess-1",
            "different-codec",
            vec![
                maka_model::prompt::Message::user("u1"),
                assistant_msg("a1"),
                maka_model::prompt::Message::user("u2"),
            ],
        ),
    ];
    for (case_label, check_owner, check_session, check_codec, target_msgs) in cases {
        let (mut p_tmp, snap_tmp) = make_snapshot(vec![
            maka_model::prompt::Message::user("u1"),
            assistant_msg("a1"),
        ])
        .await;
        let tmp_wire = snap_tmp
            .prepare_chat_wire(&mut p_tmp, &settings, &[], None, &cancel)
            .await
            .unwrap()
            .expect("tmp wire");
        drop(snap_tmp);
        let (p_target, snap_target) = make_snapshot(target_msgs).await;
        assert!(
            mk_handoff(tmp_wire)
                .extend(check_owner, check_session, check_codec, &snap_target)
                .await
                .unwrap()
                .is_none(),
            "{case_label} must reject wire handoff"
        );
        drop(snap_target);
        p_target.close().await.unwrap();
        drop(p_target);
        p_tmp.close().await.unwrap();
        drop(p_tmp);
    }
    drop(io);
    prep_lease.finish();
    Arc::try_unwrap(prep_root)
        .ok()
        .expect("unique prep root")
        .close()
        .await
        .unwrap();
}

async fn test_preparation_io(
    dir: &std::path::Path,
) -> (
    Arc<RootStore>,
    maka_event_log::root_store::SessionWorkLease,
    maka_agent_engine::preparation::PreparationIo,
) {
    let owner_root = Arc::new(
        RootOwner::create(
            &dir.join("prep-root"),
            &RootNamespaces {
                ownership: dir.join("prep-ownership"),
                control: dir.join("prep-control"),
            },
        )
        .expect("create prep root"),
    );
    let catalog: Vec<maka_event_log::migration::Migration> = ROOT_MIGRATIONS.to_vec();
    let root = Arc::new(RootStore::open(owner_root, &catalog).await.unwrap());
    let session = root
        .create_session("wire-prefix-test", "fp-wire", &json!({}), 1)
        .await
        .unwrap();
    let (work_lease, _effects) = session
        .work_scope(None)
        .await
        .unwrap()
        .accept(CancellationToken::new());
    let io = maka_agent_engine::preparation::PreparationIo::new(&work_lease.store()).unwrap();
    (root, work_lease, io)
}

fn test_chat_provider_config() -> maka_model::ProviderConfig {
    maka_model::ProviderConfig {
        remote: None,
        adapter: None,
        connection_id: None,
        capabilities: Default::default(),
        input_modalities: Default::default(),
        media_transport: Default::default(),
        image_input: None,
        network: maka_network::Policy::default(),
        kind: maka_model::ProviderKind::OpenaiChatCompletions,
        model: "gpt-test".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        auth: maka_model::ProviderAuth::ApiKey("key".into()),
        headers: Default::default(),
        body_overlay: None,
        request_compression: Default::default(),
    }
}

#[tokio::test]
async fn prompt_handoffs_retains_over_64_sessions_and_sweeps_evicted_handles() {
    let resources = ModelPreparationResources::new(
        maka_capabilities::model_preparation::PreparationPolicy::default(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (prep_root, prep_lease, io) = test_preparation_io(dir.path()).await;
    let provider = test_chat_provider_config();
    let options = json!({});
    let settings = maka_agent_engine::preparation::PromptSettings {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        codex: None,
        language: maka_agent_facts::language::Language::EN,
        provider: &provider,
        options: &options,
        context_window: None,
        tool_choice: maka_agent_facts::model::request::ToolChoiceMode::Auto,
    };
    let cancel = CancellationToken::new();
    let owner = maka_agent_facts::durable::RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };

    let settings_ref = &settings;
    let make_wire_handoff =
        |session: String,
         payload: &str,
         res: &ModelPreparationResources,
         io: &maka_agent_engine::preparation::PreparationIo| {
            let owner = owner.clone();
            let payload = payload.to_owned();
            let res = res.clone();
            let io = io.clone();
            let cancel = cancel.clone();
            async move {
                let mut builder = preparation::PromptBuilder::new(io, res.clone(), &cancel)
                    .await
                    .unwrap();
                builder
                    .append(maka_model::prompt::Message::user(payload))
                    .await
                    .unwrap();
                let (mut prompt, snapshot) = preparation::prepare_dispatch_prompt(
                    builder,
                    settings_ref,
                    &cancel,
                    Arc::new("sys".into()),
                )
                .await
                .unwrap();
                let snapshot = snapshot.expect("snapshot");
                let wire = snapshot
                    .prepare_chat_wire(&mut prompt, settings_ref, &[], None, &cancel)
                    .await
                    .unwrap()
                    .expect("wire");
                let root = snapshot
                    .prefix_identity(wire.messages())
                    .await
                    .unwrap()
                    .expect("root");
                prompt.close().await.unwrap();
                let handoff =
                    wire_prefix::WirePrefixHandoff::from_parts(owner, session, wire, root);
                let bytes = handoff.heap_bytes();
                res.retain_idle(handoff, bytes)
                    .expect("retain wire handoff")
            }
        };

    // 1. Over 64 concurrent sessions (96) must all survive without a 64-entry cap.
    let handoffs = replay_cache::PromptHandoffs::default();
    for i in 0..96usize {
        let cached = make_wire_handoff(format!("sess-{i}"), "hello", &resources, &io).await;
        handoffs.put(None, Some(cached));
    }
    assert_eq!(
        handoffs.len(),
        96,
        "all 96 concurrent sessions must remain indexed in PromptHandoffs"
    );
    for i in 0..96usize {
        let taken = handoffs
            .take(&owner, &format!("sess-{i}"))
            .unwrap_or_else(|| panic!("session sess-{i} must not be evicted by a 64-entry cap"));
        assert!(
            taken.wire.and_then(|w| w.take()).is_some(),
            "session sess-{i} wire handle must still be retained"
        );
    }
    assert_eq!(handoffs.len(), 0);

    // 2. Multi-round sweep after >= 64 live entries survive sweep #1:
    //    real Resident::admit() partial FIFO eviction + continuous unique-session puts
    //    must keep sweeping dead entries and converge map capacity instead of stalling.
    let tight_res =
        ModelPreparationResources::new(maka_capabilities::model_preparation::PreparationPolicy {
            staging_bytes: 2 * 1024 * 1024,
            resident_bytes: 2 * 1024 * 1024,
            progress_bytes: 512 * 1024,
            work_bytes: 256 * 1024,
        })
        .unwrap();
    let payload_8k = "x".repeat(8 * 1024);
    let sweep_handoffs = replay_cache::PromptHandoffs::default();

    // Seed 80 distinct live sessions so sweep #1 (at put 64) leaves >= 64 live entries.
    let mut next_id = 0usize;
    for _ in 0..80 {
        let cached =
            make_wire_handoff(format!("sweep-{next_id}"), &payload_8k, &tight_res, &io).await;
        sweep_handoffs.put(None, Some(cached));
        next_id += 1;
    }
    assert_eq!(
        sweep_handoffs.len(),
        80,
        "all 80 seeded sessions must survive sweep #1"
    );

    // Trigger real Resident::admit() partial FIFO eviction and keep inserting unique sessions
    // across 4 subsequent sweep rounds (400 unique sessions total).
    for _round in 0..4 {
        let staged = tight_res.reserve_staging(64 * 1024).await.unwrap();
        let active = staged.promote(1_600 * 1024).await.unwrap();
        drop(active);
        for _ in 0..80 {
            let cached =
                make_wire_handoff(format!("sweep-{next_id}"), &payload_8k, &tight_res, &io).await;
            sweep_handoffs.put(None, Some(cached));
            next_id += 1;
        }
    }
    assert!(
        sweep_handoffs.len() < 200,
        "dead entries from 400 unique sessions must be reclaimed across subsequent sweeps, got len={}",
        sweep_handoffs.len()
    );
    let latest_id = next_id - 1;
    let latest = sweep_handoffs
        .take(&owner, &format!("sweep-{latest_id}"))
        .expect("most recent session must remain indexed");
    assert!(
        latest.wire.and_then(|w| w.take()).is_some(),
        "most recent session wire must still be retained"
    );

    // Evict nearly everything and push one more sweep to verify HashMap capacity converges.
    let staged = tight_res.reserve_staging(64 * 1024).await.unwrap();
    let active = staged.promote(2 * 1024 * 1024 - 64 * 1024).await.unwrap();
    drop(active);
    let live_budget = sweep_handoffs.len().max(64);
    for _ in 0..=live_budget {
        let cached =
            make_wire_handoff(format!("post-evict-{next_id}"), "hello", &resources, &io).await;
        sweep_handoffs.put(None, Some(cached));
        next_id += 1;
    }
    assert!(
        sweep_handoffs.len() <= live_budget + 8,
        "post-eviction sweep must clear evicted entries, got len={}",
        sweep_handoffs.len()
    );
    assert!(
        sweep_handoffs.capacity() <= 512,
        "HashMap capacity must stay bounded after sweep shrink, got capacity={}",
        sweep_handoffs.capacity()
    );
    drop(sweep_handoffs);
    drop(handoffs);
    drop(io);
    prep_lease.finish();
    Arc::try_unwrap(prep_root)
        .ok()
        .expect("unique prep root")
        .close()
        .await
        .unwrap();
}

/// Copies a chat of another app into Maka, sends one more message there and returns the
/// request that the provider gets for it.
async fn continue_imported_chat(
    app: &str,
    rows: &[Value],
    provider: &str,
    protocol: &str,
) -> Value {
    continue_and_inspect_imported_chat(app, rows, provider, protocol)
        .await
        .0
}

/// Also returns what the request inspector shows for the same request, after its prompt is gone.
async fn continue_and_inspect_imported_chat(
    app: &str,
    rows: &[Value],
    provider: &str,
    protocol: &str,
) -> (Value, Vec<Value>) {
    let (root, file, chat_id) = match app {
        "codex" => (
            ".codex",
            "sessions/rollout-chat.jsonl",
            &rows[0]["payload"]["id"],
        ),
        "deepseek_harness" => (
            ".deepseek",
            "sessions/project/chat/session.jsonl",
            &rows[0]["id"],
        ),
        _ => (".claude", "projects/demo/chat.jsonl", &rows[0]["sessionId"]),
    };
    let sent = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let requests = sent.clone();
    let mock = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            requests.lock().unwrap().push(req.raw_body.clone());
            TurnPlan::text("fine")
        })
        .start()
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ws_path = dir.path().join("ws");
    let source = dir.path().join("sources").join(root);
    std::fs::create_dir_all(&ws_path).unwrap();
    std::fs::create_dir_all(source.join(file).parent().unwrap()).unwrap();
    let chat: String = rows.iter().map(|row| format!("{row}\n")).collect();
    std::fs::write(source.join(file), chat).unwrap();
    let conn_ids = setup_protocol_connections(
        dir.path(),
        &mock.base_url(),
        &[ProtocolConnectionSpec {
            slug: "imported",
            provider,
            default_model: "fixture-default",
            models: vec![(
                "fixture-default",
                json!({"contextWindow": 128_000, "codeMode": false, "apiProtocol": protocol}),
            )],
        }],
    )
    .await;

    let (opened, _) = open_host(dir.path(), &ws_path, None).await;
    let saved = mutate(
        &opened.services,
        "import",
        json!({
            "kind": "save_source",
            "revision": 0,
            "id": null,
            "name": app,
            "location": {"kind": app, "path": source.to_string_lossy()}
        }),
    )
    .await;
    let preview = query(
        &opened.services,
        "imports",
        json!({
            "kind": "preview",
            "source": {"id": saved["sources"][0]["id"], "revision": saved["revision"]},
            "entry": {"sessionId": chat_id, "path": file},
            "digest": null,
            "after": 0
        }),
    )
    .await;
    assert_eq!(preview["kind"], "preview", "{preview}");
    let copied = mutate(
        &opened.services,
        "import",
        json!({
            "kind": "copy",
            "selection": preview["preview"]["selection"],
            "path": ws_path.to_string_lossy(),
            "title": "Imported"
        }),
    )
    .await;
    let session_id = copied["session"]["id"].as_str().unwrap();
    let mut run = None;
    for text in ["Go on", "Thanks"] {
        let message = mutate(
            &opened.services,
            "send",
            json!({
                "sessionId": session_id,
                "message": text,
                "backend": {
                    "kind": "model",
                    "connectionId": conn_ids[0],
                    "modelId": "fixture-default"
                }
            }),
        )
        .await;
        wait_run(
            &opened.services,
            session_id,
            message["messageId"].as_str().unwrap(),
        )
        .await;
        let page = query(
            &opened.services,
            "history",
            json!({"sessionId": session_id, "position": {"kind": "tail"}}),
        )
        .await;
        let position = page["chunks"].as_array().unwrap().last().unwrap()["position"].clone();
        run.get_or_insert((position, Value::Null)).1 = page["through"].clone();
    }
    // The prompt of the first run is deleted with the end of the second one.
    let (position, through) = run.unwrap();
    let mut input = json!({"sessionId": session_id, "through": through, "position": position});
    let requests = query(&opened.services, "historyRequests", input.clone()).await;
    input["attemptId"] = requests["requests"][0]["attemptId"].clone();
    input["section"] = json!("messages");
    let mut inspected = Vec::new();
    loop {
        let page = query(&opened.services, "historyRequestContext", input.clone()).await;
        assert_eq!(page["fidelity"], "reconstructed", "{page}");
        inspected.extend(page["messages"].as_array().unwrap().iter().cloned());
        let Some(next) = page.get("nextCursor").filter(|next| !next.is_null()) else {
            break;
        };
        input["cursor"] = next.clone();
    }
    close_opened_host(opened).await;
    let sent = std::mem::take(&mut *sent.lock().unwrap());
    (sent.into_iter().next().expect("a request"), inspected)
}

#[tokio::test]
async fn imported_claude_thinking_is_sent_without_its_signature() {
    let mut parent = Value::Null;
    let chat: Vec<Value> = [
        ("user", json!({"type": "text", "text": "Plan the cache"})),
        (
            "assistant",
            json!({"type": "thinking", "thinking": "I should ask.", "signature": "SIGNED"}),
        ),
        (
            "assistant",
            json!({"type": "server_tool_use", "id": "srvtoolu_1", "name": "advisor", "input": {}}),
        ),
        (
            "assistant",
            json!({
                "type": "advisor_tool_result",
                "tool_use_id": "srvtoolu_1",
                "content": {"type": "advisor_result", "text": "Measure first."}
            }),
        ),
        (
            "assistant",
            json!({"type": "redacted_thinking", "data": "SIGNED"}),
        ),
        (
            "assistant",
            json!({"type": "text", "text": "I will measure first."}),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (role, block))| {
        let id = format!("row-{index}");
        let row = json!({
            "type": role, "uuid": id, "parentUuid": parent, "sessionId": "chat", "cwd": "/work",
            "timestamp": format!("2026-12-27T00:00:{index:02}.000Z"),
            "message": {"id": id, "role": role, "content": [block]},
        });
        parent = json!(id);
        row
    })
    .collect();

    let body = continue_imported_chat(
        "claude_code",
        &chat,
        "anthropic-compatible",
        "anthropic-messages",
    )
    .await;
    let blocks: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .map(|block| block["type"].as_str().unwrap())
        .collect();
    assert_eq!(blocks[..4], ["text", "tool_use", "tool_result", "text"]);
    assert!(!blocks.iter().any(|kind| kind.contains("thinking")));
    assert!(!body.to_string().contains("SIGNED"));

    let body = continue_imported_chat(
        "claude_code",
        &chat,
        "openai-compatible",
        "openai-chat-completions",
    )
    .await
    .to_string();
    assert!(body.contains("I should ask.") && !body.contains("SIGNED"));
}

#[tokio::test]
async fn imported_media_continues_with_file_references_and_keeps_opaque_blocks_off_wire() {
    let item = |payload: Value| json!({"type":"response_item","payload":payload});
    let request = continue_imported_chat(
        "codex",
        &[
            json!({"type":"session_meta","payload":{"id":"chat","cwd":"/work"}}),
            item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Read it"}]})),
            item(json!({"type":"function_call","call_id":"read","name":"read_file","arguments":"{}"})),
            item(json!({"type":"function_call_output","call_id":"read","output":[
                {"type":"input_text","text":"file result"},
                {"type":"encrypted_content","encrypted_content":"opaque-evidence"},
                {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"YWFh".repeat(16384)}}
            ]})),
        ],
        "openai-responses-compatible",
        "openai-responses",
    )
    .await;
    let output = request["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output" && item["call_id"] == "read")
        .unwrap()["output"]
        .to_string();
    assert!(
        output.contains("file result") && output.contains("maka://runtime/attachments/"),
        "{output}"
    );
    assert!(!output.contains("opaque-evidence") && !output.contains("YWFhYWFh"));
}

#[tokio::test]
async fn imported_custom_calls_are_sent_as_custom_calls() {
    let item = |payload: Value| json!({"type": "response_item", "payload": payload});
    let request = continue_imported_chat(
        "codex",
        &[
            json!({"type": "session_meta", "payload": {"id": "chat", "cwd": "/work"}}),
            item(json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "What does the file say?"}]
            })),
            item(json!({
                "type": "custom_tool_call",
                "id": "ctc_1",
                "call_id": "list",
                "name": "exec",
                "input": "ls"
            })),
            item(json!({"type": "custom_tool_call_output", "call_id": "list", "output": "a.txt"})),
            item(json!({
                "type": "function_call",
                "call_id": "read",
                "name": "read_file",
                "arguments": "{\"path\":\"a.txt\"}"
            })),
            item(json!({"type": "function_call_output", "call_id": "read", "output": "hello"})),
            // One result further down and one that the chat doesn't have.
            item(json!({"type": "custom_tool_call", "call_id": "late", "name": "exec", "input": "pwd"})),
            item(json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "Faster please"}]
            })),
            item(json!({"type": "custom_tool_call_output", "call_id": "late", "output": "/work"})),
            item(json!({"type": "custom_tool_call", "call_id": "lost", "name": "exec", "input": "id"})),
        ],
        "openai-responses-compatible",
        "openai-responses",
    )
    .await;
    let calls: Vec<Value> = request["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item.get("call_id").is_some())
        .map(|item| {
            json!([
                item["type"],
                item["call_id"],
                item["input"],
                item["arguments"]
            ])
        })
        .collect();
    assert_eq!(
        json!(calls),
        json!([
            ["custom_tool_call", "list", "ls", null],
            ["custom_tool_call_output", "list", null, null],
            ["function_call", "read", null, "{\"path\":\"a.txt\"}"],
            ["function_call_output", "read", null, null],
            ["custom_tool_call", "late", "pwd", null],
            ["custom_tool_call_output", "late", null, null],
            ["custom_tool_call", "lost", "id", null],
            ["custom_tool_call_output", "lost", null, null],
        ])
    );
}

#[tokio::test]
async fn imported_codex_follow_up_tool_outputs_replay_without_duplicate_call_ids() {
    let item = |payload: Value| json!({"type": "response_item", "payload": payload});
    let request = continue_imported_chat(
        "codex",
        &[
            json!({"type": "session_meta", "payload": {"id": "chat", "cwd": "/work"}}),
            item(json!({
                "type": "message",
                "role": "user",
                "content": [{"type": "input_text", "text": "Run async exec"}]
            })),
            item(json!({
                "type": "custom_tool_call",
                "id": "ctc_1",
                "call_id": "exec_1",
                "name": "exec",
                "input": "await Promise.all([a(), b()])"
            })),
            item(json!({
                "type": "custom_tool_call_output",
                "call_id": "exec_1",
                "output": "{\"status\":\"running\",\"cell_id\":101}"
            })),
            item(json!({
                "type": "function_call",
                "call_id": "wait_1",
                "name": "wait",
                "arguments": "{\"cell_id\":101}"
            })),
            item(json!({
                "type": "function_call_output",
                "call_id": "wait_1",
                "output": "waiting"
            })),
            item(json!({
                "type": "custom_tool_call_output",
                "id": "ctco_2",
                "call_id": "exec_1",
                "name": "exec",
                "output": "{\"id\":10001,\"exit\":0,\"out\":\"\"}"
            })),
            item(json!({
                "type": "custom_tool_call_output",
                "id": "ctco_3",
                "call_id": "exec_1",
                "name": "exec",
                "output": "{\"id\":10002,\"exit\":0,\"out\":\"done\"}"
            })),
        ],
        "openai-responses-compatible",
        "openai-responses",
    )
    .await;
    let input = request["input"].as_array().unwrap();
    let call_items: Vec<Value> = input
        .iter()
        .filter(|entry| entry.get("call_id").is_some())
        .map(|entry| json!([entry["type"], entry["call_id"]]))
        .collect();
    assert_eq!(
        json!(call_items),
        json!([
            ["custom_tool_call", "exec_1"],
            ["custom_tool_call_output", "exec_1"],
            ["function_call", "wait_1"],
            ["function_call_output", "wait_1"],
        ])
    );
    let wait_output_pos = input
        .iter()
        .position(|entry| entry["type"] == "function_call_output" && entry["call_id"] == "wait_1")
        .expect("wait_1 output must be present");
    let trailing_user_texts: Vec<&str> = input[wait_output_pos + 1..]
        .iter()
        .filter(|entry| entry["role"] == "user")
        .flat_map(|entry| entry["content"].as_array().into_iter().flatten())
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();
    assert!(
        trailing_user_texts.contains(&"{\"id\":10001,\"exit\":0,\"out\":\"\"}"),
        "expected first follow-up output after wait_1 as user/context message, got {trailing_user_texts:?}"
    );
    assert!(
        trailing_user_texts.contains(&"{\"id\":10002,\"exit\":0,\"out\":\"done\"}"),
        "expected second follow-up output after wait_1 as user/context message, got {trailing_user_texts:?}"
    );
}

async fn stalled_model(first: TurnPlan, baka: bool) -> (Boundary, Arc<Script>) {
    use crate::owner::settings_test_support::{MODEL, mock_ai, reply};
    let script = Arc::new(Script::default());
    let mock = mock_ai(script.clone(), move |_, _, n| {
        std::future::ready(if n == 0 {
            Some(first.clone().push(maka_mock_ai::TurnEvent::Stall))
        } else {
            reply("continued after restart")
        })
    })
    .await;
    let url = mock.base_url();
    let mut fx = Boundary::open(mock, baka).await;
    let (provider, protocol) = if baka {
        ("openai-responses-compatible", "openai-responses")
    } else {
        ("anthropic-compatible", "anthropic-messages")
    };
    fx.connection_id = register_protocol_connections(
        &fx.config,
        &url,
        &[ProtocolConnectionSpec {
            slug: "interrupted",
            provider,
            default_model: MODEL,
            models: vec![(
                MODEL,
                json!({"contextWindow":128000, "codeMode":false, "apiProtocol":protocol}),
            )],
        }],
    )
    .await
    .remove(0);
    (fx, script)
}

enum AfterInterruption {
    Replay,
    Blocked,
    Stopped,
}

#[tokio::test]
async fn shutdown_after_empty_thinking_replays_the_frozen_request() {
    check_interrupted_block(
        json!({"type":"thinking","thinking":""}),
        AfterInterruption::Replay,
    )
    .await;
}

#[tokio::test]
async fn stop_after_empty_thinking_does_not_replay() {
    check_interrupted_block(
        json!({"type":"thinking","thinking":""}),
        AfterInterruption::Stopped,
    )
    .await;
}

#[tokio::test]
async fn shutdown_after_partial_output_blocks_replay() {
    for block in [
        json!({"type":"text","text":"x"}),
        json!({"type":"redacted_thinking","data":"opaque"}),
        json!({"type":"tool_use","id":"call","name":"Read","input":{}}),
    ] {
        check_interrupted_block(block, AfterInterruption::Blocked).await;
    }
}

async fn check_interrupted_block(block: Value, expected: AfterInterruption) {
    use maka_agent_facts::model::assembly::PreviewPart;
    let first = TurnPlan::new()
        .push_stream_start()
        .push(maka_mock_ai::TurnEvent::RawJson {
            value: json!({"type":"content_block_start","index":0,"content_block":block}),
        });
    let (mut fx, script) = stalled_model(first, false).await;
    let session = fx
        .create_session_with_tools("Interrupted stream", &[])
        .await;
    let sent = fx.send(&session, json!("continue this")).await;
    let (run, attempt) = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(reader) = fx.owner.preview_reader(&session).await
                && let Some(cut) = reader.borrow().as_ref()
                && let Some(part) = cut.parts.first()
                && (block["type"] != "text"
                    || matches!(part, PreviewPart::Text {text, ..} if text.len_bytes() == 1))
            {
                return (cut.binding.execution.run_id, cut.binding.attempt_id);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("open model part");
    if matches!(expected, AfterInterruption::Stopped) {
        fx.mutate("stop", json!({"sessionId":session,"runId":run}))
            .await;
    }
    let view = fx
        .reactivate_external_with_seed(None, async |state, _, _| {
            state.find_run(run).await.unwrap().unwrap()
        })
        .await;
    let original = &view.attempts[&attempt];
    assert_eq!(original.observed, 0);
    match expected {
        AfterInterruption::Replay => {
            assert!(original.private_partial.is_some());
            assert_eq!(
                original.recovery,
                Some(AttemptRecovery::FrozenRetrySafe { not_before: None })
            );
            tokio::time::timeout(Duration::from_secs(30), fx.wait_done(&session, &sent))
                .await
                .unwrap();
            let completed = fx.owner.durable.find_run(run).await.unwrap().unwrap();
            assert_eq!(completed.attempts.len(), 2);
            assert!(completed.attempts.values().all(|a| a.step == original.step));
            assert_eq!(script.calls.load(Ordering::SeqCst), 2);
        }
        AfterInterruption::Stopped => {
            assert!(view.stopped);
            assert_eq!(original.recovery, None);
        }
        AfterInterruption::Blocked => assert!(
            matches!(original.recovery, Some(AttemptRecovery::Blocked { .. })),
            "{block}: {original:?}"
        ),
    }
    fx.shutdown().await;
}

#[tokio::test]
async fn finish_turn_cancels_the_stream_without_retry() {
    let first = TurnPlan::new()
        .push_tool_call("call", "sleep", json!({}))
        .push_reasoning("");
    let (fx, script) = stalled_model(first, true).await;
    let opened = fx
        .mutate(
            "openBaka",
            json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
        )
        .await;
    let session = opened["sessionId"].as_str().unwrap();
    let sent = fx
        .send(session, json!({"message":"done", "backend":fx.backend()}))
        .await;
    tokio::time::timeout(Duration::from_secs(30), fx.wait_done(session, &sent))
        .await
        .unwrap();
    let run = fx
        .owner
        .durable
        .latest_run(session.into())
        .await
        .unwrap()
        .unwrap();
    let view = fx.owner.durable.find_run(run).await.unwrap().unwrap();
    assert!(view.finish_requested());
    assert_eq!(script.calls.load(Ordering::SeqCst), 1);
    assert_eq!(view.attempts.len(), 1);
    let attempt = view.attempts.values().next().unwrap();
    assert!(attempt.private_partial.is_some());
    assert_eq!(attempt.recovery, None);
    fx.shutdown().await;
}

/// The order of text, calls and results in a request.
fn request_shapes(body: &Value) -> Vec<String> {
    let mut shapes: Vec<String> = Vec::new();
    let tool = |id: &Value, content: &Value| {
        // Chat Completions gets the parts of a result as one string.
        let parts = content
            .as_str()
            .and_then(|text| serde_json::from_str(text).ok());
        let parts: &Value = parts.as_ref().unwrap_or(content);
        let output = match parts[0]["text"].as_str() {
            Some(text) => text,
            None if content.to_string().contains("has no result for this call") => "unrecorded",
            None => panic!("unexpected result: {content}"),
        };
        format!("tool {} {output}", id.as_str().unwrap())
    };
    for message in body["messages"].as_array().unwrap() {
        let role = message["role"].as_str().unwrap();
        if role == "system" {
            continue;
        }
        let content = &message["content"];
        if role == "tool" {
            shapes.push(tool(&message["tool_call_id"], content));
            continue;
        }
        let mut shape = vec![role];
        if content.as_str().is_some_and(|text| !text.is_empty()) {
            shape.push("text");
        }
        for block in content.as_array().into_iter().flatten() {
            match block["type"].as_str().unwrap() {
                "tool_result" => shapes.push(tool(&block["tool_use_id"], &block["content"])),
                "tool_use" => shape.push(block["id"].as_str().unwrap()),
                kind if shape.last() != Some(&kind) => shape.push(kind),
                _ => {}
            }
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            shape.push(call["id"].as_str().unwrap());
        }
        if shape.len() > 1 {
            shapes.push(shape.join(" "));
        }
    }
    // A provider can get two messages of the user as one.
    shapes.dedup_by(|next, last| next == last && next == "user text");
    shapes
}

/// The same for the messages that the request inspector shows.
fn inspected_shapes(messages: &[Value]) -> Vec<String> {
    let mut shapes: Vec<String> = Vec::new();
    for message in messages {
        let role = message["role"].as_str().unwrap();
        if role == "system" {
            continue;
        }
        let mut shape = vec![role];
        for part in message["parts"].as_array().unwrap() {
            match part["kind"].as_str().unwrap() {
                "tool_call" => shape.push(part["toolCallId"].as_str().unwrap()),
                "tool_result" => {
                    let text = part["parts"][0]["text"].as_str().unwrap();
                    let output = match text.contains("has no result for this call") {
                        true => "unrecorded",
                        false => text,
                    };
                    shape.extend([part["toolCallId"].as_str().unwrap(), output]);
                }
                kind if shape.last() != Some(&kind) => shape.push(kind),
                _ => {}
            }
        }
        shapes.push(shape.join(" "));
    }
    shapes.dedup_by(|next, last| next == last && next == "user text");
    shapes
}

fn claude_chat(rows: Vec<(&str, Value)>) -> Vec<Value> {
    let mut parent = Value::Null;
    let mut chat = Vec::new();
    for (index, (role, block)) in rows.into_iter().enumerate() {
        let id = format!("row-{index}");
        let content = if block.is_array() {
            block
        } else {
            json!([block])
        };
        let row = json!({
            "type": role, "uuid": id, "parentUuid": parent, "sessionId": "chat", "cwd": "/work",
            "timestamp": format!("2026-12-27T00:{:02}:{:02}.000Z", index / 60, index % 60),
            "message": {"id": id, "role": role, "content": content},
        });
        parent = json!(id);
        chat.push(row);
    }
    chat
}

#[tokio::test]
async fn imported_calls_are_followed_by_their_results() {
    let text = |text: &str| json!({"type": "text", "text": text});
    let call = |id: &str| json!({"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": id}});
    let result =
        |id: &str, text: &str| json!({"type": "tool_result", "tool_use_id": id, "content": text});
    let mut rows = vec![
        ("user", text("Read three files")),
        ("assistant", call("one")),
        ("assistant", call("two")),
        ("user", result("one", "first")),
        ("assistant", call("three")),
        ("user", result("two", "second")),
        ("user", text("Faster please")),
        ("user", result("three", "third")),
        // Some providers start their ids again in every answer.
        ("assistant", call("one")),
        ("user", text("Take your time")),
    ];
    let mut expected = vec![
        "user text",
        "assistant one two",
        "tool one first",
        "tool two second",
        "assistant three",
        "tool three third",
        "user text",
        "assistant one",
        "tool one fourth",
        "user text",
    ];
    // More messages than one page of the chat has.
    for _ in 0..40 {
        rows.extend([("assistant", text("Still at it")), ("user", text("Fine"))]);
        expected.extend(["assistant text", "user text"]);
    }
    rows.extend([
        ("user", result("one", "fourth")),
        // Text after a call is the next answer.
        ("assistant", call("late")),
        ("assistant", text("Something else")),
        ("user", result("late", "fifth")),
        ("user", text("And now")),
        // Parallel calls after a call that got its result as usual, in two messages and in one.
        ("assistant", call("four")),
        ("user", result("four", "sixth")),
        ("assistant", call("five")),
        ("assistant", call("six")),
        ("user", result("five", "seventh")),
        ("user", result("six", "eighth")),
        ("assistant", json!([call("seven"), call("eight")])),
        ("user", result("seven", "ninth")),
        ("user", result("eight", "tenth")),
        ("assistant", call("one")),
    ]);
    expected.extend([
        "assistant late",
        "tool late fifth",
        "assistant text",
        "user text",
        "assistant four",
        "tool four sixth",
        "assistant five six",
        "tool five seventh",
        "tool six eighth",
        "assistant seven eight",
        "tool seven ninth",
        "tool eight tenth",
        "assistant one",
        "tool one unrecorded",
        "user text",
    ]);
    let chat = claude_chat(rows);

    for (provider, protocol) in [
        ("anthropic-compatible", "anthropic-messages"),
        ("openai-compatible", "openai-chat-completions"),
    ] {
        let (body, inspected) =
            continue_and_inspect_imported_chat("claude_code", &chat, provider, protocol).await;
        assert_eq!(request_shapes(&body), expected, "{protocol}");
        assert_eq!(inspected_shapes(&inspected), expected, "{protocol}");
    }
}

#[tokio::test]
async fn imported_calls_that_the_provider_ran_have_results_in_chat_completions() {
    let text = |text: &str| json!({"type": "text", "text": text});
    let call = |id: &str| {
        json!({
            "type": "tool_use", "id": id, "name": "web_search", "input": {"query": id},
            "provider_executed": true
        })
    };
    let chat = claude_chat(vec![
        ("user", text("Search twice")),
        ("assistant", call("one")),
        (
            "user",
            json!({"type": "tool_result", "tool_use_id": "one", "content": "first"}),
        ),
        ("assistant", call("two")),
        ("user", text("That is enough")),
    ]);

    let (body, inspected) = continue_and_inspect_imported_chat(
        "claude_code",
        &chat,
        "openai-compatible",
        "openai-chat-completions",
    )
    .await;
    let expected = [
        "user text",
        "assistant one",
        "tool one first",
        "assistant two",
        "tool two unrecorded",
        "user text",
    ];
    assert_eq!(request_shapes(&body), expected);
    assert_eq!(inspected_shapes(&inspected), expected);

    // Anthropic doesn't take an ordinary result for a call that it ran itself.
    let (body, inspected) = continue_and_inspect_imported_chat(
        "claude_code",
        &chat,
        "anthropic-compatible",
        "anthropic-messages",
    )
    .await;
    for shapes in [request_shapes(&body), inspected_shapes(&inspected)] {
        assert!(
            shapes.iter().all(|shape| !shape.starts_with("tool")),
            "{shapes:?}"
        );
    }
    assert!(body["messages"].to_string().contains("first"), "{body}");
}

#[tokio::test]
async fn imported_results_without_an_open_call_are_context() {
    let call = |id: &str| {
        json!({"type": "assistant/message", "data": {"message": {"content": [
            {"type": "tool-call", "id": id, "name": "Read", "arguments": "{}"}
        ]}}})
    };
    let result = |id: &str, text: &str| {
        json!({"type": "tool/result", "data": {"message": {
            "toolCallId": id, "content": [{"type": "text", "text": text}], "isError": false
        }}})
    };
    let user = |text: &str| {
        json!({"type": "user/message", "data": {
            "id": text, "source": {"kind": "user"}, "content": [{"type": "text", "text": text}]
        }})
    };
    // The user stops the first call, and its result still arrives later.
    let chat = [
        json!({"type": "session", "id": "chat", "version": 0, "delegationDepth": 0, "cwd": "/work"}),
        user("Read the file"),
        call("slow"),
        user("Stop, read the other one"),
        call("fast"),
        result("slow", "late text"),
        result("fast", "text"),
    ];
    for (provider, protocol) in [
        ("anthropic-compatible", "anthropic-messages"),
        ("openai-compatible", "openai-chat-completions"),
    ] {
        let (body, inspected) =
            continue_and_inspect_imported_chat("deepseek_harness", &chat, provider, protocol).await;
        let shapes = request_shapes(&body);
        assert_eq!(inspected_shapes(&inspected), shapes, "{protocol}");
        let mut open: Option<&str> = None;
        for shape in &shapes {
            let words: Vec<&str> = shape.split(' ').collect();
            match words[0] {
                "assistant" => open = Some(words[1]),
                "tool" => assert_eq!(open.take(), Some(words[1]), "{protocol}: {shapes:?}"),
                _ => assert_eq!(open, None, "{protocol}: {shapes:?}"),
            }
        }
        assert_eq!(
            shapes
                .iter()
                .filter(|shape| shape.starts_with("tool"))
                .count(),
            2
        );
        assert!(body["messages"].to_string().contains("late text"), "{body}");
    }
}

#[tokio::test]
async fn responses_flushes_completed_text_during_continuous_tool_input() {
    use tokio::io::AsyncBufReadExt;

    // Maka only recovers an open attempt once the process that started it is gone,
    // so the first Host runs in a child process that gets killed.
    if let Some(dir) = std::env::var_os("MAKA_INTERRUPTED_HOST_DIR") {
        let dir = std::path::PathBuf::from(dir);
        let ws_path = dir.join("workspace");
        let (opened, deployment) = open_host(&dir, &ws_path, None).await;
        let created = mutate(
            &opened.services,
            "create",
            json!({
                "title": "Recover interrupted text",
                "automaticTitle": false,
                "labels": [],
                "tools": [],
                "workspace": { "kind": "directory", "path": ws_path.to_string_lossy() },
                "backend": {
                    "kind": "model",
                    "connectionId": std::env::var("MAKA_INTERRUPTED_HOST_CONNECTION").unwrap(),
                    "modelId": "fixture-default"
                }
            }),
        )
        .await;
        let session_id = created["session"]["id"].as_str().unwrap().to_owned();
        let sent = mutate(
            &opened.services,
            "send",
            json!({"sessionId": session_id, "message": "continue this"}),
        )
        .await;
        let data = opened.store.data_writer().unwrap();
        let state = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        loop {
            if let Some(run) = state.latest_run(session_id.clone()).await.unwrap()
                && let Some(view) = state.find_run(run).await.unwrap()
                && let Some((attempt, _)) = view
                    .attempts
                    .iter()
                    .find(|(_, a)| a.observed == 1 && a.closed.is_none() && !a.has_tools)
            {
                println!(
                    "DURABLE {}",
                    json!({
                        "deployment": deployment,
                        "sessionId": session_id,
                        "messageId": sent["messageId"],
                        "run": run,
                        "attempt": attempt,
                    })
                );
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    let turns = Arc::new(AtomicUsize::new(0));
    let count = turns.clone();
    let (start_tx, start_rx) = tokio::sync::oneshot::channel();
    let start_tx = StdMutex::new(Some(start_tx));
    let mock = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            assert_eq!(req.protocol, maka_mock_ai::Protocol::OpenaiResponsesWs);
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                start_tx.lock().unwrap().take().unwrap().send(()).unwrap();
                TurnPlan::new()
                    .push_text("accepted prefix")
                    .push_flush()
                    .push(
                        maka_mock_ai::ToolCallSpec::new(
                            "call_1",
                            "lookup",
                            json!({"query": "a".repeat(1024)}),
                        )
                        .with_chunk_chars(1),
                    )
                    .with_chunk_delay_ms(5)
            } else {
                TurnPlan::text("continued after restart")
            }
        })
        .start()
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ws_path = dir.path().join("workspace");
    std::fs::create_dir(&ws_path).unwrap();
    let conn_ids = setup_protocol_connections(
        dir.path(),
        &mock.base_url(),
        &[ProtocolConnectionSpec {
            slug: "openai-responses",
            provider: "openai-responses-compatible",
            default_model: "fixture-default",
            models: vec![(
                "fixture-default",
                json!({
                    "contextWindow": 128_000,
                    "codeMode": false,
                    "apiProtocol": "openai-responses",
                }),
            )],
        }],
    )
    .await;

    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "owner::driver_model::tests::responses_flushes_completed_text_during_continuous_tool_input",
            "--nocapture",
        ])
        .env("MAKA_INTERRUPTED_HOST_DIR", dir.path())
        .env("MAKA_INTERRUPTED_HOST_CONNECTION", &conn_ids[0])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(30), start_rx)
        .await
        .unwrap()
        .unwrap();
    // Allow scheduler and SQLite overhead around the 25 ms deadline, but not the
    // five seconds needed to deliver all of the tool input at 5 ms per character.
    let saved: Value = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let line = output.next_line().await.unwrap().expect("child exited");
            if let Some((_, saved)) = line.split_once("DURABLE ") {
                return serde_json::from_str(saved).unwrap();
            }
        }
    })
    .await
    .expect("completed text must be durable while tool arguments are still arriving");
    child.kill().await.unwrap();

    let deployment = serde_json::from_value(saved["deployment"].clone()).unwrap();
    let run: RunId = serde_json::from_value(saved["run"].clone()).unwrap();
    let attempt: ModelAttemptId = serde_json::from_value(saved["attempt"].clone()).unwrap();
    let (reopened, _) = open_host(dir.path(), &ws_path, Some(deployment)).await;
    wait_run(
        &reopened.services,
        saved["sessionId"].as_str().unwrap(),
        saved["messageId"].as_str().unwrap(),
    )
    .await;
    let data = reopened.store.data_writer().unwrap();
    let state = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
    let facts = state.history(run, 0, 128).await.unwrap();
    assert!(facts.iter().any(|recorded| matches!(
        &recorded.fact,
        Fact::AttemptRecoveryRecorded {
            attempt: recovered,
            recovery: AttemptRecovery::ProjectPrefixSafe { .. },
        } if *recovered == attempt
    )));
    assert_eq!(turns.load(Ordering::SeqCst), 2);
    drop(state);
    close_opened_host(reopened).await;
}

#[tokio::test]
async fn shutdown_after_accepted_responses_text_recovers_the_prefix() {
    let turns = Arc::new(AtomicUsize::new(0));
    let count = turns.clone();
    let mock = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            assert_eq!(req.protocol, maka_mock_ai::Protocol::OpenaiResponsesWs);
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                TurnPlan::new()
                    .push_text("accepted prefix")
                    .push_flush()
                    .push(maka_mock_ai::TurnEvent::Stall)
            } else {
                TurnPlan::text("continued after restart")
            }
        })
        .start()
        .await
        .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let ws_path = workspace.path();
    let dir = tempfile::tempdir().unwrap();
    let conn_ids = setup_protocol_connections(
        dir.path(),
        &mock.base_url(),
        &[ProtocolConnectionSpec {
            slug: "openai-responses",
            provider: "openai-responses-compatible",
            default_model: "fixture-default",
            models: vec![(
                "fixture-default",
                json!({
                    "contextWindow": 128_000,
                    "codeMode": false,
                    "apiProtocol": "openai-responses",
                }),
            )],
        }],
    )
    .await;
    let conn_id = conn_ids[0].clone();

    let (opened, deployment) = open_host(dir.path(), ws_path, None).await;
    let created = mutate(
        &opened.services,
        "create",
        json!({
            "title": "Recover interrupted text",
            "automaticTitle": false,
            "labels": [],
            "tools": [],
            "workspace": { "kind": "directory", "path": ws_path.to_string_lossy() },
            "backend": {
                "kind": "model",
                "connectionId": conn_id,
                "modelId": "fixture-default"
            }
        }),
    )
    .await;
    let session_id = created["session"]["id"].as_str().unwrap().to_owned();

    let sent = mutate(
        &opened.services,
        "send",
        json!({"sessionId": session_id, "message": "continue this"}),
    )
    .await;
    let read_state = |opened: &OpenedHost| {
        let data = opened.store.data_writer().unwrap();
        Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap()
    };
    let state = read_state(&opened);
    let (run, attempt) = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(run) = state.latest_run(session_id.clone()).await.unwrap()
                && let Some(view) = state.find_run(run).await.unwrap()
                && let Some((id, _)) = view.attempts.iter().find(|(_, a)| a.observed > 0)
            {
                return (run, *id);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a completed text part must be durable before shutdown");
    drop(state);
    close_opened_host(opened).await;
    let (reopened, _) = open_host(dir.path(), ws_path, Some(deployment)).await;
    let state = read_state(&reopened);
    let view = state.find_run(run).await.unwrap().unwrap();
    assert!(!matches!(
        view.attempts[&attempt].recovery,
        Some(AttemptRecovery::Blocked { .. })
    ));
    wait_run(
        &reopened.services,
        &session_id,
        sent["messageId"].as_str().unwrap(),
    )
    .await;
    let facts = state.history(run, 0, 128).await.unwrap();
    assert!(facts.iter().any(|recorded| matches!(
        &recorded.fact,
        Fact::AttemptRecoveryRecorded {
            attempt: recovered,
            recovery: AttemptRecovery::ProjectPrefixSafe { .. },
        } if *recovered == attempt
    )));
    assert_eq!(turns.load(Ordering::SeqCst), 2);
    drop(state);
    close_opened_host(reopened).await;
}

#[tokio::test]
async fn responses_ephemeral_effort_tail_preserves_prompt_prefix_wire_handoff_and_frozen_wire() {
    let resources = ModelPreparationResources::new(
        maka_capabilities::model_preparation::PreparationPolicy::default(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (prep_root, prep_lease, io) = test_preparation_io(dir.path()).await;
    let mut provider = test_chat_provider_config();
    provider.kind = maka_model::ProviderKind::OpenaiResponses;
    provider.model = "gpt-6.1-sol".into();
    let options = json!({ "openai": { "store": false, "reasoningEffort": "high" } });
    let settings = maka_agent_engine::preparation::PromptSettings {
        operation: maka_agent_facts::context::ModelOperation::Inference,
        codex: None,
        language: maka_agent_facts::language::Language::EN,
        provider: &provider,
        options: &options,
        context_window: None,
        tool_choice: maka_agent_facts::model::request::ToolChoiceMode::Auto,
    };
    let cancel = CancellationToken::new();
    let encoding =
        maka_model::WireEncoding::new(settings.language, settings.provider, settings.options, &[])
            .unwrap();
    let owner = maka_agent_facts::durable::RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };

    let mut b1 = preparation::PromptBuilder::new(io.clone(), resources.clone(), &cancel)
        .await
        .unwrap();
    b1.append(maka_model::prompt::Message::user("quick ping"))
        .await
        .unwrap();
    b1.append(maka_model::prompt::Message::user(
        "<open_choices>\n[{}]\n</open_choices>",
    ))
    .await
    .unwrap();
    let prefix_state = b1
        .snapshot_prefix()
        .await
        .unwrap()
        .expect("prompt prefix snapshot");

    let low_directive = maka_model::reasoning::ephemeral_effort_directive(
        &provider.kind,
        &options,
        maka_agent_facts::execution::ThinkingLevel::Low,
    )
    .expect("low directive differs from high anchor");
    b1.append(low_directive).await.unwrap();

    let (mut p1, snap1) = preparation::prepare_dispatch_prompt(
        b1,
        &settings,
        &cancel,
        Arc::new("You are Baka.".into()),
    )
    .await
    .unwrap();
    let snap1 = snap1.expect("shared snapshot");
    let wire1 = snap1
        .prepare_chat_wire_with_ephemeral_tail(&mut p1, &settings, &[], None, 1, &cancel)
        .await
        .unwrap()
        .expect("turn 1 reusable wire");
    assert_eq!(
        wire1.messages(),
        3,
        "system, original user input and durable choice cards belong in the wire prefix"
    );
    let frozen1 = FrozenWire::capture(&p1.model()).expect("capture turn 1 FrozenWire");
    frozen1
        .validate(&p1.model())
        .expect("validate turn 1 FrozenWire");
    let root1 = snap1
        .prefix_identity(wire1.messages())
        .await
        .unwrap()
        .expect("turn 1 prefix identity");
    let handoff = wire_prefix::WirePrefixHandoff::from_parts(
        owner.clone(),
        "sess-effort".into(),
        wire1,
        root1,
    );

    // Turn 2: restore StepPromptPrefix (no stale ephemeral messages), append canonical turn 2 + medium directive.
    let mut b2 = preparation::PromptBuilder::try_from_prefix(
        io.clone(),
        resources.clone(),
        &cancel,
        &prefix_state,
    )
    .await
    .unwrap()
    .expect("restore StepPromptPrefix");
    b2.append(maka_model::prompt::Message::Assistant {
        content: vec![maka_model::prompt::AssistantPart::Text {
            text: "pong".into(),
            provider_options: None,
        }],
        provider_options: None,
    })
    .await
    .unwrap();
    b2.append(maka_model::prompt::Message::user("check logs"))
        .await
        .unwrap();
    let med_directive = maka_model::reasoning::ephemeral_effort_directive(
        &provider.kind,
        &options,
        maka_agent_facts::execution::ThinkingLevel::Medium,
    )
    .expect("medium directive differs from high anchor");
    b2.append(med_directive).await.unwrap();

    let (mut p2, snap2) = preparation::prepare_dispatch_prompt(
        b2,
        &settings,
        &cancel,
        Arc::new("You are Baka.".into()),
    )
    .await
    .unwrap();
    let snap2 = snap2.expect("shared snapshot");
    let prior = handoff
        .extend(&owner, "sess-effort", encoding.codec(), &snap2)
        .await
        .unwrap()
        .expect("WirePrefixHandoff must reuse committed prefix across effort changes");
    let wire2 = snap2
        .prepare_chat_wire_with_ephemeral_tail(&mut p2, &settings, &[], Some(prior), 1, &cancel)
        .await
        .unwrap()
        .expect("turn 2 reusable wire");
    assert_eq!(wire2.reused_messages(), 3);
    assert_eq!(wire2.messages(), 5);
    let frozen2 = FrozenWire::capture(&p2.model()).expect("capture turn 2 FrozenWire");
    frozen2
        .validate(&p2.model())
        .expect("validate turn 2 FrozenWire");

    // Verify wire bytes end with configuration_update("medium") and contain no leaked turn-1 ephemeral tail.
    let model2 = p2.model();
    let prepared_wire = model2
        .wire(maka_model::prompt::WireFormat::Responses)
        .expect("prepared Responses wire");
    let mut cursor = prepared_wire.open(0);
    let mut items: Vec<Value> = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    while let Some(chunk) = cursor.next().await.unwrap() {
        if chunk.item_start {
            current = Some(Vec::new());
        }
        if let Some(buf) = current.as_mut() {
            buf.extend_from_slice(&chunk.bytes);
        }
        if chunk.item_end
            && let Some(buf) = current.take()
            && !buf.is_empty()
        {
            items.push(serde_json::from_slice(&buf).expect("valid Responses wire item"));
        }
    }
    assert_eq!(items.len(), 6);
    assert!(items[2].to_string().contains("<open_choices>"));
    assert_eq!(
        items
            .iter()
            .filter(|item| item.to_string().contains("<open_choices>"))
            .count(),
        1
    );
    assert!(
        !items[..5].iter().any(|item| {
            item.get("type").and_then(Value::as_str) == Some("configuration_update")
        }),
        "turn 1 effort must not leak into turn 2 prefix: {items:?}"
    );
    assert_eq!(
        items[5],
        json!({ "type": "configuration_update", "reasoning": { "effort": "medium" } })
    );

    drop(snap1);
    drop(snap2);
    p1.close().await.unwrap();
    p2.close().await.unwrap();
    drop(prep_lease);
    drop(prep_root);
}

#[test]
fn select_step_effort_skips_attempt_and_signal_scans_when_inactive() {
    use crate::owner::decisions::effort::StepEscalationSignals;
    use maka_agent_facts::execution::ThinkingLevel;
    use maka_agent_facts::model::request::ProviderKind;

    let full = [
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
    ];
    let openai_high = json!({ "openai": { "reasoningEffort": "high" } });
    // Inactive (requested = None) must return early without scanning attempts or tools.
    assert!(
        select_step_effort(
            None,
            true,
            (&ProviderKind::OpenaiResponses, &openai_high),
            Some(ThinkingLevel::High),
            &full,
            || panic!("attempt steering scan must not run when requested is None"),
            || panic!("signals scan must not run when requested is None"),
        )
        .is_none()
    );

    // Non-canonical / unsupported endpoint (ephemeral_effort = false) must return early without scanning.
    assert!(
        select_step_effort(
            Some(ThinkingLevel::Low),
            false,
            (&ProviderKind::OpenaiResponses, &openai_high),
            Some(ThinkingLevel::High),
            &full,
            || panic!("attempt steering scan must not run when ephemeral_effort is false"),
            || panic!("signals scan must not run when ephemeral_effort is false"),
        )
        .is_none()
    );

    // Explicit Off anchor must return early before scanning attempts or signals.
    assert!(
        select_step_effort(
            Some(ThinkingLevel::Low),
            true,
            (
                &ProviderKind::OpenaiResponses,
                &json!({ "openai": { "reasoningEffort": "none" } }),
            ),
            Some(ThinkingLevel::Off),
            &full,
            || panic!("attempt steering scan must not run when anchor is Off"),
            || panic!("signals scan must not run when anchor is Off"),
        )
        .is_none()
    );

    // Zero-level model must return early before scanning attempts or tool/attempt signals.
    assert!(
        select_step_effort(
            Some(ThinkingLevel::Low),
            true,
            (&ProviderKind::OpenaiResponses, &openai_high),
            None,
            &[],
            || panic!("attempt steering scan must not run when model declares no thinking levels"),
            || panic!("signals scan must not run when model declares no thinking levels"),
        )
        .is_none()
    );

    // Prior model steering cancels the turn recommendation before scanning tool/attempt signals.
    assert!(
        select_step_effort(
            Some(ThinkingLevel::Low),
            true,
            (&ProviderKind::OpenaiResponses, &openai_high),
            Some(ThinkingLevel::High),
            &full,
            || false,
            || panic!("signals scan must not run when turn is ineligible due to prior steering"),
        )
        .is_none()
    );

    // Active canonical request computes signals and returns the expected directive.
    let (level, _) = select_step_effort(
        Some(ThinkingLevel::Low),
        true,
        (&ProviderKind::OpenaiResponses, &openai_high),
        Some(ThinkingLevel::High),
        &full,
        || true,
        || StepEscalationSignals {
            prior_steps: 2,
            ..Default::default()
        },
    )
    .expect("active canonical request resolves step effort");
    assert_eq!(level, ThinkingLevel::Medium);
}

#[test]
fn local_authorization_outcome_preserves_denial_and_safety_guards() {
    let cause = "model input preparation failed: source authority changed: selected tool mcp__magpie__call_tool internal binding changed";
    let local_auth = RunError::Model(maka_model::ModelError::LocalAuthorization(cause.into()));

    assert!(matches!(
        local_authorization_outcome(
            Some(materialize::Denial::Memory("memory denied".into())),
            &RunError::Cancelled,
            true,
            true,
            true,
        ),
        Some(RunError::FrozenMemoryDenied(message)) if message == "memory denied"
    ));

    assert!(matches!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &RunError::Preparation(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                cause,
            )),
            false,
            true,
            true,
        ),
        Some(RunError::Model(maka_model::ModelError::LocalAuthorization(message)))
            if message == cause
    ));

    assert!(matches!(
        local_authorization_outcome(None, &local_auth, false, true, true),
        Some(RunError::Model(maka_model::ModelError::LocalAuthorization(message)))
            if message == cause
    ));

    assert!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &local_auth,
            true,
            true,
            true,
        )
        .is_none()
    );
    assert!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &local_auth,
            false,
            false,
            true,
        )
        .is_none()
    );
    assert!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &local_auth,
            false,
            true,
            false,
        )
        .is_none()
    );
    assert!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &RunError::Cancelled,
            false,
            true,
            true,
        )
        .is_none()
    );
    assert!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &RunError::Model(maka_model::ModelError::Cancelled),
            false,
            true,
            true,
        )
        .is_none()
    );
    assert!(
        local_authorization_outcome(
            Some(materialize::Denial::Other(cause.into())),
            &RunError::CleanupUnconfirmed,
            false,
            true,
            true,
        )
        .is_none()
    );
}
