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
    ws_dir: &std::path::Path,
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
                        "workReadiness"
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
                                        "workspaceRoots": [{
                                            "label": "ws",
                                            "path": ws_dir.to_string_lossy()
                                        }],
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

async fn setup_connection(
    dir: &std::path::Path,
    base_url: &str,
    context_window: u64,
    code_mode: bool,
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
                        "fixture-default": {
                            "contextWindow": context_window,
                            "codeMode": code_mode,
                            "codeModeLanguage": "javascript",
                            "apiProtocol": "openai-chat-completions"
                        }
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

    // Incremental fold: step A sees CellEvent::Started (active_cells non-empty) and 1st dup call,
    // step B sees 2nd dup call (omitted across steps) and AcceptedResult::CellRecovered.
    let mut inc = recovered::RecordedInputs::default();
    let mut inc_tools = BTreeMap::new();
    let mut inc_recovered = BTreeMap::new();
    for fact in &facts[..3] {
        recovered::fold_recorded_fact(fact, &mut inc, &mut inc_recovered, &mut inc_tools).unwrap();
    }
    assert!(
        inc.active_cells.contains_key(&cell),
        "started cell must be tracked in active_cells"
    );
    assert!(inc_recovered.is_empty());
    assert!(
        inc_tools.contains_key(&ToolKey {
            attempt,
            call: "dup".into()
        }),
        "first occurrence of dup tool call is cached before second arrives"
    );
    assert_eq!(
        inc_tools.get(&ToolKey {
            attempt,
            call: "uniq".into()
        }),
        Some(&uniq_call)
    );

    for fact in &facts[3..] {
        recovered::fold_recorded_fact(fact, &mut inc, &mut inc_recovered, &mut inc_tools).unwrap();
    }
    assert!(
        !inc_tools.contains_key(&ToolKey {
            attempt,
            call: "dup".into()
        }),
        "duplicate tool call across incremental steps must be omitted"
    );
    inc.cells.extend(inc_recovered);
    assert!(
        inc.active_cells.is_empty(),
        "recovered cell must leave active_cells"
    );
    assert_eq!(inc.cells.get(&cell).map(|k| k.through), Some(5));

    // Cold fold from 0 must match incremental fold identically.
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
    assert_eq!(inc_tools, cold_tools);
}

#[tokio::test]
async fn active_background_cell_and_compacted_baseline_prefix_match_cold_reopen() {
    let main_step = Arc::new(AtomicUsize::new(0));
    let main_step_c = main_step.clone();
    let captured_requests = Arc::new(StdMutex::new(Vec::<(bool, Vec<String>)>::new()));
    let captured_c = captured_requests.clone();

    let mock: MockAiServer = MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple("fixture-default")],
            ..Default::default()
        })
        .handler_fn(move |req: &NormalizedRequest, _ctx| {
            let is_summary = req.tools.is_empty();
            let roles: Vec<String> = req
                .messages
                .iter()
                .map(|m| format!("{:?}:{}", m.role, m.text.len()))
                .collect();
            captured_c.lock().unwrap().push((is_summary, roles));
            if is_summary {
                return TurnPlan::new()
                    .push_text("CHECKPOINT_SUMMARY_BODY")
                    .with_usage(Usage::new(1500, 40))
                    .finish(FinishReason::Stop);
            }
            let n = main_step_c.fetch_add(1, Ordering::SeqCst);
            match n {
                0 => TurnPlan::new()
                    .push_tool_call(
                        "bg-cell",
                        "exec",
                        json!({
                            "code": "await new Promise(r => setTimeout(r, 800)); text('bg-done');",
                            "yield_time_ms": 50,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(1000, 40))
                    .finish(FinishReason::ToolCalls),
                1 => TurnPlan::new()
                    .push_tool_call(
                        "fg-while-bg",
                        "exec",
                        json!({
                            "code": "text('fg-step-1');",
                            "yield_time_ms": 5000,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(10_500, 40))
                    .finish(FinishReason::ToolCalls),
                2 => TurnPlan::new()
                    .push_tool_call(
                        "fg-after-compact",
                        "exec",
                        json!({
                            "code": "text('fg-step-2');",
                            "yield_time_ms": 5000,
                            "max_output_tokens": 1000
                        }),
                    )
                    .with_usage(Usage::new(2000, 40))
                    .finish(FinishReason::ToolCalls),
                3 => TurnPlan::new()
                    .push_text("RUN1_DONE")
                    .with_usage(Usage::new(2200, 20))
                    .finish(FinishReason::Stop),
                4 => TurnPlan::new()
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

    // Run 1: spawns active background cell + runs steps while cell is active + triggers compaction.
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
    let main_reqs: Vec<&Vec<String>> = reqs
        .iter()
        .filter(|(is_summary, _)| !*is_summary)
        .map(|(_, roles)| roles)
        .collect();
    assert!(
        main_reqs.len() >= 6,
        "expected at least 6 main model requests, got {}",
        main_reqs.len()
    );
    let run2_msgs = main_reqs[main_reqs.len() - 2];
    let run3_msgs = main_reqs[main_reqs.len() - 1];
    assert_eq!(
        &run3_msgs[..run2_msgs.len()],
        &run2_msgs[..],
        "cold reopen prefix must match warm inherited compacted prefix"
    );
}
