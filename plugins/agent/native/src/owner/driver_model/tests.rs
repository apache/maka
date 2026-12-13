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
                        "execution",
                        "stop",
                        "continueRun"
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

async fn query(services: &NativeServices, method: &str, payload: Value) -> Value {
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

async fn wait_run(services: &NativeServices, session_id: &str, message_id: &str) {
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

async fn wait_run_id(services: &NativeServices, session_id: &str, message_id: &str) -> RunId {
    let target = json!({"kind": "message", "messageId": message_id});
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run id"
        );
        let work = query(
            services,
            "work",
            json!({"sessionId": session_id, "target": target}),
        )
        .await;
        if work["kind"] == "delivered"
            && let Some(run_id) = work["execution"]["runId"].as_str()
        {
            let uuid = Uuid::parse_str(run_id).expect("run id uuid");
            return RunId::try_from(uuid).expect("non-nil run id");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_run_terminal(
    services: &NativeServices,
    session_id: &str,
    run: RunId,
) -> (String, u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout waiting for run terminal state"
        );
        let execution = query(
            services,
            "execution",
            json!({"sessionId": session_id, "runId": run.to_string()}),
        )
        .await;
        if let Some(state) = execution["execution"]["state"]["kind"].as_str()
            && matches!(state, "completed" | "failed" | "cancelled")
        {
            let high_water = execution["execution"]["highWater"]
                .as_u64()
                .expect("run high water");
            return (state.to_owned(), high_water);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn setup_connection(
    dir: &std::path::Path,
    base_url: &str,
    context_window: u64,
    code_mode: bool,
    compaction_threshold: Option<u64>,
) -> String {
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
    let mut model_overrides = json!({
        "contextWindow": context_window,
        "codeMode": code_mode,
        "codeModeLanguage": "javascript",
        "apiProtocol": "openai-chat-completions"
    });
    if let Some(threshold) = compaction_threshold {
        model_overrides["compactionThreshold"] = json!(threshold);
    }
    let provider = json!({
        "packageId": "maka.providers",
        "entryId": "maka.providers",
        "scope": "profile",
        "name": "openai-compatible"
    });
    let CatalogMutationResult::Committed {
        connection: Some(connection),
        ..
    } = config
        .create_connection(
            serde_json::from_value(json!({
                "expectedCatalogRevision": 0,
                "connection": {
                    "slug": "driver-model-test",
                    "name": "Driver Model Test",
                    "provider": provider,
                    "configuration": {"baseUrl": base_url},
                    "enabled": true,
                    "enabledModelIds": ["fixture-default"],
                    "modelOverrides": {
                        "fixture-default": model_overrides
                    }
                }
            }))
            .unwrap(),
        )
        .await
        .unwrap()
    else {
        panic!("expected committed connection");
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
                        "slug": "driver-model-test",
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
        panic!("expected ready login");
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
    let rev = config.catalog().await.unwrap().revision;
    assert!(matches!(
        config
            .set_default_target(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": rev,
                    "target": {
                        "connectionId": connection.connection_id,
                        "modelId": "fixture-default"
                    }
                }))
                .unwrap(),
            )
            .await
            .unwrap(),
        CatalogMutationResult::Committed { .. }
    ));
    let id = connection.connection_id;
    config.shutdown().await.unwrap();
    id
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
    let conn_id = setup_connection(dir.path(), &mock.base_url(), 12_000, true, None).await;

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

    let conn_id = setup_connection(dir.path(), &mock.base_url(), 2_000_000, false, None).await;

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

#[tokio::test]
async fn continuation_recompacts_history_that_outgrew_the_threshold_after_resume() {
    let requests = Arc::new(StdMutex::new(Vec::<(bool, String)>::new()));
    let requests_c = requests.clone();
    let post_tool_mains = Arc::new(AtomicUsize::new(0));
    let post_tool_c = post_tool_mains.clone();
    let big_issued = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let big_issued_c = big_issued.clone();
    let mock: MockAiServer = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            let is_summary = req.tools.is_empty();
            let body = req.raw_body.to_string();
            requests_c.lock().unwrap().push((is_summary, body.clone()));
            if is_summary {
                return TurnPlan::new()
                    .push_text("CONTINUED_SUMMARY")
                    .with_usage(Usage::new(500, 100))
                    .finish(FinishReason::Stop);
            }
            let has_tool_result = body.contains("\"role\":\"tool\"");
            if !has_tool_result {
                return TurnPlan::new()
                    .push_tool_call(
                        "small-output",
                        "exec",
                        json!({
                            "code": "text('small');",
                            "yield_time_ms": 50,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(100, 20))
                    .finish(FinishReason::ToolCalls);
            }
            if big_issued_c.load(Ordering::SeqCst) {
                return TurnPlan::new()
                    .push_text("RESUMED_DONE")
                    .with_usage(Usage::new(800, 20))
                    .finish(FinishReason::Stop);
            }
            if post_tool_c.fetch_add(1, Ordering::SeqCst) == 0 {
                // The source run finishes below the compaction threshold.
                return TurnPlan::new()
                    .push_text("SOURCE_DONE")
                    .with_usage(Usage::new(200, 20))
                    .finish(FinishReason::Stop);
            }
            big_issued_c.store(true, Ordering::SeqCst);
            TurnPlan::new()
                .push_tool_call(
                    "big-output",
                    "exec",
                    json!({
                        "code": "text('BIG_' + 'x'.repeat(40000));",
                        "yield_time_ms": 50,
                        "max_output_tokens": 20000
                    }),
                )
                .with_usage(Usage::new(200, 20))
                .finish(FinishReason::ToolCalls)
        })
        .start()
        .await
        .expect("start mock");

    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let conn_id = setup_connection(dir.path(), &mock.base_url(), 100_000, true, Some(8_000)).await;

    let (opened, _deployment) = open_host(dir.path(), &ws_dir, None).await;
    let created = mutate(
        &opened.services,
        "create",
        json!({
            "title": "Continuation Compaction Test",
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
    let sent = mutate(
        &opened.services,
        "send",
        json!({"sessionId": session_id, "message": "start a task, then continue it"}),
    )
    .await;
    let message_id = sent["messageId"].as_str().unwrap().to_owned();
    let run_a = wait_run_id(&opened.services, &session_id, &message_id).await;
    wait_run(&opened.services, &session_id, &message_id).await;

    let before_continue = requests.lock().unwrap().len();
    let mut started = None;
    for _ in 0..50 {
        let (_, high_water) = wait_run_terminal(&opened.services, &session_id, run_a).await;
        let reply = mutate(
            &opened.services,
            "continueRun",
            json!({
                "sessionId": session_id,
                "sourceRunId": run_a.to_string(),
                "sourceHighWater": high_water,
                "model": {"connectionId": conn_id, "modelId": "fixture-default"}
            }),
        )
        .await;
        match reply["kind"].as_str() {
            Some("started") => {
                started = Some(reply);
                break;
            }
            Some("rejected")
                if matches!(
                    reply["reason"].as_str(),
                    Some("source_changed" | "busy" | "source_not_terminal")
                ) =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => panic!("continuation was rejected: {reply} ({other:?})"),
        }
    }
    let started = started.expect("continuation started");
    let run_b: RunId =
        serde_json::from_value(started["execution"]["runId"].clone()).expect("resumed run id");
    let (resumed_state, _) = wait_run_terminal(&opened.services, &session_id, run_b).await;
    assert_eq!(
        resumed_state, "completed",
        "the resumed run must finish after re-compacting"
    );

    let log = requests.lock().unwrap();
    let after: Vec<_> = log.iter().skip(before_continue).collect();
    let summary = after
        .iter()
        .position(|(is_summary, _)| *is_summary)
        .expect("the resumed run must prepare a fresh summary for the over-limit history");
    let main = after
        .iter()
        .skip(summary + 1)
        .find(|(is_summary, _)| !*is_summary)
        .expect("a main request must follow the adopted summary");
    assert!(
        main.1.contains("CONTINUED_SUMMARY"),
        "the main request must carry the adopted compaction checkpoint"
    );
}
