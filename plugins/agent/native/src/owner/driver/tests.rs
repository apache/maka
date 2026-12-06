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

use super::super::{driver_cells::RunCells, driver_model::PrepareStepFor};
use super::*;
use maka_agent_facts::{
    accounting::ModelEvidence,
    composition::RequestComposition,
    configuration::{CatalogMutationResult, ModelSelection},
    context::ModelPurpose,
    execution::CollaborationMode,
    input::RunInput,
    language::Language,
    model::{ModelPart, ModelToolCall, ToolInput},
    tool_call::ToolSettlement,
    tools::{
        PreparationFuture, ToolDefinition, ToolHandler, ToolNesting, ToolPreparer, ToolRegistration,
    },
};
use maka_agent_state::{Admission, DriverDomain, Store};
use maka_capabilities::call::Attachments;
use maka_event_log::{
    root::{RootNamespaces, RootOwner},
    root_store::{RootStore, SessionWorkLease, WorkEffects},
};
use maka_host_runtime::{
    application::{
        Handler, NativeActivation, NativeRegistry,
        host::{Client as HostClient, Configuration as HostConfiguration, Host, LocalCall},
        transport::{Grant, HostEndpoint, NativeGrant, gateway_native, wire::Reply},
    },
    ipc::LocalListener,
};
use maka_mock_ai::{
    FinishReason, HttpErrorSpec, MockAiBuilder, MockAiServer, TurnEvent, TurnHandle, TurnPlan,
    Usage,
};
use maka_packages::{MANIFEST_FILE, Package};
use maka_plugin_core::{
    composition::{Configuration, Input, InstanceId, Node, PackageUse, Target},
    contract::{Availability, Cardinality, Export, Import},
    operation::{OperationCleanup, OperationOutcome, OperationResult},
    package::{Declaration, EntryDeclaration, Implementation, NativeDefinition, PackageRef},
    runtime::Published,
};
use serde_json::{Value, json};
use std::{
    error::Error,
    sync::{
        Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

fn at() -> UnixMillis {
    UnixMillis(
        maka_agent_authority::now()
            .try_into()
            .expect("Unix milliseconds"),
    )
}

#[tokio::test]
async fn preview_evidence_keeps_an_observed_part_visible_at_its_original_cut() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let session = rig.start().await?;
    rig.assemble_model(
        &session,
        Budget {
            tokens: None,
            retries: 0,
            deadline: None,
        },
        false,
    )
    .await?;
    let driver = rig.driver.as_ref().unwrap();
    let execution = driver.access.execution().clone();
    let (request, attempt, _) = rig.record_model_request(Preparation::Initial).await?;
    let binding = maka_agent_facts::model::assembly::AttemptBinding {
        execution: execution.clone(),
        step_id: request.step,
        attempt_id: attempt,
        purpose: ModelPurpose::Main,
    };
    let owner = &driver.owner;
    let history = driver
        .state
        .session_history(owner.run_owner(), execution.session_id);
    let before = history.capture().await?;
    rig.tool(attempt, "exec", "preview-call", json!({"code":"1"}))
        .await?;
    let open = history.capture().await?;
    rig.finish_model_request(attempt, None).await?;
    let closed = history.capture().await?;

    assert!(
        history
            .preview_evidence(&before, &binding)
            .await?
            .is_empty()
    );
    let parts = history.preview_evidence(&open, &binding).await?;
    assert!(matches!(&parts[..], [part] if matches!(
        &part.recorded.fact,
        Fact::ModelObserved { index: 0, part: ModelPart::ToolCall { call }, .. }
            if call.id == "preview-call"
    )));
    let closed = history.preview_evidence(&closed, &binding).await?;
    assert!(matches!(
        &closed[..],
        [part, end] if part == &parts[0]
            && matches!(end.recorded.fact, Fact::ModelClosed { attempt: id, .. } if id == attempt)
    ));

    Ok(())
}

#[tokio::test]
async fn replan_history_respects_cut_and_reuses_consumed_request() -> TestResult<()> {
    use maka_agent_facts::history_snapshot::RequestSource;

    let mut rig = Rig::new()?;
    let result = AssertUnwindSafe(async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        let (original, attempt) = rig.record_model_reply(Preparation::Initial, None).await?;
        let history = &driver.model()?.history;
        let before = history.capture().await?;

        let view = driver.state.frontier(run).await?;
        let mut replan = driver
            .model()?
            .prepare_step(
                &view,
                Preparation::Initial,
                driver,
                PrepareStepFor::Publication,
            )
            .await?;
        assert_eq!(replan.request.source_digest, original.source_digest);
        let blocker = BlockerId::new();
        let evidence = view.spec.input.clone();
        rig.append(
            vec![
                Fact::Blocked {
                    blocker,
                    reason: BlockerKind::UnsupportedProtocol {
                        protocol: "test-replan".into(),
                        version: 1,
                    },
                },
                Fact::RiskAdjudicated {
                    blocker,
                    decision: RiskDecision::AuthorizeReplan {
                        evidence: evidence.clone(),
                    },
                    scope: RiskActionScope::ModelReplan {
                        attempt,
                        base_step: original.step,
                    },
                },
            ],
            vec![],
        )
        .await?;
        let adjudicated = history.capture().await?;

        // Give the frozen replan a distinct source cut to observe which base replay selects.
        let source = ContentBlob::json(&RequestSource {
            cut: before.clone(),
            current: before.clone(),
            current_revision: view.revision,
        })?;
        replan.request.source_capture = source.reference().clone();
        replan.request.source_digest = before.digest.clone();
        replan.request.projection = None;
        replan.request.adjudications = vec![AdjudicationBasis { blocker, evidence }];
        let request = ContentBlob::json(&replan.request)?;
        replan.contents.extend([source, request.clone()]);
        rig.append(
            vec![Fact::StepPrepared {
                step: replan.request.step,
                request: request.reference().clone(),
                adjudications: vec![blocker],
            }],
            replan.contents,
        )
        .await?;

        assert!(!history.has_risk_adjudication(&before, run).await?);
        for (view, expected) in [
            (
                history.view_at(&adjudicated, run).await?,
                &original.source_digest,
            ),
            (driver.state.frontier(run).await?, &before.digest),
        ] {
            let next = driver
                .model()?
                .prepare_step(
                    &view,
                    Preparation::Initial,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            assert_eq!(&next.request.source_digest, expected);
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    })
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

fn package(
    id: &str,
    definition: NativeDefinition,
    imports: BTreeMap<String, Import>,
) -> TestResult<Package> {
    let declaration = Declaration {
        host: Some(EntryDeclaration {
            implementation: Implementation::Native {
                implementation: definition.implementation,
            },
            configuration: definition.configuration,
            imports,
            exports: definition
                .exports
                .into_iter()
                .map(|(name, contract)| {
                    (
                        name,
                        Export {
                            contract,
                            availability: Availability::Required,
                        },
                    )
                })
                .collect(),
        }),
        ui: None,
        composition: None,
    };
    Ok(Package::new(BTreeMap::from([(
        MANIFEST_FILE.into(),
        serde_json::to_vec(&json!({
            "schemaVersion":1, "id":id, "application":declaration
        }))?,
    )]))?)
}

fn node(
    key: Uuid,
    package: PackageRef,
    values: Value,
    bindings: BTreeMap<String, Vec<Target>>,
) -> Node {
    Node {
        key,
        package: package.into(),
        use_package: PackageUse::Host,
        configuration: Configuration {
            values: serde_json::from_value(values).unwrap(),
            parameters: BTreeMap::new(),
        },
        parameters: Configuration::default(),
        bindings,
        disabled: false,
        overrides: vec![],
    }
}

// A lifetime assertion only; this marker never supplies physical cleanup evidence.
struct AdmissionGuard(Arc<AtomicBool>);
impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct PendingCallback {
    owner: effects::OriginalEffects,
    original: Arc<Mutex<effects::OriginalEffect>>,
    task: JoinHandle<Result<ToolSuccess, ToolError>>,
}

struct OrdinaryTool(StdMutex<Option<oneshot::Receiver<()>>>);
impl ToolPreparer for OrdinaryTool {
    fn names(&self) -> Vec<String> {
        vec!["ordinary_local".into()]
    }
    fn prepare(
        &self,
        _name: String,
        _input: Value,
        _context: ToolCallContext,
        _cancellation: CancellationToken,
    ) -> PreparationFuture {
        let receiver = self
            .0
            .lock()
            .unwrap()
            .take()
            .expect("one original Ordinary preparation");
        Box::pin(async move {
            Ok(PreparedEffect::new(move |cancellation| {
                Box::pin(async move {
                    tokio::select! {
                        result = receiver => result.map_err(|error| ToolError::Failed(error.to_string()))?,
                        _ = cancellation.cancelled() => return Err(ToolError::Failed("ordinary cancelled".into())),
                    }
                    Ok(ToolSuccess::from(ToolOutput::Text("ordinary done".into())))
                })
            }))
        })
    }
}

/// Ends like a tool whose connection was retired mid-call: no result is known.
struct UncertainTool;
impl ToolPreparer for UncertainTool {
    fn names(&self) -> Vec<String> {
        vec!["uncertain_local".into()]
    }
    fn prepare(
        &self,
        _name: String,
        _input: Value,
        _context: ToolCallContext,
        _cancellation: CancellationToken,
    ) -> PreparationFuture {
        Box::pin(async {
            Ok(PreparedEffect::new(|_| {
                Box::pin(async {
                    Err(ToolError::OutcomeUnknown(
                        "the server stopped answering".into(),
                    ))
                })
            }))
        })
    }
}

enum TestDirectory {
    Owned(tempfile::TempDir),
    Borrowed(std::path::PathBuf),
}
impl TestDirectory {
    fn path(&self) -> &std::path::Path {
        match self {
            Self::Owned(directory) => directory.path(),
            Self::Borrowed(path) => path,
        }
    }
}

struct Rig {
    directory: TestDirectory,
    socket_directory: TestDirectory,
    model_listener: std::net::TcpListener,
    model_overrides: Value,
    model_idle_timeout: Option<Duration>,
    uncertain_tool: bool,
    extra_tools: Vec<ToolRegistration>,
    native_grants: Vec<NativeGrant>,
    root_router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    peer_address: Option<std::net::SocketAddr>,
    store: Option<Arc<RootStore>>,
    host: Option<Arc<Host>>,
    serving: Option<JoinHandle<Result<(), String>>>,
    stop_serving: CancellationToken,
    client: Option<HostClient>,
    call: Option<LocalCall>,
    captured: Arc<StdMutex<Option<Arc<Owner>>>>,
    completion_gate: Arc<preset_test_gate::Gate>,
    lease: Option<SessionWorkLease>,
    work_effects: Option<WorkEffects>,
    driver: Option<Arc<NativeDriver>>,
    cells: Option<Arc<RunCells>>,
    ordinary: Option<effects::OriginalEffects>,
    gate: Option<oneshot::Sender<()>>,
    callbacks: Vec<PendingCallback>,
}

impl Rig {
    fn new() -> TestResult<Self> {
        let socket_directory = tempfile::tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                socket_directory.path(),
                std::fs::Permissions::from_mode(0o700),
            )?;
        }
        let model_listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
        model_listener.set_nonblocking(true)?;
        Ok(Self {
            directory: TestDirectory::Owned(tempfile::tempdir()?),
            socket_directory: TestDirectory::Owned(socket_directory),
            model_listener,
            model_overrides: json!({}),
            model_idle_timeout: None,
            uncertain_tool: false,
            extra_tools: vec![],
            native_grants: vec![],
            root_router: None,
            peer_address: None,
            store: None,
            host: None,
            serving: None,
            stop_serving: CancellationToken::new(),
            client: None,
            call: None,
            captured: Arc::default(),
            completion_gate: Arc::default(),
            lease: None,
            work_effects: None,
            driver: None,
            cells: None,
            ordinary: None,
            gate: None,
            callbacks: vec![],
        })
    }

    async fn start(&mut self) -> TestResult<String> {
        self.start_configured(None, |_| {}).await
    }

    async fn start_configured(
        &mut self,
        observation: Option<crate::model::Observation>,
        configure: impl FnOnce(&mut Value),
    ) -> TestResult<String> {
        let root_path = self.directory.path().join("root");
        let workspace = self.directory.path().join("workspace");
        let namespaces = RootNamespaces {
            ownership: self.directory.path().join("owners"),
            control: self.directory.path().join("control"),
        };
        let root = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&workspace)?;
            RootOwner::create(&root_path, &namespaces)
        })
        .await??;
        let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        migrations.sort_by_key(|migration| migration.version);
        let store = Arc::new(RootStore::open(Arc::new(root), &migrations).await?);
        self.store = Some(store.clone());
        let agent = package(
            "maka.tests.wait-agent",
            maka_agent_api::native(),
            BTreeMap::new(),
        )?;
        let gateway = package(
            "maka.tests.wait-client",
            gateway_native(),
            BTreeMap::from([(
                "agent".into(),
                Import {
                    contract: maka_agent_api::contract(),
                    cardinality: Cardinality::One,
                },
            )]),
        )?;
        let agent_key = Uuid::new_v4();
        let gateway_key = Uuid::new_v4();
        let mut configuration = json!({
            "locale":"en",
            "permissions":{"access":"read_only","requestPermissions":false},
            "workspaceRoots":[{"label":"test","path":self.directory.path().join("workspace")}],
            "tools":[]
        });
        configure(&mut configuration);
        let input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "agent".into(),
                    node(
                        agent_key,
                        agent.application_ref(),
                        configuration,
                        BTreeMap::new(),
                    ),
                ),
                (
                    "client".into(),
                    node(
                        gateway_key,
                        gateway.application_ref(),
                        json!({}),
                        BTreeMap::from([(
                            "agent".into(),
                            vec![Target::Instance {
                                path: vec!["agent".into()],
                                export: "agent".into(),
                            }],
                        )]),
                    ),
                ),
            ]),
        };
        let deployment = Uuid::new_v4();
        store
            .commit_application(deployment, 0, input, vec![], vec![agent, gateway])
            .await?;
        self.attach_host(store, deployment, gateway_key, false, observation)
            .await?;
        self.call = Some(self.client.as_ref().unwrap().call("agent", "create".into(), json!({
            "title":"native wait original read failure", "labels":[],
            "workspace":{"kind":"directory","path":self.directory.path().join("workspace")}
        }), Attachments::new()).await?);
        let call = self.call.as_mut().unwrap();
        call.start().await?;
        assert!(matches!(call.receive().await?, Reply::Prepared { .. }));
        let terminal = call
            .confirm(json!({"test":"native-wait-original-read"}))
            .await?;
        let Reply::Mutation { reply, cleanup } = terminal else {
            return Err("create did not return its original mutation".into());
        };
        cleanup?;
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            cleanup: OperationCleanup::Confirmed,
        } = &reply.receipt
        else {
            return Err("create receipt or physical cleanup not confirmed".into());
        };
        assert_eq!(value["kind"], "created");
        let session = value["session"]["id"]
            .as_str()
            .ok_or("created session missing")?
            .to_owned();
        call.close().await?;
        self.call = None;
        Ok(session)
    }

    async fn attach_host(
        &mut self,
        store: Arc<RootStore>,
        deployment: Uuid,
        gateway_key: Uuid,
        model_test: bool,
        observation: Option<crate::model::Observation>,
    ) -> TestResult<()> {
        self.store = Some(store.clone());
        let data = store.data_writer()?;
        let state = Store::new(data.clone(), DriverDomain::new(data)?)?;
        let catalog = Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled()?,
        ));
        let mut registry = NativeRegistry::default();
        if let Some(router) = &self.root_router {
            registry.set_root_router(router.clone());
        }
        if model_test {
            maka_settings_native::provide(&mut registry, catalog.clone())?;
            maka_files_native::provide(&mut registry)?;
            maka_processes_native::provide(&mut registry)?;
            maka_web::provide(&mut registry)?;
        }
        let primary_agent = store
            .load_application(deployment)
            .await?
            .ok_or("test deployment missing")?
            .source()
            .input
            .instances["agent"]
            .key;
        let model_idle_timeout = self.model_idle_timeout;
        let capture = self.captured.clone();
        let completion_gate = self.completion_gate.clone();
        let helper = std::env::current_exe()?;
        registry.insert(
            maka_agent_api::IMPLEMENTATION.into(),
            Arc::new(move |context, configuration| {
                let (capture, catalog, state, helper) = (
                    capture.clone(),
                    catalog.clone(),
                    state.clone(),
                    helper.clone(),
                );
                let completion_gate = completion_gate.clone();
                Box::pin(async move {
                    match Owner::open(
                        context,
                        configuration,
                        catalog,
                        state,
                        helper,
                        Default::default(),
                    )
                    .await
                    {
                        Ok(mut owner) => {
                            if let Some(timeout) = model_idle_timeout {
                                let owner = Arc::get_mut(&mut owner).unwrap();
                                owner.credentials.executor = maka_model::ModelExecutor::for_source(
                                    timeout,
                                    owner.revision.clone(),
                                )
                                .unwrap();
                            }
                            let owner = match observation {
                                Some(observe) => owner.with_model_observation(observe),
                                None => owner,
                            };
                            if owner.run_owner().namespace == InstanceId(vec![primary_agent]) {
                                *capture.lock().unwrap() = Some(owner.clone());
                            }
                            let service = Arc::new(crate::service::Agent(owner));
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    "agent".into(),
                                    Published {
                                        contract: maka_agent_api::contract(),
                                        value: Arc::new(preset_test_gate::HandlerGate {
                                            inner: service.clone(),
                                            gate: completion_gate,
                                        })
                                            as Arc<dyn Handler>,
                                    },
                                )])),
                                owner: service,
                            }
                        }
                        Err(error) => error.activation(),
                    }
                })
            }),
        )?;
        let methods: &[&str] = if model_test {
            &[
                "memories",
                "memory",
                "loadedMemories",
                "memoryHistory",
                "memoryEvidence",
                "memorySource",
                "recall",
                "changeMemory",
                "reconcileMemories",
                "automaticMemory",
                "setAutomaticMemory",
                "requestMemoryExtraction",
                "extractMemories",
                "rememberConversation",
                "pendingMemories",
                "roles",
                "watchRoles",
                "role",
                "saveRole",
                "deleteRole",
                "agentRole",
                "fork",
                "list",
                "metadata",
                "pendingInteractions",
                "interaction",
                "respond",
                "create",
                "lookupSubmission",
                "submitMessage",
                "withdrawSubmission",
                "continuationAvailability",
                "continueRun",
                "history",
                "source",
                "models",
                "observe",
                "watch",
                "history",
                "roomState",
                "roomSearch",
                "roomManage",
                "markRead",
                "toolImage",
                "historyImages",
                "tools",
                "predictNextMessage",
                "changeSession",
                "askQuickQuestion",
                "import",
                "compact",
                "selectBackend",
                "execution",
                "stop",
                "send",
                "uploadAttachment",
                "work",
                "workReadiness",
                "previewHistoryCheckpoint",
                "publishCheckpoint",
                "prepareCheckpoint",
                "activateCheckpoint",
                "queue",
                "queueMessage",
                "editQueue",
                "openBot",
                "botOutbox",
                "watchBotOutbox",
                "markBotRead",
                "catalog",
                "watchWorkerProgress",
                "sessionList",
                "sessionRead",
                "sessionCreate",
                "sessionSend",
                "sessionStop",
                "sessionManage",
                "schedule",
                "testScheduleScript",
                "schedules",
                "metadata",
                "changeSession",
                "saveFile",
                "project",
                "projects",
                "projectMcp",
                "trustProjectMcp",
                "declineProjectMcp",
                "mcpConfigurations",
                "manageMcpServer",
                "setProjectMcpDecision",
                "sessionMcp",
                "sessionWorkspaceAvailable",
                "changeSessionWorkspace",
                "listFiles",
                "stop",
            ]
        } else {
            &[
                "create",
                "memorySource",
                "changeMemory",
                "history",
                "watch",
                "historyRequests",
                "observe",
                "attachmentIsImage",
                "watch",
                "send",
                "work",
                "source",
                "search",
                "fork",
                "list",
                "continuationAvailability",
                "continueRun",
                "execution",
                "stop",
                "goal",
                "changeGoal",
                "sessionList",
                "sessionRead",
                "sessionCreate",
                "sessionSend",
                "sessionStop",
                "sessionManage",
                "metadata",
                "selectBackend",
                "listFiles",
            ]
        };
        let mut endpoints = BTreeMap::from([(
            "agent".into(),
            HostEndpoint {
                consumer: InstanceId(vec![gateway_key]),
                import: "agent".into(),
                grant: Grant {
                    methods: methods.iter().map(|method| (*method).into()).collect(),
                    recovery: false,
                },
            },
        )]);
        if self.root_router.is_some() {
            use maka_agent_api::contract::cross_root::{DELIVER, LIST, READ};
            endpoints.get_mut("agent").unwrap().grant.methods.extend([
                DELIVER.into(),
                READ.into(),
                LIST.into(),
            ]);
        }
        if model_test {
            endpoints.insert(
                "schedules_readonly".into(),
                HostEndpoint {
                    consumer: InstanceId(vec![gateway_key]),
                    import: "agent".into(),
                    grant: Grant {
                        methods: ["schedules".into()].into(),
                        recovery: false,
                    },
                },
            );
            endpoints.insert(
                "checkpoint_receipts".into(),
                HostEndpoint {
                    consumer: InstanceId(vec![gateway_key]),
                    import: "agent".into(),
                    grant: Grant {
                        methods: ["checkpointReceipt".into()].into(),
                        recovery: true,
                    },
                },
            );
            endpoints.insert(
                "receipts".into(),
                HostEndpoint {
                    consumer: InstanceId(vec![gateway_key]),
                    import: "receipts".into(),
                    grant: Grant {
                        methods: ["read".into()].into(),
                        recovery: true,
                    },
                },
            );
            endpoints.insert(
                "web".into(),
                HostEndpoint {
                    consumer: InstanceId(vec![gateway_key]),
                    import: "web".into(),
                    grant: Grant {
                        methods: ["snapshot".into(), "save".into()].into(),
                        recovery: false,
                    },
                },
            );
            endpoints.insert(
                "settings".into(),
                HostEndpoint {
                    consumer: InstanceId(vec![gateway_key]),
                    import: "settings".into(),
                    grant: Grant {
                        methods: [
                            "assistantPreferences".into(),
                            "connections".into(),
                            "create".into(),
                            "update".into(),
                            "updateAssistantPreferences".into(),
                            "usage".into(),
                        ]
                        .into(),
                        recovery: false,
                    },
                },
            );
        }
        if model_test
            && store
                .load_application(deployment)
                .await?
                .is_some_and(|loaded| loaded.source().input.instances.contains_key("memory_peer"))
        {
            endpoints.insert(
                "memory_peer".into(),
                HostEndpoint {
                    consumer: InstanceId(vec![gateway_key]),
                    import: "memory_peer".into(),
                    grant: Grant {
                        methods: ["create", "memory", "changeMemory"]
                            .map(String::from)
                            .into(),
                        recovery: false,
                    },
                },
            );
        }
        let native = if !self.native_grants.is_empty() {
            self.native_grants.clone()
        } else if model_test {
            let loaded = store
                .load_application(deployment)
                .await?
                .ok_or("deployment missing")?;
            let instances = &loaded.source().input.instances;
            let mut grants = vec![NativeGrant {
                origin: InstanceId(vec![instances["agent"].key]),
                consumer: InstanceId(vec![instances["agent"].key]),
                provider: InstanceId(vec![instances["web"].key]),
                export: "web".into(),
                methods: ["capture".into()].into(),
                recovery: true,
            }];
            if let Some(processes) = instances.get("processes") {
                grants.push(NativeGrant {
                    origin: InstanceId(vec![instances["agent"].key]),
                    consumer: InstanceId(vec![processes.key]),
                    provider: InstanceId(vec![instances["web"].key]),
                    export: "web".into(),
                    methods: ["probe".into()].into(),
                    recovery: true,
                });
            }
            grants
        } else {
            vec![]
        };
        let host = Host::open(
            store,
            deployment,
            registry,
            None,
            HostConfiguration::PublicHost {
                endpoints,
                native,
                product_methods: Default::default(),
            },
        )
        .await?;
        self.host = Some(host.clone());
        #[cfg(unix)]
        let socket = self.socket_directory.path().join("wait.sock");
        #[cfg(windows)]
        let socket =
            std::path::PathBuf::from(format!(r"\\.\pipe\maka-agent-test-{}", Uuid::new_v4()));
        let listener = LocalListener::bind(&socket)?;
        let websocket = if self.root_router.is_some() {
            let listener =
                maka_host_runtime::application::host::websocket::WebSocketListener::bind(
                    ([127, 0, 0, 1], 0).into(),
                    vec![],
                )
                .await?;
            self.peer_address = Some(listener.local_addr()?);
            Some(listener)
        } else {
            None
        };
        let cancel = self.stop_serving.clone();
        self.serving = Some(tokio::spawn(async move {
            host.serve(listener, websocket, cancel).await
        }));
        self.client = Some(HostClient::connect(&socket, None).await?);
        Ok(())
    }

    async fn assemble(&mut self, session: &str) -> TestResult<()> {
        self.assemble_budget(session, None).await
    }

    async fn assemble_budget(&mut self, session: &str, tokens: Option<u64>) -> TestResult<()> {
        self.assemble_model(
            session,
            Budget {
                tokens,
                retries: 0,
                deadline: None,
            },
            true,
        )
        .await
    }

    async fn assemble_model(
        &mut self,
        session: &str,
        budget: Budget,
        with_ordinary_tool: bool,
    ) -> TestResult<()> {
        self.assemble_backend(session, budget, with_ordinary_tool, false)
            .await
    }

    async fn assemble_backend(
        &mut self,
        session: &str,
        budget: Budget,
        with_ordinary_tool: bool,
        external: bool,
    ) -> TestResult<()> {
        let owner = self
            .captured
            .lock()
            .unwrap()
            .clone()
            .ok_or("factory did not return its actual owner")?;
        let catalog = owner.configuration.catalog().await?;
        let connection = owner.configuration.create_connection(serde_json::from_value(json!({
            "expectedCatalogRevision":catalog.revision,
            "connection":{
                "slug":"wait-local", "name":"wait-local",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":format!("http://{}/v1", self.model_listener.local_addr()?)},
                "enabled":true, "enabledModelIds":["llama3.2"],
                "modelOverrides":self.model_overrides
            }
        }))?).await?;
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = connection
        else {
            return Err("local model configuration was not committed".into());
        };
        let source = crate::model::Source::select(
            owner.configuration.clone(),
            owner.catalog.clone(),
            owner.credentials.clone(),
            ModelSelection {
                service_tier: None,
                connection_id: connection.connection_id,
                model_id: "llama3.2".into(),
            },
            None,
            session.into(),
            owner.revision.clone(),
        )
        .await?;
        let current = owner.mutable_session(session).await?;
        let scope = owner
            .current_work_scope(session, &current.configuration)
            .await?;
        let (lease, work_effects) = scope.accept(CancellationToken::new());
        self.lease = Some(lease);
        self.work_effects = Some(work_effects);
        let lease = self.lease.as_ref().unwrap();
        let custody = lease.store().work_custody()?;
        let state = owner.durable.with_data_writer(
            owner
                .store
                .data_writer_for_work(custody.as_ref(), session)?,
        )?;
        let external_backend = if external {
            Some(
                owner
                    .executors
                    .select(maka_agent_facts::executor::Selection {
                        executor: "external".into(),
                        settings: maka_agent_facts::executor::Settings {
                            runtime: Some("codex".into()),
                            ..Default::default()
                        },
                    })?,
            )
        } else {
            None
        };
        let backend = match &external_backend {
            Some(backend) => ContentBlob::json(&backend.accepted)?,
            None => ContentBlob::json(&source.accepted)?,
        };
        let empty = ContentBlob::json(&RunInput::Message {
            content: "native wait original read failure".to_string().into(),
            request_fingerprint: None,
            source_messages: vec![],
        })?;
        let system = ContentBlob::json(&Option::<maka_agent_facts::execution::SystemPrompt>::None)?;
        let ordinary_tool = with_ordinary_tool.then(|| {
            let (sender, receiver) = oneshot::channel();
            self.gate = Some(sender);
            ToolRegistration {
                definition: ToolDefinition {
                    name: "ordinary_local".into(),
                    description: "Finite private regression callback".into(),
                    input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
                    provider: None,
                    freeform: None,
                    output_schema: None,
                },
                nesting: ToolNesting::DirectOnly,
                semantics: ToolSemantics::Parallel,
                handler: ToolHandler::Prepared(Arc::new(OrdinaryTool(StdMutex::new(Some(receiver))))),
            }
        });
        let uncertain_tool = self.uncertain_tool.then(|| ToolRegistration {
            definition: ToolDefinition {
                name: "uncertain_local".into(),
                description: "Ends without a known result".into(),
                input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
                provider: None,
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::DirectOnly,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(Arc::new(UncertainTool)),
        });
        let extra_tools = std::mem::take(&mut self.extra_tools);
        let direct_only = ordinary_tool
            .iter()
            .chain(uncertain_tool.iter())
            .chain(extra_tools.iter())
            .filter(|reg| matches!(reg.nesting, ToolNesting::DirectOnly))
            .map(|reg| reg.definition.name.clone())
            .collect();
        let catalog = maka_tools::ToolCatalog::new(
            ordinary_tool
                .into_iter()
                .chain(uncertain_tool)
                .chain(extra_tools),
        )?;
        let tools = ContentBlob::json(&crate::tools::SelectionSnapshot {
            definitions: catalog.definitions().cloned().collect(),
            direct_only,
            services: vec![],
            internal_bindings: Default::default(),
        })?;
        let workspace = current.configuration.workspace.clone();
        let access_mode = current.configuration.permissions.access;
        let root_path = owner.store.owned_root()?.canonical_path().to_path_buf();
        let sandbox = tokio::task::spawn_blocking(move || {
            maka_workspace_support::sandbox(&workspace, access_mode, &root_path)
        })
        .await??
        .0;
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: owner.run_owner(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: Uuid::new_v4().to_string(),
            },
            workspace: current.configuration.workspace.path.clone(),
            permission_basis: current.configuration.permission_basis(),
            permission_ceiling: maka_sandbox::Permissions {
                sandbox,
                approval: maka_sandbox::Approval::Never,
            },
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: match &external_backend {
                Some(external) => BackendSpec::Executor {
                    selection: external.accepted.selection.clone(),
                    descriptor: backend.reference().clone(),
                },
                None => BackendSpec::Model {
                    binding: source.accepted.binding.clone(),
                    descriptor: backend.reference().clone(),
                },
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            automatic_memory_epoch: None,
            memory_admission: Default::default(),
            memory_projection: None,
            system_prompt: system.reference().clone(),
            tool_selection: tools.reference().clone(),
            input: empty.reference().clone(),
            budget,
            budget_basis: None,
        };
        let admission = Admission::new(spec, at(), vec![backend, empty, system, tools]);
        let run = admission.run();
        // The activated scheduler must not reserve this fixture's Run before its claim.
        let runs = owner.runs.state().await;
        state.admit(admission).await?;
        let view = state.frontier(run).await?;
        let claim = state.claim(run).await?;
        drop(runs);
        let access = owner.run_access(Arc::new(view.spec.clone()), claim, lease)?;
        let workers = TaskTracker::new();
        let cleanup = Evidence::default();
        let cells = RunCells::new(
            owner.clone(),
            access.clone(),
            owner.code_executor.clone(),
            workers.clone(),
            cleanup.clone(),
        )?;
        self.cells = Some(cells.clone());
        let model = DriverModel {
            memory: None,
            state: state.clone(),
            history: state.session_history(view.spec.owner.clone(), view.spec.session_id.clone()),
            log: Arc::new(lease.store()),
            source: Arc::new(source),
            executor: owner.credentials.executor.clone(),
            resources: owner.services.model_preparation_resources(),
            execution: access.execution().clone(),
            cancellation: CancellationToken::new(),
            cleanup: cleanup.clone(),
            workers: workers.clone(),
            original_cleanup: Default::default(),
            conversation: Default::default(),
            replay_cache: Default::default(),
            handoffs: owner.prompt_handoffs.clone(),
            preview: tokio::sync::watch::channel(None).0,
        };
        self.ordinary = Some(effects::OriginalEffects::new(
            state.clone(),
            owner.services.clone(),
            access.clone(),
        ));
        let external_effects = external_backend
            .as_ref()
            .map(|_| {
                super::super::driver_external_effects::NativeExternalEffects::new(
                    owner.clone(),
                    access.clone(),
                    access.claim().clone(),
                    cleanup.clone(),
                    workers.clone(),
                    Some(cells.clone()),
                )
            })
            .transpose()?;
        let native_backend = match external_backend {
            Some(backend) => {
                NativeBackend::Executor(Arc::new(super::super::driver_executor::DriverExecutor {
                    state: state.clone(),
                    state_root: owner.store.owned_root()?.canonical_path().to_path_buf(),
                    backend,
                    access: access.clone(),
                    inputs: Arc::new(super::super::driver_executor_inputs::NativeInputs::new(
                        owner.clone(),
                        access.clone(),
                        access.claim().clone(),
                    )?),
                    instructions: None,
                    cancellation: CancellationToken::new(),
                    root_observation: CancellationToken::new(),
                    prepared_private: Default::default(),
                    candidate_capture: Default::default(),
                    publication: Default::default(),
                    cleanup: cleanup.clone(),
                    workers: workers.clone(),
                    retained: Arc::default(),
                }))
            }
            None => NativeBackend::Model {
                model,
                cells: Some(cells),
            },
        };
        let driver = Arc::new(NativeDriver::new(
            owner.clone(),
            state,
            access,
            catalog,
            owner.mcp_projects.base.clone(),
            native_backend,
            CancellationToken::new(),
            cleanup,
            workers,
        ));
        if let Some(effects) = external_effects {
            driver.attach_external_effects(effects)?;
        }
        self.driver = Some(driver);
        Ok(())
    }

    async fn append(
        &self,
        facts: Vec<Fact>,
        contents: Vec<ContentBlob>,
    ) -> TestResult<maka_agent_state::Commit> {
        self.append_for(
            self.driver.as_ref().unwrap().access.claim(),
            facts,
            contents,
        )
        .await
    }
    async fn append_for(
        &self,
        claim: &maka_agent_state::DriverClaim,
        facts: Vec<Fact>,
        contents: Vec<ContentBlob>,
    ) -> TestResult<maka_agent_state::Commit> {
        let driver = self.driver.as_ref().unwrap();
        let view = driver.state.frontier(claim.run()).await?;
        Ok(driver
            .state
            .append(
                claim,
                (&view).into(),
                facts
                    .into_iter()
                    .map(|fact| Change::new(fact, at()))
                    .collect(),
                contents,
            )
            .await?)
    }

    async fn record_model_reply(
        &self,
        mode: maka_agent_engine::ports::Preparation,
        summary: Option<&str>,
    ) -> TestResult<(RequestSpec, ModelAttemptId)> {
        let (request, attempt, _) = self.record_model_request(mode).await?;
        self.finish_model_request(attempt, summary).await?;
        Ok((request, attempt))
    }

    async fn record_model_request(
        &self,
        mode: maka_agent_engine::ports::Preparation,
    ) -> TestResult<(RequestSpec, ModelAttemptId, UnixMillis)> {
        self.record_model_request_for(mode, PrepareStepFor::Publication)
            .await
    }

    async fn record_model_request_for(
        &self,
        mode: maka_agent_engine::ports::Preparation,
        target: PrepareStepFor,
    ) -> TestResult<(RequestSpec, ModelAttemptId, UnixMillis)> {
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let mut prepared = driver
            .model()?
            .prepare_step(&view, mode, driver, target)
            .await?;
        let request = &prepared.request;
        let body = ContentBlob::json(request)?;
        prepared.contents.push(body.clone());
        let attempt = ModelAttemptId::new();
        let started = at();
        let mut changes = vec![Change::new(
            Fact::StepPrepared {
                step: request.step,
                request: body.reference().clone(),
                adjudications: vec![],
            },
            started,
        )];
        for notice in prepared.notifications {
            changes.push(Change::new(
                Fact::Cell {
                    event: maka_agent_facts::cells::CellEvent::NotificationConsumed {
                        cell: notice.cell,
                        notification: notice.id,
                        step: request.step,
                    },
                },
                started,
            ));
        }
        changes.extend([
            Change::new(
                Fact::ModelAttemptPrepared {
                    attempt,
                    step: request.step,
                },
                started,
            ),
            Change::new(
                Fact::ModelAttemptAdmitted {
                    attempt,
                    upstream: json!({"test":"compaction"}),
                },
                started,
            ),
        ]);
        driver
            .state
            .append(
                driver.access.claim(),
                (&view).into(),
                changes,
                prepared.contents,
            )
            .await?;
        Ok((prepared.request, attempt, started))
    }

    async fn finish_model_request(
        &self,
        attempt: ModelAttemptId,
        summary: Option<&str>,
    ) -> TestResult<()> {
        self.append(
            vec![
                Fact::ModelClosed {
                    attempt,
                    outcome: maka_agent_facts::accounting::Outcome::Success,
                    diagnostic: None,
                    usage: Default::default(),
                    protocol: json!({
                        "finishReason":"stop",
                        "summary": summary.map(|text| json!({"kind":"text","summary":{"text":text}})),
                    }),
                },
                Fact::ModelCleanupObserved { attempt, cleanup: OperationCleanup::Confirmed },
            ],
            vec![],
        ).await?;
        Ok(())
    }

    async fn attempt(&self) -> TestResult<ModelAttemptId> {
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let BackendSpec::Model {
            binding,
            descriptor,
        } = &view.spec.backend
        else {
            unreachable!()
        };
        let source = ContentBlob::json(&json!({"test":"native-wait-provider-input"}))?;
        let surface = ContentBlob::json(&maka_agent_facts::composition::CompositionSurface {
            system_prompt: None,
            tools: vec![],
            sources: vec![],
        })?;
        let step = StepId::new();
        let request = ContentBlob::json(&RequestSpec {
            schema_version: SCHEMA_VERSION,
            step,
            composition: RequestComposition {
                surface: surface.reference().clone(),
                dynamic_context: vec![],
                tool_catalog_digest: source.reference().digest.clone(),
                provider_options: None,
                max_output_tokens: None,
            },
            summary_repair_of: None,
            compaction_recovery: None,
            required_tool_choice: false,
            required_tool_fallback_of: None,
            source_capture: descriptor.clone(),
            source_digest: descriptor.digest.clone(),
            effective_source_digest: descriptor.digest.clone(),
            provenance: source.reference().clone(),
            tool_contracts: None,
            projection: None,
            adjudications: vec![],
            steering: vec![],
            request: source.reference().clone(),
            protocol: "maka.tests.native-wait".into(),
            protocol_version: 1,
            recovery_contract: source.reference().clone(),
            request_contents: vec![],
            accounting: ModelEvidence {
                binding: binding.clone(),
                model_id: binding.model.clone(),
                purpose: ModelPurpose::Main,
                quote: None,
            },
        })?;
        let attempt = ModelAttemptId::new();
        self.append(
            vec![
                Fact::StepPrepared {
                    step,
                    request: request.reference().clone(),
                    adjudications: vec![],
                },
                Fact::ModelAttemptPrepared { attempt, step },
                Fact::ModelAttemptAdmitted {
                    attempt,
                    upstream: json!({"test":"native-wait-provider-input"}),
                },
            ],
            vec![source, surface, request],
        )
        .await?;
        Ok(attempt)
    }

    async fn tool(
        &self,
        attempt: ModelAttemptId,
        name: &str,
        call: &str,
        input: Value,
    ) -> TestResult<(ToolKey, u64)> {
        self.tool_with_display(attempt, name, call, input, ToolDisplay::default())
            .await
    }

    async fn tool_with_display(
        &self,
        attempt: ModelAttemptId,
        name: &str,
        call: &str,
        input: Value,
        display: ToolDisplay,
    ) -> TestResult<(ToolKey, u64)> {
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let key = ToolKey {
            attempt,
            call: call.into(),
        };
        let input_blob = ContentBlob::json(&input)?;
        let commit = self
            .append(
                vec![
                    Fact::ModelObserved {
                        attempt,
                        index: view.attempts[&attempt].observed,
                        part: ModelPart::ToolCall {
                            call: ModelToolCall {
                                id: call.into(),
                                name: name.into(),
                                input: ToolInput::Json(input),
                                provider_options: None,
                                provider_executed: false,
                            },
                        },
                        continuation: None,
                    },
                    Fact::ToolDecided {
                        tool: key.clone(),
                        decision: ToolDecision::Approved {
                            semantics: ToolSemantics::Parallel,
                            input: input_blob.reference().clone(),
                            resources: vec![],
                            approval: None,
                            display,
                        },
                    },
                    Fact::ToolAdmitted { tool: key.clone() },
                ],
                vec![input_blob],
            )
            .await?;
        Ok((key, commit.facts.last().unwrap().revision))
    }

    fn begin(
        &mut self,
        effect: PreparedEffect,
        sequence: u64,
        key: ToolKey,
        source: DispatchSource,
        owner: effects::OriginalEffects,
        released: Arc<AtomicBool>,
    ) -> TestResult<()> {
        let running = effect
            .guarded(move || Ok(AdmissionGuard(released)))
            .begin(sequence, CancellationToken::new())?;
        let (custody, callback) = running.execute();
        let original = owner.own(custody, key, None, source);
        self.callbacks.push(PendingCallback {
            owner,
            original,
            task: tokio::spawn(callback),
        });
        Ok(())
    }

    async fn complete(&mut self) -> TestResult<DispatchOutcome> {
        let joined = (&mut self.callbacks.last_mut().unwrap().task).await;
        let callback = self.callbacks.pop().unwrap();
        Ok(callback
            .owner
            .complete(callback.original, joined?, None)
            .await?)
    }

    async fn check(&mut self) -> TestResult<()> {
        let session = self.start().await?;
        self.assemble(&session).await?;
        let attempt = self.attempt().await?;
        let exec_input = json!({"code":"text('native-wait-finite-vm')","yield_time_ms":30000});
        let (exec_key, exec_t1) = self
            .tool(attempt, "exec", "original-exec", exec_input.clone())
            .await?;
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let context = driver.context(&view, &exec_key)?;
        let (exec, source) = self
            .cells
            .as_ref()
            .unwrap()
            .prepare(
                context,
                "exec",
                &exec_input,
                driver.catalog.clone(),
                CancellationToken::new(),
                CancellationToken::new(),
            )
            .await?;
        let exec_released = Arc::new(AtomicBool::new(false));
        self.begin(
            exec,
            exec_t1,
            exec_key.clone(),
            source,
            driver.original_effects.clone(),
            exec_released.clone(),
        )?;
        self.complete().await?;
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let cell = view
            .cells
            .values()
            .find(|cell| {
                matches!(&cell.owner,
            maka_agent_facts::cells::CellOwner::Agent { call, .. } if call == &exec_key.call)
            })
            .ok_or("actual exec Cell missing")?
            .id;
        let (ordinary_key, ordinary_t1) = self
            .tool(attempt, "ordinary_local", "original-ordinary", json!({}))
            .await?;
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let ordinary = driver
            .prepare_tool(
                &view,
                &view.tools[&tool_key(&ordinary_key)],
                driver.catalog.clone(),
            )
            .await?;
        assert!(matches!(&ordinary.source, DispatchSource::Ordinary));
        let ordinary_released = Arc::new(AtomicBool::new(false));
        self.begin(
            ordinary.tool.effect,
            ordinary_t1,
            ordinary_key,
            ordinary.source,
            self.ordinary.as_ref().unwrap().clone(),
            ordinary_released.clone(),
        )?;
        let wait_input = json!({"cell_id":cell.to_string(),"yield_time_ms":0});
        let (wait_key, wait_t1) = self
            .tool(attempt, "wait", "original-wait", wait_input.clone())
            .await?;
        assert_ne!(wait_key, exec_key);
        let driver = self.driver.as_ref().unwrap();
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let context = driver.context(&view, &wait_key)?;
        let (wait, source) = self
            .cells
            .as_ref()
            .unwrap()
            .prepare_wait_read_failure(
                context,
                &wait_input,
                driver.catalog.clone(),
                CancellationToken::new(),
            )
            .await?;
        let wait_released = Arc::new(AtomicBool::new(false));
        self.begin(
            wait,
            wait_t1,
            wait_key.clone(),
            source,
            driver.original_effects.clone(),
            wait_released.clone(),
        )?;
        let Err(error) = self.complete().await else {
            return Err("the original wait read must fail once".into());
        };
        assert!(
            matches!(error.downcast_ref::<RunError>(),
            Some(RunError::Tool(ToolError::OutcomeUnknown(message))) if message.contains("native-wait-original-read-once")),
            "{error}"
        );
        let driver = self.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        let before = driver.state.frontier(run).await?;
        assert!(
            before.tools[&tool_key(&wait_key)].local_returned.is_none(),
            "no T2 before source ACK"
        );
        assert!(!wait_released.load(Ordering::SeqCst));
        let blocker = BlockerId::new();
        self.append(
            vec![Fact::Blocked {
                blocker,
                reason: BlockerKind::OriginalAdmissionUnknown {
                    tool: wait_key.clone(),
                },
            }],
            vec![],
        )
        .await?;
        self.cells.as_ref().unwrap().coordinator.shutdown().await?;
        let driver = self.driver.as_ref().unwrap();
        driver.workers.close();
        driver.workers.wait().await;
        let proof = self
            .cells
            .as_ref()
            .unwrap()
            .original_cleanup_confirmed()
            .await?;
        assert!(
            proof,
            "original VM/publications/readers must actually close"
        );
        assert!(!self.ordinary.as_ref().unwrap().settle_all(proof).await?);
        assert!(
            !ordinary_released.load(Ordering::SeqCst),
            "Cell proof cannot release an unfinished Ordinary callback"
        );
        self.gate
            .take()
            .unwrap()
            .send(())
            .map_err(|_| "ordinary callback receiver ended")?;
        self.complete().await?;
        assert!(ordinary_released.load(Ordering::SeqCst));
        let owner = self.captured.lock().unwrap().clone().unwrap();
        owner.close().await?;
        assert!(owner.stop.is_cancelled());
        let driver = self.driver.as_ref().unwrap();
        assert!(
            driver.original_effects.settle_all(proof).await?,
            "different waitKey must not remain permanently retained"
        );
        assert!(driver.original_effects.is_empty());
        assert!(wait_released.load(Ordering::SeqCst));
        let final_view = driver.state.frontier(run).await?;
        let wait = &final_view.tools[&tool_key(&wait_key)];
        assert_eq!(
            wait.local_returned.as_ref().unwrap().settlement,
            ToolSettlement::Failed
        );
        assert!(wait.original.is_none());
        assert_eq!(wait.key, wait_key);
        assert!(final_view.blockers[&blocker].resolved_by.is_some());
        final_view.check_effect_admission()?;
        let facts = driver.state.history(run, 0, 1024).await?;
        let returned: Vec<_> = facts
            .iter()
            .filter(|fact| {
                matches!(&fact.fact,
            Fact::LocalToolReturned { tool, .. } if tool == &wait_key)
            })
            .collect();
        assert_eq!(returned.len(), 1);
        assert!(driver.original_effects.settle_all(proof).await?);
        assert_eq!(
            serde_json::to_value(driver.state.history(run, 0, 1024).await?)?,
            serde_json::to_value(facts)?,
            "re-observing ACK preserves the committed original fact IDs and payloads"
        );
        Ok(())
    }

    async fn finish(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut cells_confirmed = self.cells.is_none();
        if let Some(sender) = self.gate.take() {
            let _ended_receiver = sender.send(());
        }
        while !self.callbacks.is_empty() {
            if let Err(error) = self.complete().await {
                errors.push(format!("original callback: {error}"));
            }
        }
        if let Some(cells) = &self.cells {
            if let Err(error) = cells.coordinator.shutdown().await {
                errors.push(format!("original coordinator: {error}"));
            }
            if let Some(driver) = &self.driver {
                driver.workers.close();
                driver.workers.wait().await;
            }
            match cells.original_cleanup_confirmed().await {
                Ok(proof) => {
                    cells_confirmed = proof;
                    if !proof {
                        errors.push("original Cell cleanup has no ACK".into());
                    }
                    if let Some(driver) = &self.driver {
                        match driver.original_effects.settle_all(proof).await {
                            Ok(true) => {}
                            Ok(false) => errors.push("original wait still retained".into()),
                            Err(error) => errors.push(format!("original wait settlement: {error}")),
                        }
                    }
                    if let Some(ordinary) = &self.ordinary {
                        match ordinary.settle_all(proof).await {
                            Ok(true) => {}
                            Ok(false) => {
                                errors.push("original Ordinary callback still retained".into())
                            }
                            Err(error) => {
                                errors.push(format!("original Ordinary settlement: {error}"))
                            }
                        }
                    }
                }
                Err(error) => errors.push(format!("original Cell proof: {error}")),
            }
        }
        if let Some(call) = &mut self.call
            && let Err(error) = call.close().await
        {
            errors.push(format!("original create call: {error}"));
        }
        if let Some(client) = &mut self.client
            && let Err(error) = client.close().await
        {
            errors.push(format!("Host client: {error}"));
        }
        let originals_closed = self
            .driver
            .as_ref()
            .is_none_or(|driver| driver.original_effects.is_empty())
            && self
                .ordinary
                .as_ref()
                .is_none_or(effects::OriginalEffects::is_empty);
        if cells_confirmed
            && originals_closed
            && let Some(work) = &self.work_effects
        {
            match work.settle().await {
                Ok(()) => {
                    if let Some(lease) = self.lease.take() {
                        lease.finish();
                    }
                }
                Err(error) => errors.push(format!("original work scope: {error}")),
            }
        }
        if let Some(host) = &self.host
            && let Err(error) = host.shutdown().await
        {
            errors.push(format!("Host: {error}"));
        }
        self.stop_serving.cancel();
        if let Some(serving) = self.serving.take() {
            match serving.await {
                Ok(Ok(())) => {}
                result => errors.push(format!("Host listener: {result:?}")),
            }
        }
        if self.lease.is_some() {
            errors.push(
                "Root work pins retained without original settlement ACK; no forced Root shutdown"
                    .into(),
            );
        } else if let Some(store) = &self.store
            && let Err(error) = store.shutdown().await
        {
            errors.push(format!("Root store: {error}"));
        }
        match self.model_listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Ok(_) => errors.push("unexpected connection to the owned model endpoint".into()),
            Err(error) => errors.push(format!("owned model endpoint: {error}")),
        }
        errors
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn original_wait_read_failure_settles_after_owner_close_without_clearing_ordinary() {
    let mut rig = Rig::new().expect("owned directories");
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), rig.check()))
        .catch_unwind()
        .await;
    let cleanup = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), rig.finish()))
        .catch_unwind()
        .await;
    let primary = match outcome {
        Ok(Ok(Ok(()))) => None,
        Ok(Ok(Err(error))) => Some(error.to_string()),
        Ok(Err(error)) => Some(format!("original observation deadline: {error}")),
        Err(payload) => Some(panic_message(payload.as_ref())),
    };
    let cleanup = match cleanup {
        Ok(Ok(errors)) => errors,
        Ok(Err(error)) => vec![format!(
            "cleanup observation deadline, owners remain in Rig: {error}"
        )],
        Err(payload) => vec![format!(
            "cleanup panic: {}",
            panic_message(payload.as_ref())
        )],
    };
    assert!(
        primary.is_none() && cleanup.is_empty(),
        "original native wait regression: {primary:?}; cleanup companions: {cleanup:?}"
    );
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).into()
    } else {
        "non-string panic payload".into()
    }
}

mod bounded_risk {
    use super::*;
    use maka_agent_engine::ports::{CellObservation, CellPorts};
    use maka_agent_facts::{
        artifact::ToolReturn,
        cells::{
            CellEvent, CellId, CellInterruption, CellOwner, CellReply, CellReplyState, CellStatus,
            CellVmBinding,
        },
        tool_output::{AcceptedToolResult, DurableToolProjection, ReturnedToolResult, ToolOutput},
        tools::{ToolExecutor, ToolFuture},
    };

    const ORIGINAL_CELL_SOURCE: &str = "// logical bounded Cell source";

    async fn start_original_cell(
        rig: &Rig,
        attempt: ModelAttemptId,
    ) -> TestResult<(CellId, ToolKey)> {
        let (parent, _) = rig
            .tool(
                attempt,
                "exec",
                "bounded-cell-parent",
                json!({"code":ORIGINAL_CELL_SOURCE}),
            )
            .await?;
        let driver = rig.driver.as_ref().ok_or("fixture driver missing")?;
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let link = AgentStepLink {
            run: view.run,
            step: view.attempts[&attempt].step,
            attempt,
        };
        let cell = CellId::for_agent(link, &parent.call);
        let source = ContentBlob::new(ORIGINAL_CELL_SOURCE.as_bytes().to_vec());
        driver
            .state
            .append(
                driver.access.claim(),
                (&view).into(),
                vec![Change {
                    id: cell.started_fact_id(),
                    at: at(),
                    fact: Fact::Cell {
                        event: CellEvent::Started {
                            cell,
                            owner: CellOwner::Agent {
                                link,
                                call: parent.call.clone(),
                            },
                            source: source.reference().clone(),
                        },
                    },
                }],
                vec![source],
            )
            .await?;
        Ok((cell, parent))
    }

    struct NoTools;
    impl ToolExecutor for NoTools {
        fn names(&self) -> Vec<String> {
            vec![]
        }

        fn invoke(&self, name: String, _: Value, _: CancellationToken) -> ToolFuture {
            panic!("unexpected VM tool invocation: {name}");
        }
    }

    async fn prepare_cell_with_shell(
        rig: &mut Rig,
    ) -> TestResult<(CellId, ToolKey, Uuid, maka_code_runtime::PreparedCell)> {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let attempt = rig.attempt().await?;
        let (cell, parent) = start_original_cell(rig, attempt).await?;
        rig.finish_model_request(attempt, None).await?;
        let operation = Uuid::new_v4();
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let store = maka_code_runtime::CellStore::temporary().map_err(|error| error.message)?;
        let context =
            maka_code_runtime::CellContext::new(store, vec![]).map_err(|error| error.message)?;
        let vm = owner
            .code_executor
            .prepare_module(
                ORIGINAL_CELL_SOURCE.into(),
                Arc::new(NoTools),
                CancellationToken::new(),
                context,
            )
            .await?;
        let binding = vm.binding().clone();
        let descriptor = ContentBlob::json(&binding.descriptor)?;
        let input = ContentBlob::json(&json!({"command": "echo must-not-run"}))?;
        rig.append(
            vec![
                Fact::Cell {
                    event: CellEvent::VmBound {
                        cell,
                        binding: CellVmBinding {
                            runtime: binding.runtime,
                            version: binding.version,
                            descriptor: descriptor.reference().clone(),
                        },
                    },
                },
                Fact::Cell {
                    event: CellEvent::ChildPrepared {
                        cell,
                        operation,
                        name: "Shell".into(),
                        semantics: ToolSemantics::Parallel,
                        input: input.reference().clone(),
                        resources: vec![],
                    },
                },
            ],
            vec![descriptor, input],
        )
        .await?;
        Ok((cell, parent, operation, vm))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dead_cell_never_admits_its_prepared_shell() {
        let mut rig = Rig::new().unwrap();
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let (cell, parent, operation, vm) = prepare_cell_with_shell(&mut rig).await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let view = driver.state.frontier(run).await?;
            let original = &view.cells[&cell];
            let child = &original.children[&operation];
            assert!(matches!(original.status, CellStatus::Running));
            assert!(original.vm.is_some() && !child.admitted && child.rejected.is_none());

            vm.abort().await?;
            assert!(matches!(
                rig.cells
                    .as_ref()
                    .unwrap()
                    .observe_original_cell(&view, original)
                    .await?,
                CellObservation::Recorded
            ));

            let view = driver.state.frontier(run).await?;
            let CellStatus::Interrupted { report } = &view.cells[&cell].status else {
                return Err("original VM exit did not interrupt the Cell".into());
            };
            let report: CellInterruption =
                serde_json::from_slice(&driver.state.content(run, report.clone()).await?)?;
            let child = &report.children[&operation];
            assert!(
                !child.admitted && child.rejected.is_some() && child.local_result.is_none(),
                "original VM exit did not reject its unadmitted child: {child:?}"
            );
            assert!(!view.has_unsettled_recovery());
            assert!(
                view.tools[&maka_agent_state::fold::tool_key(&parent)]
                    .local_returned
                    .is_none()
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match result {
            Ok(result) => result.unwrap().unwrap(),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retained_dead_cell_retries_after_child_admission() {
        use maka_agent_facts::cells::CellReturnedResult;

        let mut rig = Rig::new().unwrap();
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let (cell, _, operation, vm) = prepare_cell_with_shell(&mut rig).await?;
            let driver = rig.driver.as_ref().unwrap();
            let cells = rig.cells.as_ref().unwrap();
            cells.retain_vm_for_test(cell);
            let run = driver.access.execution().run_id;
            let view = driver.state.frontier(run).await?;
            vm.abort().await?;

            // Leave the original batch retained without accepting a store write.
            cells.before_vm_publication_for_test(Box::pin(async {
                Err(ToolError::Persistence(
                    "test: original VM write not sent".into(),
                ))
            }));
            assert!(matches!(
                cells.observe_original_cell(&view, &view.cells[&cell]).await,
                Err(RunError::Tool(ToolError::Persistence(message)))
                    if message == "test: original VM write not sent"
            ));
            driver.workers.close();
            driver.workers.wait().await;

            // Commit admission after cleanup has sampled the prepared child,
            // but before the cleanup batch reaches the writer.
            let (sampled, after_sample) = oneshot::channel();
            let (resume, after_admission) = oneshot::channel();
            cells.before_vm_publication_for_test(Box::pin(async move {
                sampled.send(()).expect("cleanup sample observer");
                after_admission.await.expect("cleanup publication gate");
                Ok(())
            }));
            let (cleanup, admission) = tokio::join!(cells.original_cleanup_confirmed(), async {
                after_sample.await?;
                let returned = ContentBlob::json(&ToolReturn {
                    schema_version: SCHEMA_VERSION,
                    artifacts: vec![],
                    body: CellReturnedResult {
                        output: ToolOutput::Text("original Shell returned".into()),
                        projection: None,
                        is_error: false,
                    },
                })?;
                rig.append(
                    vec![
                        Fact::Cell {
                            event: CellEvent::ChildAdmitted { cell, operation },
                        },
                        Fact::Cell {
                            event: CellEvent::LocalChildReturned {
                                cell,
                                operation,
                                result: returned.reference().clone(),
                                is_error: false,
                                settlement: ToolSettlement::Returned,
                            },
                        },
                    ],
                    vec![returned],
                )
                .await?;
                resume.send(()).expect("cleanup publication observer");
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            });
            admission?;
            assert!(cleanup?, "retained VM closure must settle after the race");
            let view = driver.state.frontier(run).await?;
            let CellStatus::Interrupted { report } = &view.cells[&cell].status else {
                return Err("retained VM closure did not interrupt the Cell".into());
            };
            let report: CellInterruption =
                serde_json::from_slice(&driver.state.content(run, report.clone()).await?)?;
            let child = &report.children[&operation];
            assert!(child.admitted && child.rejected.is_none() && child.local_result.is_some());
            assert!(!view.has_unsettled_recovery());
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await;
        match result {
            Ok(result) => result.unwrap().unwrap(),
            Err(panic) => std::panic::resume_unwind(panic),
        }
        let cleanup = cleanup.expect("retained VM fixture cleanup timed out");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finished_run_with_undelivered_cell_notification_can_be_forked() -> TestResult<()> {
        use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
        use maka_agent_facts::{
            cells::{CellVmBinding, SessionPublication},
            session::ForkPosition,
        };

        let mut rig = Rig::new()?;
        let outcome = AssertUnwindSafe(async {
            let session = rig.start().await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
            )
            .await?;
            let (_, attempt, _) = rig.record_model_request(Preparation::Initial).await?;
            let cell = running_cell_with_returned_parent(&rig, attempt).await?;
            rig.finish_model_request(attempt, None).await?;
            let result = ContentBlob::json(&ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts: vec![],
                body: ReturnedToolResult {
                    output: ToolOutput::Text("finished".into()),
                    projection: DurableToolProjection::Text {
                        text: "finished".into(),
                    },
                    is_error: false,
                    loaded_tools: Default::default(),
                    display_budget_chars: None,
                },
            })?;
            let completed =
                ContentBlob::json(&maka_agent_facts::cells::CellObservation::Completed {
                    cell_id: cell,
                    content: vec![],
                    result: json!("finished"),
                })?;
            let operation = Uuid::new_v4();
            rig.append(
                vec![
                    Fact::Cell {
                        event: CellEvent::VmBound {
                            cell,
                            binding: CellVmBinding {
                                runtime: "fixture".into(),
                                version: 1,
                                descriptor: completed.reference().clone(),
                            },
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation,
                            name: "finish".into(),
                            semantics: ToolSemantics::FinishTurn,
                            input: result.reference().clone(),
                            resources: vec![],
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::ChildAdmitted { cell, operation },
                    },
                    Fact::Cell {
                        event: CellEvent::LocalChildReturned {
                            cell,
                            operation,
                            result: result.reference().clone(),
                            is_error: false,
                            settlement: ToolSettlement::Returned,
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::Completed {
                            cell,
                            result: completed.reference().clone(),
                            publication: SessionPublication {
                                values: Default::default(),
                                loaded_tools: None,
                            },
                        },
                    },
                ],
                vec![result, completed],
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let engine = Engine::new(driver.state.clone());
            assert!(matches!(
                engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?,
                DriverExit::Terminal {
                    terminal: Terminal::Completed,
                    ..
                }
            ));
            driver.state.rebuild(run).await?;
            let view = driver.state.frontier(run).await?;
            assert!(!view.cells[&cell].notifications.is_empty());
            driver
                .state
                .session_history(view.spec.owner, session)
                .fork_cut(ForkPosition::End)
                .await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_tool_results_stay_together_when_a_cell_callback_returns_late()
    -> TestResult<()> {
        use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
        use maka_agent_facts::{
            cells::{CellObservation, CellReturnedResult, CellVmBinding, SessionPublication},
            tool_output::CellFinalEvidence,
        };

        let mut rig = Rig::new()?;
        let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
        let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
        let server = model_recovery::serve(listener, Default::default(), Some(requests)).await?;
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
            )
            .await?;
            let (_, attempt, _) = rig.record_model_request(Preparation::Initial).await?;
            let (cell, first) = start_original_cell(&rig, attempt).await?;
            let (second, _) = rig
                .tool(attempt, "exec", "second-exec", json!({"code":"second"}))
                .await?;
            rig.append(
                vec![
                    Fact::ModelClosed {
                        attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: json!({"finishReason": maka_agent_facts::model::ModelFinishReason::ToolCalls}),
                    },
                    Fact::ModelCleanupObserved {
                        attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![],
            )
            .await?;

            let completed = ContentBlob::json(&CellObservation::Completed {
                cell_id: cell,
                content: vec![],
                result: json!("first result"),
            })?;
            let recovered = ContentBlob::json(&AcceptedToolResult::RecoveredCell {
                cell,
                evidence: CellFinalEvidence::Completed {
                    result: completed.reference().clone(),
                },
            })?;
            let returned = |text: &str| {
                ContentBlob::json(&ToolReturn {
                    schema_version: SCHEMA_VERSION,
                    artifacts: vec![],
                    body: ReturnedToolResult {
                        output: ToolOutput::Text(text.into()),
                        projection: DurableToolProjection::Text { text: text.into() },
                        is_error: false,
                        loaded_tools: Default::default(),
                        display_budget_chars: None,
                    },
                })
            };
            let late = returned("internal callback copy")?;
            let normal = returned("second result")?;
            let child = Uuid::new_v4();
            let child_body = "Oversized original child result. ".repeat(350_000);
            let child_input = ContentBlob::json(&json!({"query":"fixture"}))?;
            let child_result = ContentBlob::json(&ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts: vec![],
                body: CellReturnedResult {
                    output: ToolOutput::Text(child_body.clone()),
                    projection: None,
                    is_error: false,
                },
            })?;
            rig.append(
                vec![
                    Fact::Cell {
                        event: CellEvent::VmBound {
                            cell,
                            binding: CellVmBinding {
                                runtime: "fixture".into(),
                                version: 1,
                                descriptor: completed.reference().clone(),
                            },
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::ChildPrepared {
                            cell,
                            operation: child,
                            name: "Recall".into(),
                            semantics: ToolSemantics::Parallel,
                            input: child_input.reference().clone(),
                            resources: vec![],
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::ChildAdmitted { cell, operation: child },
                    },
                    Fact::Cell {
                        event: CellEvent::LocalChildReturned {
                            cell,
                            operation: child,
                            result: child_result.reference().clone(),
                            is_error: false,
                            settlement: ToolSettlement::Returned,
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::Completed {
                            cell,
                            result: completed.reference().clone(),
                            publication: SessionPublication {
                                values: Default::default(),
                                loaded_tools: None,
                            },
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::ResultAccepted { cell },
                    },
                    Fact::ToolResultAccepted {
                        tool: first.clone(),
                        result: recovered.reference().clone(),
                        outcome: AcceptedResult::CellRecovered { cell },
                    },
                    Fact::LocalToolReturned {
                        tool: first,
                        result: late.reference().clone(),
                        settlement: ToolSettlement::Returned,
                        is_error: false,
                        cell_observation: None,
                    },
                    Fact::LocalToolReturned {
                        tool: second,
                        result: normal.reference().clone(),
                        settlement: ToolSettlement::Returned,
                        is_error: false,
                        cell_observation: None,
                    },
                ],
                vec![completed, recovered, late, normal, child_input, child_result],
            )
            .await?;

            let driver = rig.driver.as_ref().unwrap();
            let engine = Engine::new(driver.state.clone());
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                match engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?
                {
                    DriverExit::Terminal {
                        terminal: Terminal::Completed,
                        ..
                    } => break,
                    DriverExit::Waiting { .. } => changes.changed().await?,
                    other => {
                        let history = driver
                            .state
                            .history(driver.access.execution().run_id, 0, 128)
                            .await?;
                        let failure = history.iter().rev().find_map(|fact| match &fact.fact {
                            Fact::RunTerminated { diagnostic, .. }
                            | Fact::ModelClosed { diagnostic, .. } => diagnostic.as_deref(),
                            Fact::ModelInterrupted { diagnostic, .. } => Some(diagnostic.as_str()),
                            _ => None,
                        });
                        return Err(format!(
                            "unexpected run outcome: {other:?}; {failure:?}; requests: {}",
                            received.len()
                        )
                        .into());
                    }
                }
            }
            let wire = received.try_recv()?;
            let messages = wire["messages"]
                .as_array()
                .ok_or("missing Chat Completions messages")?;
            let index = messages
                .iter()
                .position(|message| message["tool_calls"].is_array())
                .ok_or("missing tool calls")?;
            let calls: Vec<_> = messages[index]["tool_calls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|call| call["id"].as_str().unwrap())
                .collect();
            assert_eq!(calls, ["bounded-cell-parent", "second-exec"]);
            let results: Vec<_> = messages[index + 1..]
                .iter()
                .map(|message| {
                    (
                        message["role"].as_str().unwrap(),
                        message["tool_call_id"].as_str(),
                    )
                })
                .collect();
            assert_eq!(
                results,
                [
                    ("tool", Some("bounded-cell-parent")),
                    ("tool", Some("second-exec"))
                ]
            );
            let first_result: Vec<Value> = serde_json::from_str(
                messages[index + 1]["content"]
                    .as_str()
                    .ok_or("missing first tool result text")?,
            )?;
            let original = first_result
                .iter()
                .filter_map(|part| part["text"].as_str())
                .find_map(|text| text.split_once(": SessionRead("))
                .and_then(|(_, request)| request.strip_suffix(')'))
                .ok_or("missing original child result position")?;
            let read_input: Value = serde_json::from_str(original)?;
            let page = model_recovery::call(
                rig.client.as_ref().unwrap(), "agent", "sessionRead", read_input,
            ).await?;
            assert!(page["transcript"]["items"].as_array().unwrap().iter().any(|row| {
                row["text"].as_str().is_some_and(|text| text.contains("Oversized original child result."))
                    && row["totalBytes"].as_u64() == Some(child_body.len() as u64)
            }));
            let wire = wire.to_string();
            assert!(!wire.contains("Oversized original child result."));
            assert_eq!(wire.matches("first result").count(), 1);
            assert_eq!(wire.matches("second result").count(), 1);
            assert!(!wire.contains("internal callback copy"));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn compaction_reuses_background_summary_with_later_tool_result() {
        check_background_summary_reuse(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn explicit_compaction_reuses_background_summary_below_threshold() {
        check_background_summary_reuse(true).await;
    }

    async fn check_background_summary_reuse(explicit: bool) {
        use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
        use maka_agent_facts::{
            cells::{CellObservation, CellVmBinding, SessionPublication},
            context::{CompactedContext, RequestContextEvidence},
            tool_output::CellFinalEvidence,
        };
        use std::sync::atomic::AtomicUsize;

        let mut rig = Rig::new().unwrap();
        let window = if explicit { 100_000 } else { 5_000 };
        rig.model_overrides = json!({"llama3.2":{"contextWindow":window}});
        let posts = Arc::new(AtomicUsize::new(0));
        let listener =
            tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
        let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
        let server = model_recovery::serve(listener, posts.clone(), Some(requests))
            .await
            .unwrap();
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let (_, main, _) = rig.record_model_request(Preparation::Initial).await?;
            let (cell, parent) = start_original_cell(&rig, main).await?;
            rig.finish_model_request(main, None).await?;
            let completed = ContentBlob::json(&CellObservation::Completed {
                cell_id: cell,
                content: vec![],
                result: json!("completed before the cut"),
            })?;
            let accepted = ContentBlob::json(&AcceptedToolResult::RecoveredCell {
                cell,
                evidence: CellFinalEvidence::Completed {
                    result: completed.reference().clone(),
                },
            })?;
            rig.append(
                vec![
                    Fact::Cell {
                        event: CellEvent::VmBound {
                            cell,
                            binding: CellVmBinding {
                                runtime: "fixture".into(),
                                version: 1,
                                descriptor: completed.reference().clone(),
                            },
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::Completed {
                            cell,
                            result: completed.reference().clone(),
                            publication: SessionPublication {
                                values: Default::default(),
                                loaded_tools: None,
                            },
                        },
                    },
                    Fact::Cell {
                        event: CellEvent::ResultAccepted { cell },
                    },
                    Fact::ToolResultAccepted {
                        tool: parent,
                        result: accepted.reference().clone(),
                        outcome: AcceptedResult::CellRecovered { cell },
                    },
                ],
                vec![completed, accepted],
            )
            .await?;

            // Capture a checkpoint before another round of model output and tools.
            let mut summary_cut = driver.state.frontier(run).await?;
            summary_cut.current_step = None;
            let mut summary = driver
                .model()?
                .prepare_step(
                    &summary_cut,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let summary_body = ContentBlob::json(&summary.request)?;
            summary.contents.push(summary_body.clone());

            let (_, later, _) = rig
                .record_model_request(Preparation::ToolContinuation { attempt: main })
                .await?;
            rig.append(
                vec![Fact::ModelObserved {
                    attempt: later,
                    index: 0,
                    part: ModelPart::Text {
                        text_kind: maka_agent_facts::model::TextKind::Text,
                        text: "x".repeat(50_000).into(),
                        provider_options: None,
                    },
                    continuation: None,
                }],
                vec![],
            )
            .await?;
            let (name, input, marker) = if explicit {
                ("CompactContext", json!({}), r#"{"status":"requested"}"#)
            } else {
                (
                    "exec",
                    json!({"code":"later"}),
                    "Tool result belongs after the checkpoint.",
                )
            };
            let (tool, _) = rig.tool(later, name, "later-call", input).await?;
            rig.finish_model_request(later, None).await?;
            let returned = ContentBlob::json(&ToolReturn {
                schema_version: SCHEMA_VERSION,
                artifacts: vec![],
                body: ReturnedToolResult {
                    output: ToolOutput::Text(marker.into()),
                    projection: DurableToolProjection::Text {
                        text: marker.into(),
                    },
                    is_error: false,
                    loaded_tools: Default::default(),
                    display_budget_chars: None,
                },
            })?;
            let accepted = ContentBlob::json(&AcceptedToolResult::Local {
                result: returned.reference().clone(),
            })?;
            rig.append(
                vec![
                    Fact::LocalToolReturned {
                        tool: tool.clone(),
                        settlement: ToolSettlement::Returned,
                        result: returned.reference().clone(),
                        is_error: false,
                        cell_observation: None,
                    },
                    Fact::ToolResultAccepted {
                        tool,
                        result: accepted.reference().clone(),
                        outcome: AcceptedResult::Succeeded,
                    },
                ],
                vec![returned, accepted],
            )
            .await?;

            let view = driver.state.frontier(run).await?;
            let mut pending = driver
                .model()?
                .prepare_step(
                    &view,
                    Preparation::ToolContinuation { attempt: later },
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let pending_body = ContentBlob::json(&pending.request)?;
            pending.contents.push(pending_body.clone());
            pending.contents.extend(summary.contents);
            let background = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: pending.request.step,
                        request: pending_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ProactiveSummaryPrepared {
                        step: summary.request.step,
                        request: summary_body.reference().clone(),
                        attempt: background,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: background,
                        upstream: json!({"fixture":"precomputed"}),
                    },
                ],
                pending.contents,
            )
            .await?;
            let provenance: RequestContextEvidence = serde_json::from_slice(
                &driver
                    .state
                    .content(run, pending.request.provenance)
                    .await?,
            )?;
            let threshold = provenance
                .model_context
                .as_ref()
                .unwrap()
                .declared_window
                .unwrap();
            assert_eq!(provenance.compaction_request.is_some(), explicit);
            assert_eq!(provenance.estimated_input_tokens < threshold, explicit);
            let summary_text = "Already prepared in the background.";
            rig.finish_model_request(background, Some(summary_text))
                .await?;

            let engine = Engine::new(driver.state.clone());
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                match engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?
                {
                    DriverExit::Waiting { .. } => changes.changed().await?,
                    DriverExit::Terminal {
                        terminal: Terminal::Completed,
                        ..
                    } => break,
                    other => {
                        let history = driver.state.history(run, 0, 128).await?;
                        let failure = history.iter().rev().find_map(|fact| match &fact.fact {
                            Fact::RunTerminated { diagnostic, .. }
                            | Fact::ModelClosed { diagnostic, .. } => diagnostic.as_deref(),
                            Fact::ModelInterrupted { diagnostic, .. } => Some(diagnostic.as_str()),
                            _ => None,
                        });
                        return Err(format!(
                            "compacted Run did not complete: {other:?}; {failure:?}"
                        )
                        .into());
                    }
                }
            }
            assert_eq!(posts.load(Ordering::SeqCst), 1);
            let wire = received.try_recv()?;
            let messages = wire["messages"]
                .as_array()
                .ok_or("missing provider messages")?;
            let summary_position = messages
                .iter()
                .position(|message| message.to_string().contains(summary_text))
                .ok_or("background summary missing")?;
            let late_position = messages
                .iter()
                .position(|message| {
                    message["role"] == "tool"
                        && message["content"]
                            .as_str()
                            .is_some_and(|text| text.contains(marker))
                })
                .ok_or("late tool result missing")?;
            assert!(summary_position < late_position);

            let history = driver.state.history(run, 0, 128).await?;
            let [index]: [usize; 1] = history
                .iter()
                .enumerate()
                .filter_map(|(index, fact)| {
                    matches!(fact.fact, Fact::ContextCompacted { .. }).then_some(index)
                })
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|indices: Vec<usize>| {
                    format!("unexpected checkpoint count: {indices:?}")
                })?;
            let Fact::ContextCompacted { baseline } = &history[index].fact else {
                unreachable!()
            };
            let checkpoint: CompactedContext =
                serde_json::from_slice(&driver.state.content(run, baseline.clone()).await?)?;
            assert_eq!(checkpoint.checkpoint.summary_step_id, summary.request.step);
            let Fact::StepPrepared { step, .. } = history[index + 1].fact else {
                return Err("compaction was not followed by prepared Main".into());
            };
            let main = driver.state.request(run, step).await?;
            let provenance: RequestContextEvidence =
                serde_json::from_slice(&driver.state.content(run, main.provenance).await?)?;
            assert_eq!(
                provenance.previous_checkpoint_id,
                Some(history[index].id.to_string())
            );
            driver.state.rebuild(run).await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match result {
            Ok(result) => result.expect("compaction replay timed out").unwrap(),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    pub(super) async fn running_cell_with_returned_parent(
        rig: &Rig,
        attempt: ModelAttemptId,
    ) -> TestResult<CellId> {
        let (cell, parent) = start_original_cell(rig, attempt).await?;
        let returned = ContentBlob::json(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: ReturnedToolResult {
                output: ToolOutput::Cell(Box::new(CellReply {
                    cell,
                    state: CellReplyState::Running,
                    observation: json!({"kind":"running"}),
                })),
                projection: DurableToolProjection::Json {
                    value: json!({"kind":"running"}),
                },
                is_error: false,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            },
        })?;
        let accepted = ContentBlob::json(&AcceptedToolResult::Local {
            result: returned.reference().clone(),
        })?;
        rig.append(
            vec![
                Fact::LocalToolReturned {
                    tool: parent.clone(),
                    settlement: ToolSettlement::Returned,
                    result: returned.reference().clone(),
                    is_error: false,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool: parent,
                    result: accepted.reference().clone(),
                    outcome: AcceptedResult::Succeeded,
                },
            ],
            vec![returned, accepted],
        )
        .await?;
        Ok(cell)
    }

    async fn cancel_unobservable_cell(
        rig: &Rig,
        cell: CellId,
    ) -> TestResult<(BlockerId, RiskDecision)> {
        let blocker = BlockerId::new();
        let decision = RiskDecision::CancelBlockedRun {
            diagnostic: "explicit bounded Cell cancellation".into(),
        };
        rig.append(
            vec![
                Fact::Cell {
                    event: CellEvent::VmCleanupUnconfirmed {
                        cell,
                        binding: None,
                        diagnostic: "logical original VM remains unconfirmed".into(),
                    },
                },
                Fact::Blocked {
                    blocker,
                    reason: BlockerKind::CodeCellRecoveryUnavailable {
                        cell: cell.to_string(),
                    },
                },
                Fact::RiskAdjudicated {
                    blocker,
                    decision: decision.clone(),
                    scope: RiskActionScope::RunCancellation,
                },
            ],
            vec![],
        )
        .await?;
        Ok((blocker, decision))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn original_cell_can_recover_after_authority_and_vm_loss() {
        use maka_agent_facts::cells::CellInterruption;

        let mut rig = Rig::new().expect("owned Cell recovery fixture");
        let result = AssertUnwindSafe(async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;
            let (cell, parent) = start_original_cell(&rig, attempt).await?;
            let blocker = BlockerId::new();
            rig.append(
                vec![
                    Fact::Blocked {
                        blocker,
                        reason: BlockerKind::CodeCellRecoveryUnavailable { cell: cell.to_string() },
                    },
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::OriginalAdmissionUnknown { tool: parent.clone() },
                    },
                ],
                vec![],
            )
            .await?;
            let driver = rig.driver.as_ref().ok_or("original driver missing")?;
            let run = driver.access.execution().run_id;
            let engine = maka_agent_engine::Engine::new(driver.state.clone());
            let claim = driver.access.claim();
            let first = engine
                .current_authority_unavailable(
                    claim.clone(),
                    AuthorityStage::WorkspaceScope,
                    "access temporarily unavailable".into(),
                    at(),
                )
                .await?;
            assert!(matches!(
                first,
                maka_agent_engine::DriverExit::Blocked { .. }
            ));
            let report = ContentBlob::json(&CellInterruption {
                cell,
                diagnostic: "the original VM ended".into(),
                children: Default::default(),
                prior_output: None,
            })?;
            rig.append(
                vec![
                    Fact::Cell {
                        event: CellEvent::Interrupted { cell, report: report.reference().clone() },
                    },
                    Fact::ModelCleanupObserved { attempt, cleanup: OperationCleanup::Confirmed },
                ],
                vec![report],
            )
            .await?;
            let observed = driver.state.frontier(run).await?;
            let original = &observed.tools[&tool_key(&parent)];
            assert!(original.local_returned.is_none() && original.accepted.is_none());
            assert!(!observed.has_unsettled_recovery(), "the missing parent return hid its original settled Cell");

            engine
                .current_authority_unavailable(
                    claim.clone(),
                    AuthorityStage::WorkspaceScope,
                    "access still unavailable".into(),
                    at(),
                )
                .await?;
            let recovered = driver.state.frontier(run).await?;
            assert!(recovered.terminal.is_none() && recovered.recovery_failure().is_none());
            assert!(recovered.waiting_for_authority());
            let history = driver.state.history(run, 0, 64).await?;
            assert!(history.iter().any(|fact| matches!(&fact.fact,
                Fact::ToolResultAccepted { tool, outcome: AcceptedResult::CellRecovered { cell: original }, .. }
                    if tool == &parent && *original == cell
            )));
            assert!(matches!(
                recovered.cells[&cell].status,
                CellStatus::Interrupted { .. }
            ));
            assert!(!recovered.cells[&cell].blocks_session_retirement(Some(&Terminal::Failed)));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(result, Ok(Ok(()))),
            "Cell recovery failed: {result:?}"
        );
        assert!(cleanup.is_empty(), "original Cell cleanup: {cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retired_cell_cancellation_decision_does_not_reblock_or_confirm_physical_cleanup() {
        let mut rig = Rig::new().expect("owned bounded Cell fixture");
        let mut stage = "setup";
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;
            stage = "cell";
            let cell = running_cell_with_returned_parent(&rig, attempt).await?;
            let (risk, _) = cancel_unobservable_cell(&rig, cell).await?;
            let driver = rig.driver.as_ref().ok_or("bounded Cell driver missing")?;
            let run = driver.access.execution().run_id;
            stage = "bounded_cut";
            let bounded = driver.state.frontier(run).await?;
            assert!(
                bounded.cancelled_by_risk && !bounded.blockers.contains_key(&risk),
                "Cell-only cancellation must survive retirement of its decision row"
            );
            assert!(
                bounded.tools.is_empty(),
                "settled parent leaked into the bounded frontier"
            );
            let original = bounded.cells[&cell].clone();
            assert!(
                matches!(original.status, CellStatus::Running)
                    && original.vm_uncertainty.is_some()
                    && !original.physical_cleanup_confirmed()
            );
            stage = "canonical_drain";
            let exit = maka_agent_engine::Engine::new(driver.state.clone())
                .current_authority_unavailable(
                    driver.access.claim().clone(),
                    AuthorityStage::WorkspaceScope,
                    "bounded cancellation has no current VM ports".into(),
                    at(),
                )
                .await?;
            assert!(
                matches!(
                    exit,
                    maka_agent_engine::DriverExit::Terminal {
                        terminal: Terminal::Cancelled,
                        ..
                    }
                ),
                "retired cancellation decision re-entered Cell observation or blocking"
            );
            let final_view = driver.state.frontier(run).await?;
            assert!(
                final_view.cells[&cell] == original
                    && !final_view.cells[&cell].physical_cleanup_confirmed(),
                "logical cancellation changed original physical Cell evidence"
            );
            assert!(!final_view.blockers.contains_key(&risk));
            assert!(
                final_view.attempts[&attempt].cleanup != OperationCleanup::Confirmed,
                "logical control fabricated the model cleanup ACK"
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(&result, Ok(Ok(Ok(())))),
            "bounded Cell cancellation failed at static stage {stage}: {result:?}"
        );
        assert!(
            cleanup.is_empty(),
            "owned bounded Cell fixture did not settle"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn legacy_cancellation_keeps_unrelated_pending_tool_unsettled() {
        let mut rig = Rig::new().expect("owned bounded risk-tool fixture");
        let mut stage = "setup";
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;
            stage = "cell_and_unrelated_tool";
            let cell = running_cell_with_returned_parent(&rig, attempt).await?;
            let (unrelated, _) = rig.tool(attempt, "ordinary_local", "unrelated-pending-tool", json!({})).await?;
            let (risk, decision) = cancel_unobservable_cell(&rig, cell).await?;
            let driver = rig.driver.as_ref().ok_or("bounded risk-tool driver missing")?;
            let run = driver.access.execution().run_id;
            stage = "bounded_cut";
            let bounded = driver.state.frontier(run).await?;
            let kept = bounded.blockers.get(&risk).ok_or("whole-run decision was retired with an unrelated pending tool")?;
            assert!(matches!(&kept.reason, BlockerKind::CodeCellRecoveryUnavailable { cell: id } if id == &cell.to_string()));
            let scoped = kept.decision.as_ref().ok_or("original risk decision missing")?;
            assert!(scoped.decision == decision && matches!(scoped.scope, RiskActionScope::RunCancellation));
            let original_tool = bounded.tools[&tool_key(&unrelated)].clone();
            assert!(original_tool.admitted && original_tool.accepted.is_none()
                && original_tool.original.is_none() && original_tool.local_returned.is_none());
            let original_cell = bounded.cells[&cell].clone();
            stage = "actual_acceptance_and_drain";
            let exit = maka_agent_engine::Engine::new(driver.state.clone()).current_authority_unavailable(
                driver.access.claim().clone(), AuthorityStage::WorkspaceScope,
                "bounded risk-tool cancellation has no current execution ports".into(), at(),
            ).await?;
            assert!(matches!(exit, maka_agent_engine::DriverExit::Terminal { terminal: Terminal::Cancelled, .. }));
            let final_view = driver.state.frontier(run).await?;
            let tool = &final_view.tools[&tool_key(&unrelated)];
            assert!(tool.accepted.is_none() && tool.original.is_none()
                && tool.local_returned.is_none() && tool.prohibited_before_host.is_none(),
                "settling the legacy cancellation fabricated a receipt or a tool result");
            assert!(final_view.cells[&cell] == original_cell && !final_view.cells[&cell].physical_cleanup_confirmed());
            assert!(final_view.attempts[&attempt].cleanup != OperationCleanup::Confirmed);
            assert!(final_view.blockers[&risk] == *kept, "pending original obligation lost its whole-run decision");
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })).catch_unwind().await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(&result, Ok(Ok(Ok(())))),
            "bounded risk-tool cancellation failed at static stage {stage}: {result:?}"
        );
        assert!(
            cleanup.is_empty(),
            "owned bounded risk-tool fixture did not settle"
        );
    }
}

mod source_recovery {
    use super::{model_recovery::call, *};
    use crate::owner::PreparingRun;
    use maka_agent_state::ReadyCause;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_before_external_launch_settles_admitted_run() {
        use maka_agent_engine::ports::ExternalPorts;
        let mut rig = Rig::new().unwrap();
        let result: TestResult<()> = async {
            let session = rig
                .start_configured(None, |config| {
                    config["external"] = json!({"runtimes":{"codex":true}});
                })
                .await?;
            rig.assemble_backend(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
                true,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap().clone();
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let run = driver.access.execution().run_id;
            let task = ExternalTaskId::new();
            let NativeBackend::Executor(executor) = &driver.backend else {
                return Err("expected an external executor".into());
            };
            let prepared = executor
                .prepare_external(&driver.state.frontier(run).await?, task)
                .await?;
            rig.append(
                vec![
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: prepared.descriptor.reference().clone(),
                        live_workspace: prepared.live_workspace,
                    },
                    Fact::ExternalTaskAdmitted { task },
                ],
                vec![prepared.descriptor],
            )
            .await?;
            rig.append(
                vec![Fact::StopRequested {
                    diagnostic: "steering_interrupt".into(),
                    requester: StopRequester::Internal,
                }],
                vec![],
            )
            .await?;

            let engine = maka_agent_engine::Engine::new(driver.state.clone());
            engine
                .drive(
                    driver.access.claim().clone(),
                    driver.clone(),
                    CancellationToken::new(),
                )
                .await?;
            driver.access.claim().deactivate();
            driver.finish().await?;
            rig.work_effects.take().unwrap().settle().await?;
            rig.lease.take().unwrap().finish();
            // Late cleanup cannot take over until the original driver drops its physical claim.
            drop(rig.cells.take());
            drop(rig.ordinary.take());
            drop(rig.driver.take());
            drop(driver);
            owner.physical_availability_changed();

            let mut changes = owner.durable.subscribe()?;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    changes.borrow_and_update();
                    let view = owner.durable.frontier(run).await?;
                    if let Some(terminal) = view.terminal {
                        assert_eq!(terminal, Terminal::Cancelled);
                        let external = view.external.unwrap();
                        assert!(external.binding.is_none());
                        assert_eq!(external.cleanup, OperationCleanup::Confirmed);
                        return Ok::<_, Box<dyn Error + Send + Sync>>(());
                    }
                    changes.changed().await?;
                }
            })
            .await??;
            Ok(())
        }
        .await;
        let cleanup = rig.finish().await;
        assert!(result.is_ok(), "{result:?}; cleanup: {cleanup:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_after_handoff_before_external_spawn_settles_admitted_run() {
        use maka_agent_engine::ports::{DriverPorts, ExternalPorts};
        let mut rig = Rig::new().unwrap();
        let result: TestResult<()> = async {
            let session = rig
                .start_configured(None, |config| {
                    config["external"] = json!({
                        "runtimes": {"codex": true},
                        "commands": {"codex": {"executable": "maka-nonexistent-codex-test-binary"}},
                    });
                })
                .await?;
            rig.assemble_backend(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
                true,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap().clone();
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let run = driver.access.execution().run_id;
            let task = ExternalTaskId::new();
            let NativeBackend::Executor(executor) = &driver.backend else {
                return Err("expected an external executor".into());
            };
            let prepared = executor
                .prepare_external(&driver.state.frontier(run).await?, task)
                .await?;
            // Leave the task prepared (not yet admitted) so Engine::drive executes StartExternal,
            // admits the task, and hands the TaskOwner off to the launch worker.
            rig.append(
                vec![Fact::ExternalTaskPrepared {
                    task,
                    descriptor: prepared.descriptor.reference().clone(),
                    live_workspace: prepared.live_workspace,
                }],
                vec![prepared.descriptor],
            )
            .await?;

            let stop_driver = driver.clone();
            let stop_executor = executor.clone();
            let stop_state = driver.state.clone();
            let stop_claim = driver.access.claim().clone();
            let interruptor = tokio::spawn(async move {
                loop {
                    if stop_executor.prepared_private.lock().await.is_none() {
                        // Cancel right after launch custody leaves prepared_private so the
                        // worker hits its pre-launch cancellation path before spawning.
                        stop_driver.cancel_live(run);
                        let view = stop_state.frontier(run).await?;
                        stop_state
                            .append(
                                &stop_claim,
                                (&view).into(),
                                vec![Change::new(
                                    Fact::StopRequested {
                                        diagnostic: "steering_interrupt".into(),
                                        requester: StopRequester::Internal,
                                    },
                                    at(),
                                )],
                                vec![],
                            )
                            .await?;
                        return Ok::<_, Box<dyn Error + Send + Sync>>(());
                    }
                    tokio::task::yield_now().await;
                }
            });

            let engine = maka_agent_engine::Engine::new(driver.state.clone());
            engine
                .drive(
                    driver.access.claim().clone(),
                    driver.clone(),
                    CancellationToken::new(),
                )
                .await?;
            interruptor.await??;
            driver.access.claim().deactivate();
            driver.join_original_workers().await?;
            driver.finish().await?;
            rig.work_effects.take().unwrap().settle().await?;
            rig.lease.take().unwrap().finish();
            drop(rig.cells.take());
            drop(rig.ordinary.take());
            drop(rig.driver.take());
            drop(driver);
            owner.physical_availability_changed();

            let mut changes = owner.durable.subscribe()?;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    changes.borrow_and_update();
                    let view = owner.durable.frontier(run).await?;
                    if let Some(terminal) = view.terminal {
                        assert_eq!(terminal, Terminal::Cancelled);
                        let external = view.external.unwrap();
                        assert!(external.binding.is_none());
                        assert_eq!(external.cleanup, OperationCleanup::Confirmed);
                        return Ok::<_, Box<dyn Error + Send + Sync>>(());
                    }
                    changes.changed().await?;
                }
            })
            .await??;
            Ok(())
        }
        .await;
        let cleanup = rig.finish().await;
        assert!(result.is_ok(), "{result:?}; cleanup: {cleanup:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_scope_releases_root_after_late_vm_ack() {
        use maka_agent_facts::cells::{CellEvent, CellId, CellOwner};
        use maka_agent_facts::external_effects::{
            ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey,
        };
        use maka_agent_facts::tools::{ToolExecutor, ToolFuture};
        struct Gate {
            entered: StdMutex<Option<oneshot::Sender<()>>>,
            release: StdMutex<Option<oneshot::Receiver<()>>>,
        }
        impl ToolExecutor for Gate {
            fn names(&self) -> Vec<String> {
                vec!["gate".into()]
            }
            fn invoke(&self, _: String, _: Value, _: CancellationToken) -> ToolFuture {
                let entered = self.entered.lock().unwrap().take().unwrap();
                let release = self.release.lock().unwrap().take().unwrap();
                Box::pin(async move {
                    entered
                        .send(())
                        .map_err(|_| ToolError::Failed("gate observer lost".into()))?;
                    release
                        .await
                        .map_err(|error| ToolError::Failed(error.to_string()))?;
                    Ok(json!("original gate completed"))
                })
            }
        }
        let mut rig = Rig::new().unwrap();
        let (release, gate) = oneshot::channel();
        let (entered, started) = oneshot::channel();
        let mut release = Some(release);
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start_configured(None, |config| {
                config["external"] = json!({"runtimes":{"codex":true}});
            }).await?;
            rig.assemble_backend(&session, Budget { tokens: None, retries: 0, deadline: None }, false, true).await?;
            let driver = rig.driver.as_ref().unwrap().clone();
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let run = driver.access.execution().run_id;
            let task = ExternalTaskId::new();
            let key = ExternalEffectKey { task, operation: Uuid::new_v4() };
            let task_source = maka_agent_facts::executor::Binding {
                executor_id: "external".to_string().try_into()?,
                package_id: "maka.agent".into(), entry_id: "maka.agent".into(), activation: "fixture".into(),
            };
            let task_descriptor = ContentBlob::json(&maka_agent_facts::executor::TaskDescriptor {
                protocol: maka_agent_facts::executor::NATIVE_TASK_PROTOCOL.into(), source: task_source.clone(), payload: json!({}),
            })?;
            let descriptor = ContentBlob::json(&ExternalEffectDescriptor {
                schema_version: SCHEMA_VERSION, protocol: "fixture".into(), execution: driver.access.execution().clone(), key,
                origin: maka_agent_facts::tool_call::ToolOrigin::External { task, operation: key.operation, package_id: task_source.package_id, entry_id: task_source.entry_id, activation: task_source.activation },
                operation_id: format!("external:{task}:{}", key.operation), name: "exec".into(), input: json!({}),
                definition: ToolDefinition { name: "exec".into(), description: "finite VM".into(), input_schema: json!({}), provider: None, freeform: None, output_schema: None },
                catalog_digest: maka_agent_engine::digest(&json!({}))?, resources: vec![],
            })?;
            rig.append(vec![
                Fact::ExternalTaskPrepared { task, descriptor: task_descriptor.reference().clone(), live_workspace: true },
                Fact::ExternalTaskAdmitted { task },
            ], vec![task_descriptor]).await.map_err(|error| format!("task admission: {error}"))?;
            rig.append(vec![
                Fact::ExternalEffect { event: ExternalEffectEvent::Prepared { key, descriptor: descriptor.reference().clone() } },
                Fact::ExternalEffect { event: ExternalEffectEvent::Admitted { key, approval: None } },
            ], vec![descriptor]).await.map_err(|error| format!("effect admission: {error}"))?;
            let cell = CellId::for_external(run, key);
            let store = maka_code_runtime::CellStore::temporary().map_err(|error| error.message)?;
            let context = maka_code_runtime::CellContext::new(store, vec![maka_code_runtime::ToolMetadata { name: "gate".into(), description: "finite original effect".into() }]).map_err(|error| error.message)?;
            let vm = owner.code_executor.prepare_module("await tools.gate({});".into(), Arc::new(Gate { entered: StdMutex::new(Some(entered)), release: StdMutex::new(Some(gate)) }), CancellationToken::new(), context).await?;
            let binding = vm.binding().clone();
            let source = ContentBlob::json(&"await tools.gate({});")?;
            let vm_descriptor = ContentBlob::json(&binding.descriptor)?;
            let view = driver.state.frontier(run).await?;
            driver.state.append(driver.access.claim(), (&view).into(), vec![
                Change { id: cell.started_fact_id(), at: at(), fact: Fact::Cell { event: CellEvent::Started { cell, owner: CellOwner::External { run, key }, source: source.reference().clone() } } },
                Change::new(Fact::Cell { event: CellEvent::VmBound { cell, binding: maka_agent_facts::cells::CellVmBinding { runtime: binding.runtime.clone(), version: binding.version, descriptor: vm_descriptor.reference().clone() } } }, at()),
            ], vec![source, vm_descriptor]).await.map_err(|error| format!("Cell admission: {error}"))?;
            rig.cells.as_ref().unwrap().retain_vm_for_test(cell);
            let observing = tokio::spawn(vm.execute_bound());
            started.await?;
            observing.abort();
            assert!(observing.await.unwrap_err().is_cancelled());
            owner.retain_original_scope(session.clone(), rig.lease.take().unwrap(), super::super::super::driver_cleanup::OriginalScope::Driver { driver: Some(driver.clone()), cells: None, effects: rig.work_effects.take().unwrap(), state: driver.state.clone(), pending: None }).await;
            assert_eq!(owner.close().await, Err("agent_cleanup_unconfirmed".into()));
            assert!(owner.runs.state().await.retained_cleanup.contains_key(&session));
            let mut physical = owner.physical_changes();
            let (mut vm_changes, _) = owner.code_executor.physical_changes();
            release.take().unwrap().send(()).map_err(|_| "original gate lost")?;
            vm_changes.changed().await?;
            assert!(matches!(owner.code_executor.observe_binding(&binding).await, maka_code_runtime::RuntimeVmObservation::Gone(_)));
            eprintln!("original external VM joined; waiting for retained scope to release Root");
            loop {
                physical.borrow_and_update();
                if !owner.runs.state().await.retained_cleanup.contains_key(&session) { break; }
                physical.changed().await?;
            }
            let facts = owner.durable.history(run, 0, 128).await?;
            assert!(facts.iter().any(|fact| matches!(&fact.fact, Fact::Cell { event: CellEvent::Interrupted { cell: original, .. } } if *original == cell)));
            rig.store.as_ref().unwrap().shutdown().await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }).await;
        if let Some(release) = release {
            let _ = release.send(());
        }
        let cleanup = rig.finish().await;
        assert!(
            matches!(result, Ok(Ok(()))),
            "late external VM ACK: {result:?}; {cleanup:?}"
        );
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test]
    async fn shutdown_waits_for_original_model_cleanup_after_model_closed() {
        let mut rig = Rig::new().expect("owned cleanup fixture");
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;
            rig.append(vec![Fact::ModelClosed {
                attempt,
                outcome: maka_agent_facts::accounting::Outcome::Success,
                diagnostic: None,
                usage: Default::default(),
                protocol: json!({"finishReason":"stop"}),
            }], vec![]).await?;
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let driver = rig.driver.as_ref().unwrap().clone();
            let run = driver.access.execution().run_id;
            let (release, gate) = oneshot::channel::<()>();
            let state = driver.state.clone();
            let worker = driver.workers.spawn(async move {
                gate.await?;
                state.observe(run, vec![Change::new(Fact::ModelCleanupObserved {
                    attempt, cleanup: OperationCleanup::Confirmed,
                }, at())], vec![]).await?;
                Ok::<_, Box<dyn Error + Send + Sync>>(state.history(run, 0, 1024).await?)
            });
            owner.retain_original_scope(session.clone(), rig.lease.take().unwrap(),
                super::super::super::driver_cleanup::OriginalScope::Driver {
                    driver: Some(driver.clone()), cells: None, effects: rig.work_effects.take().unwrap(),
                    state: driver.state.clone(), pending: None,
                }).await;
            let close_request = owner.runs.state().await.retained_cleanup[&session][0].close_request();
            // Let the retained observer arm before asking the real Host to close.
            tokio::task::yield_now().await;
            let host = rig.host.as_ref().unwrap().clone();
            let closing = tokio::spawn(async move { host.shutdown().await });
            close_request.cancelled().await;
            tokio::task::yield_now().await;
            release.send(()).map_err(|_| "original cleanup gate lost")?;
            let facts = worker.await??;
            let closed = closing.await?;
            assert_eq!(closed, Ok(()), "Host must drain its original model worker");
            assert_eq!(facts.iter().filter(|fact| matches!(fact.fact,
                Fact::ModelCleanupObserved { attempt: id, cleanup: OperationCleanup::Confirmed } if id == attempt)).count(), 1);
            assert!(owner.runs.state().await.retained_cleanup.is_empty());
            rig.store.as_ref().unwrap().shutdown().await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }).await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(result, Ok(Ok(()))),
            "original cleanup shutdown: {result:?}; {cleanup:?}"
        );
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disconnected_host_retires_with_unconfirmed_cleanup_reported() {
        let mut rig = Rig::new().expect("owned retirement fixture");
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            let session = rig.start().await?;
            let owner = rig
                .captured
                .lock()
                .unwrap()
                .clone()
                .ok_or("Native owner missing")?;
            let current = owner.mutable_session(&session).await?;
            let scope = owner
                .current_work_scope(&session, &current.configuration)
                .await?;
            let (lease, effects) = scope.accept(CancellationToken::new());
            effects.settle().await?;
            owner
                .retain_original_preparation(session, lease, None)
                .await;
            rig.client.as_mut().unwrap().close().await?;
            let host = rig.host.as_ref().unwrap();
            let error = host
                .wait_until_idle(Duration::ZERO, Duration::ZERO)
                .await
                .unwrap_err();
            assert!(error.contains("agent_cleanup_unconfirmed"), "{error}");
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        let cleanup = tokio::time::timeout(Duration::from_secs(10), rig.finish())
            .await
            .unwrap();
        assert!(
            matches!(result, Ok(Ok(()))),
            "idle Host failed to report cleanup: {result:?}"
        );
        assert!(
            cleanup
                .iter()
                .any(|error| error.contains("agent_cleanup_unconfirmed")),
            "{cleanup:?}"
        );
    }

    #[tokio::test]
    async fn failed_close_preserves_late_original_effect_ack_without_repeating_it() {
        let mut rig = Rig::new().expect("owned late cleanup fixture");
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;
            let (key, admitted) = rig
                .tool(attempt, "ordinary_local", "late-original", json!({}))
                .await?;
            let driver = rig.driver.as_ref().unwrap().clone();
            let run = driver.access.execution().run_id;
            let view = driver.state.frontier(run).await?;
            let prepared = driver
                .prepare_tool(&view, &view.tools[&tool_key(&key)], driver.catalog.clone())
                .await?;
            let released = Arc::new(AtomicBool::new(false));
            // This callback outlives the driver workers under its original Root effect.
            let original_effect = rig.lease.as_ref().unwrap().store().fork_effect()?;
            rig.begin(
                prepared.tool.effect,
                admitted,
                key.clone(),
                prepared.source,
                driver.original_effects.clone(),
                released.clone(),
            )?;
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            owner
                .retain_original_scope(
                    session.clone(),
                    rig.lease.take().unwrap(),
                    super::super::super::driver_cleanup::OriginalScope::Driver {
                        driver: Some(driver.clone()),
                        cells: None,
                        effects: rig.work_effects.take().unwrap(),
                        state: driver.state.clone(),
                        pending: None,
                    },
                )
                .await;
            assert_eq!(owner.close().await, Err("agent_cleanup_unconfirmed".into()));
            assert!(!released.load(Ordering::SeqCst));
            assert!(
                owner
                    .runs
                    .state()
                    .await
                    .retained_cleanup
                    .contains_key(&session)
            );
            let mut physical_changes = owner.physical_changes();
            rig.gate
                .take()
                .unwrap()
                .send(())
                .map_err(|_| "original effect gate lost")?;
            rig.complete().await?;
            assert!(released.load(Ordering::SeqCst));
            original_effect.finish(Ok(()));
            assert!(driver.original_effects.settle_all(true).await?);
            loop {
                physical_changes.borrow_and_update();
                if !owner
                    .runs
                    .state()
                    .await
                    .retained_cleanup
                    .contains_key(&session)
                {
                    break;
                }
                physical_changes.changed().await?;
            }
            let facts = owner.durable.history(run, 0, 1024).await?;
            assert_eq!(
                facts
                    .iter()
                    .filter(|fact| matches!(&fact.fact,
                Fact::LocalToolReturned { tool, .. } if tool == &key))
                    .count(),
                1
            );
            assert!(driver.original_effects.settle_all(true).await?);
            assert_eq!(
                serde_json::to_value(owner.durable.history(run, 0, 1024).await?)?,
                serde_json::to_value(facts)?
            );
            rig.store.as_ref().unwrap().shutdown().await?;
            assert!(owner.runs.state().await.retained_cleanup.is_empty());
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(result, Ok(Ok(()))),
            "late original ACK: {result:?}; {cleanup:?}"
        );
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopped_run_rejects_cell_child_admission_without_poisoning_cleanup() {
        use maka_agent_facts::cells::CellEvent;

        struct StopBoundaryTool {
            entered_prepare: StdMutex<Option<oneshot::Sender<()>>>,
            release_prepare: StdMutex<Option<oneshot::Receiver<()>>>,
            effect_ran: Arc<AtomicBool>,
        }
        impl ToolPreparer for StopBoundaryTool {
            fn names(&self) -> Vec<String> {
                vec!["stop_boundary".into()]
            }
            fn prepare(
                &self,
                _name: String,
                _input: Value,
                _context: ToolCallContext,
                cancellation: CancellationToken,
            ) -> PreparationFuture {
                let entered = self.entered_prepare.lock().unwrap().take();
                let release = self
                    .release_prepare
                    .lock()
                    .unwrap()
                    .take()
                    .expect("one stop_boundary preparation");
                let effect_ran = self.effect_ran.clone();
                Box::pin(async move {
                    if let Some(entered) = entered {
                        let _ = entered.send(());
                    }
                    tokio::select! {
                        res = release => res.map_err(|e| maka_agent_facts::tool_call::ToolRejection::PreparationFailed { message: e.to_string() })?,
                        _ = cancellation.cancelled() => return Err(maka_agent_facts::tool_call::ToolRejection::PreparationFailed { message: "prepare cancelled".into() }),
                    }
                    Ok(PreparedEffect::new(move |_| {
                        let effect_ran = effect_ran.clone();
                        Box::pin(async move {
                            effect_ran.store(true, Ordering::SeqCst);
                            Ok(ToolSuccess::from(ToolOutput::Text("must not run".into())))
                        })
                    }))
                })
            }
        }

        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let effect_ran = Arc::new(AtomicBool::new(false));
        let mut rig = Rig::new().expect("owned stop-boundary cell fixture");
        rig.extra_tools.push(ToolRegistration {
            definition: ToolDefinition {
                name: "stop_boundary".into(),
                description: "Pauses during preparation so StopRequested commits before ChildAdmitted".into(),
                input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
                provider: None,
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(Arc::new(StopBoundaryTool {
                entered_prepare: StdMutex::new(Some(entered_tx)),
                release_prepare: StdMutex::new(Some(release_rx)),
                effect_ran: effect_ran.clone(),
            })),
        });

        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;

            // Launch a real exec Cell whose child pauses inside PreparedTool::prepare (after
            // check_tool and ChildPrepared have succeeded, immediately before ChildAdmitted).
            let exec_input = json!({
                "code": "await tools.stop_boundary({});",
                "yield_time_ms": 30000
            });
            let (exec_key, exec_t1) = rig
                .tool(attempt, "exec", "stop-boundary-exec", exec_input.clone())
                .await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let view = driver.state.frontier(run).await?;
            let context = driver.context(&view, &exec_key)?;
            let (exec, source) = rig
                .cells
                .as_ref()
                .unwrap()
                .prepare(
                    context,
                    "exec",
                    &exec_input,
                    driver.catalog.clone(),
                    CancellationToken::new(),
                    CancellationToken::new(),
                )
                .await?;
            let exec_released = Arc::new(AtomicBool::new(false));
            rig.begin(
                exec,
                exec_t1,
                exec_key.clone(),
                source,
                driver.original_effects.clone(),
                exec_released.clone(),
            )?;

            // Wait deterministically until ChildPrepared is committed and preparation is parked,
            // then commit StopRequested (view.stopped == true && view.terminal == None).
            entered_rx.await?;
            rig.append(
                vec![Fact::StopRequested {
                    diagnostic: "user_requested_stop".into(),
                    requester: maka_agent_facts::durable::StopRequester::User,
                }],
                vec![],
            )
            .await?;
            let stopped_view = rig.driver.as_ref().unwrap().state.frontier(run).await?;
            assert!(stopped_view.stopped && stopped_view.terminal.is_none());

            // Release preparation so NativeCellPort::commit(ChildAdmitted) hits the stopped branch.
            release_tx.send(()).map_err(|_| "prepare gate dropped")?;
            rig.complete().await?;

            assert!(
                !effect_ran.load(Ordering::SeqCst),
                "prepared child effect must not execute after StopRequested"
            );

            let driver = rig.driver.as_ref().unwrap();
            assert!(
                driver.cleanup.confirmed(),
                "ordinary stop rejection during cell child admission must not poison cleanup"
            );
            let facts = driver.state.history(run, 0, 256).await?;
            assert!(
                facts.iter().any(|entry| matches!(
                    &entry.fact,
                    Fact::Cell {
                        event: CellEvent::ChildRejected { diagnostic, .. }
                    } if diagnostic == "tool failed: Cell admission is stopped"
                )),
                "expected ChildRejected(Cell admission is stopped) in run history: {facts:?}"
            );
            assert!(
                !facts.iter().any(|entry| matches!(
                    &entry.fact,
                    Fact::Cell {
                        event: CellEvent::ChildAdmitted { .. }
                    }
                )),
                "stopped run must not commit ChildAdmitted"
            );
            assert!(
                !facts.iter().any(|entry| matches!(
                    &entry.fact,
                    Fact::Blocked {
                        reason: BlockerKind::CodeCellRecoveryUnavailable { .. },
                        ..
                    }
                )),
                "ordinary stopped child rejection must not quarantine the cell"
            );

            let after_view = driver.state.frontier(run).await?;
            let returned = after_view.tools[&tool_key(&exec_key)]
                .local_returned
                .as_ref()
                .ok_or("exec LocalToolReturned missing")?;
            assert_eq!(returned.settlement, ToolSettlement::Returned);
            let payload_bytes = driver.state.content(run, returned.result.clone()).await?;
            let payload = String::from_utf8_lossy(&payload_bytes);
            assert!(
                payload.contains("Cell admission is stopped"),
                "expected ordinary stopped-admission rejection in cell output, got: {payload}"
            );

            let cells = rig.cells.as_ref().unwrap();
            cells.coordinator.shutdown().await?;
            driver.workers.close();
            driver.workers.wait().await;
            assert!(
                cells.original_cleanup_confirmed().await?,
                "stopped cell must confirm original cleanup"
            );
            assert!(driver.original_effects.settle_all(true).await?);
            rig.work_effects.as_ref().unwrap().settle().await?;
            rig.lease.take().unwrap().finish();
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(result, Ok(Ok(()))),
            "stopped run cell child admission test failed: {result:?}; {cleanup:?}"
        );
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn owner_close_rejects_cell_child_admission_without_stop_requested() {
        use maka_agent_facts::cells::CellEvent;

        struct OwnerCloseBoundaryTool {
            entered_prepare: StdMutex<Option<oneshot::Sender<()>>>,
            release_prepare: StdMutex<Option<oneshot::Receiver<()>>>,
            effect_ran: Arc<AtomicBool>,
        }
        impl ToolPreparer for OwnerCloseBoundaryTool {
            fn names(&self) -> Vec<String> {
                vec!["owner_close_boundary".into()]
            }
            fn prepare(
                &self,
                _name: String,
                _input: Value,
                _context: ToolCallContext,
                cancellation: CancellationToken,
            ) -> PreparationFuture {
                let entered = self.entered_prepare.lock().unwrap().take();
                let release = self
                    .release_prepare
                    .lock()
                    .unwrap()
                    .take()
                    .expect("one owner_close_boundary preparation");
                let effect_ran = self.effect_ran.clone();
                Box::pin(async move {
                    if let Some(entered) = entered {
                        let _ = entered.send(());
                    }
                    tokio::select! {
                        res = release => res.map_err(|e| maka_agent_facts::tool_call::ToolRejection::PreparationFailed { message: e.to_string() })?,
                        _ = cancellation.cancelled() => return Err(maka_agent_facts::tool_call::ToolRejection::PreparationFailed { message: "prepare cancelled".into() }),
                    }
                    Ok(PreparedEffect::new(move |_| {
                        let effect_ran = effect_ran.clone();
                        Box::pin(async move {
                            effect_ran.store(true, Ordering::SeqCst);
                            Ok(ToolSuccess::from(ToolOutput::Text("must not run".into())))
                        })
                    }))
                })
            }
        }

        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let effect_ran = Arc::new(AtomicBool::new(false));
        let mut rig = Rig::new().expect("owned owner-close cell fixture");
        rig.extra_tools.push(ToolRegistration {
            definition: ToolDefinition {
                name: "owner_close_boundary".into(),
                description: "Pauses during preparation so owner.stop cancels before ChildAdmitted"
                    .into(),
                input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
                provider: None,
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(Arc::new(OwnerCloseBoundaryTool {
                entered_prepare: StdMutex::new(Some(entered_tx)),
                release_prepare: StdMutex::new(Some(release_rx)),
                effect_ran: effect_ran.clone(),
            })),
        });

        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let attempt = rig.attempt().await?;

            let exec_input = json!({
                "code": "await tools.owner_close_boundary({});",
                "yield_time_ms": 30000
            });
            let (exec_key, exec_t1) = rig
                .tool(attempt, "exec", "owner-close-exec", exec_input.clone())
                .await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let view = driver.state.frontier(run).await?;
            let context = driver.context(&view, &exec_key)?;
            let (exec, source) = rig
                .cells
                .as_ref()
                .unwrap()
                .prepare(
                    context,
                    "exec",
                    &exec_input,
                    driver.catalog.clone(),
                    CancellationToken::new(),
                    CancellationToken::new(),
                )
                .await?;
            let exec_released = Arc::new(AtomicBool::new(false));
            rig.begin(
                exec,
                exec_t1,
                exec_key.clone(),
                source,
                driver.original_effects.clone(),
                exec_released.clone(),
            )?;

            // Wait until ChildPrepared is committed, then begin owner shutdown by cancelling
            // owner.stop WITHOUT writing StopRequested or revoking the driver claim.
            entered_rx.await?;
            rig.driver.as_ref().unwrap().owner.stop.cancel();
            let view_before_admit = rig.driver.as_ref().unwrap().state.frontier(run).await?;
            assert!(
                !view_before_admit.stopped && view_before_admit.terminal.is_none(),
                "owner.stop shutdown begins before any durable StopRequested"
            );

            release_tx.send(()).map_err(|_| "prepare gate dropped")?;
            rig.complete().await?;

            assert!(
                !effect_ran.load(Ordering::SeqCst),
                "prepared child effect must not execute once owner.stop is cancelled"
            );
            let driver = rig.driver.as_ref().unwrap();
            let facts = driver.state.history(run, 0, 256).await?;
            assert!(
                !facts.iter().any(|entry| matches!(
                    &entry.fact,
                    Fact::Cell {
                        event: CellEvent::ChildAdmitted { .. }
                    }
                )),
                "owner.stop shutdown must prevent fresh ChildAdmitted commits: {facts:?}"
            );
            assert!(
                !facts.iter().any(|entry| matches!(
                    &entry.fact,
                    Fact::Cell {
                        event: CellEvent::ChildRejected {
                            reason: maka_agent_facts::tool_call::RejectionKind::PolicyDenied,
                            ..
                        }
                    }
                )),
                "owner shutdown must never record permanent PolicyDenied: {facts:?}"
            );
            assert!(
                facts.iter().any(|entry| matches!(
                    &entry.fact,
                    Fact::Cell {
                        event: CellEvent::ChildRejected {
                            reason: maka_agent_facts::tool_call::RejectionKind::Cancelled,
                            diagnostic,
                            ..
                        }
                    } if diagnostic.contains("agent_run_owner_closed")
                )),
                "expected Cancelled rejection proving non-execution on owner shutdown: {facts:?}"
            );

            let cells = rig.cells.as_ref().unwrap();
            cells.coordinator.shutdown().await?;
            driver.workers.close();
            driver.workers.wait().await;
            assert!(
                cells.original_cleanup_confirmed().await?,
                "owner-closed cell with Cancelled child rejection must still confirm physical cleanup"
            );
            assert!(driver.original_effects.settle_all(true).await?);
            rig.work_effects.as_ref().unwrap().settle().await?;
            rig.lease.take().unwrap().finish();
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(result, Ok(Ok(()))),
            "owner close cell child admission test failed: {result:?}; {cleanup:?}"
        );
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn source_consumed_while_authority_probe_is_busy_is_retried_after_retirement() {
        let mut rig = Rig::new().expect("owned source recovery fixture");
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let owner = rig
                .captured
                .lock()
                .unwrap()
                .clone()
                .ok_or("actual Native owner missing")?;
            let driver = rig.driver.as_ref().ok_or("original driver missing")?;
            let run = driver.access.execution().run_id;
            let claim = driver.access.claim().clone();
            rig.work_effects
                .as_ref()
                .ok_or("original work effects missing")?
                .settle()
                .await?;
            rig.lease
                .take()
                .ok_or("original work lease missing")?
                .finish();
            let current = owner.mutable_session(&session).await?;
            let directory = crate::workspace::open_workspace(
                &owner.workspace_roots,
                &current.configuration.workspace,
                &owner.managed_worktrees,
            )
            .await?;
            let workspace = owner.store.workspace(directory).await?;
            let exclusive = owner.store.fence_workspace(&workspace).await?;
            let root = owner.store.owned_root()?;
            let mut probe = root.capability_changes();
            let mut scheduler = root.capability_changes();
            probe.borrow_and_update();
            scheduler.borrow_and_update();
            let (sent, received) = oneshot::channel();
            owner.runs.state().await.preparing.insert(
                session.clone(),
                PreparingRun {
                    run,
                    cancellation: CancellationToken::new(),
                    completion: async move { received.await.expect("actual probe cleanup") }
                        .boxed()
                        .shared(),
                },
            );
            // A real exclusive workspace owner blocks the current Native work-scope probe.
            let (failure, cleanup) = owner
                .run_with_capabilities(
                    owner.durable.frontier(run).await?,
                    claim,
                    CancellationToken::new(),
                )
                .await;
            assert!(
                matches!(
                    &failure,
                    Err(RunError::Blocked(reason)) if matches!(reason.as_ref(), BlockerKind::CurrentAuthorityUnavailable { .. })
                ) || matches!(&failure, Ok(maka_agent_engine::DriverExit::Blocked { .. })),
                "actual scope exclusion did not block the capability probe"
            );
            sent.send(cleanup)
                .map_err(|_| "probe completion receiver missing")?;
            assert!(owner.runs.state().await.busy(&session));
            assert!(!probe.has_changed()?, "a failed scope probe self-nudged");
            drop(exclusive);
            scheduler.changed().await?;
            let revision = owner.durable.frontier(run).await?.revision;
            let (waits, _) = owner
                .schedule_ready_at(at(), ReadyCause::CapabilitySourceChanged)
                .await?;
            assert!(waits.is_empty(), "busy recovery should not wait for admission");
            assert!(
                owner.runs.state().await.busy(&session),
                "fixture lost the busy overlap"
            );
            assert!(
                owner.durable.frontier(run).await?.revision == revision,
                "busy recovery admitted work"
            );
            assert!(
                owner.finish_local_probe(run, &session, true, None, &probe).await,
                "scheduler-consumed source change was lost when the old probe retired"
            );
            assert!(!owner.runs.state().await.busy(&session));
            probe.borrow_and_update();
            assert!(
                !owner.finish_local_probe(run, &session, true, None, &probe).await,
                "unchanged authority failure must not reintroduce an unconditional retry"
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(&result, Ok(Ok(Ok(())))),
            "busy/source overlap regression failed: {result:?}"
        );
        assert!(
            cleanup.is_empty(),
            "owned source recovery fixture did not settle"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn assessed_stop_can_wake_for_authority_and_unrecoverable_runs_fail() {
        let mut rig = Rig::new().expect("owned Stop recovery fixture");
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            // Canonical control facts only; no model launch, physical ACK or new execution scope.
            let authority = BlockerId::new();
            let blocked_wait = WaitId::new();
            rig.append(
                vec![
                    Fact::Blocked {
                        blocker: authority,
                        reason: BlockerKind::CurrentAuthorityUnavailable {
                            stage: AuthorityStage::WorkspaceScope,
                            diagnostic: "source recovery fixture".into(),
                        },
                    },
                    Fact::WaitRegistered {
                        wait: blocked_wait,
                        reason: WaitReason::Blocker { blocker: authority },
                        due_at: None,
                    },
                    Fact::WaitRegistered {
                        wait: WaitId::new(),
                        reason: WaitReason::Child { run: RunId::new() },
                        due_at: None,
                    },
                ],
                vec![],
            )
            .await?;
            let driver = rig
                .driver
                .as_ref()
                .ok_or("original control driver missing")?;
            let run = driver.access.execution().run_id;
            let client = rig.client.as_ref().ok_or("catalog client missing")?;
            let list = call(
                client,
                "agent",
                "list",
                json!({
                    "filter": "needs_you", "position": {"kind": "start"}
                }),
            )
            .await?;
            assert_eq!(list["sessions"], json!([]));
            assert_eq!(list["needsYouCount"], 0);
            let execution = call(
                client,
                "agent",
                "execution",
                json!({
                    "sessionId": session, "runId": run
                }),
            )
            .await?;
            assert_eq!(execution["execution"]["state"]["kind"], "waiting");
            assert_eq!(
                execution["execution"]["state"]["authorityUnavailable"],
                true
            );
            let owner = driver.state.frontier(run).await?.spec.owner;
            let ordinary = driver
                .state
                .ready_runs(owner.clone(), at(), None, 64)
                .await?;
            assert!(!ordinary.iter().any(|entry| entry.run == run));
            let source = driver
                .state
                .ready_runs_with_cause(
                    owner.clone(),
                    at(),
                    None,
                    64,
                    ReadyCause::CapabilitySourceChanged,
                )
                .await?;
            assert!(
                source.iter().any(|entry| entry.run == run),
                "old Blocker/Child waits hid authority recovery"
            );
            let requested = rig
                .append(
                    vec![Fact::StopRequested {
                        diagnostic: "fixture explicit Stop".into(),
                        requester: maka_agent_facts::durable::StopRequester::Internal,
                    }],
                    vec![],
                )
                .await?;
            let request = requested.facts.last().ok_or("Stop request missing")?.id;
            rig.append(vec![Fact::StopAssessed { request }], vec![])
                .await?;
            assert!(
                !driver
                    .state
                    .ready_runs(owner.clone(), at(), None, 64)
                    .await?
                    .iter()
                    .any(|entry| entry.run == run)
            );
            assert!(
                driver
                    .state
                    .ready_runs_with_cause(
                        owner.clone(),
                        at(),
                        None,
                        64,
                        ReadyCause::CapabilitySourceChanged
                    )
                    .await?
                    .iter()
                    .any(|entry| entry.run == run),
                "StopAssessed permanently hid the authority-only Run"
            );
            let reason = BlockerKind::UnsupportedProtocol {
                protocol: "logical-control-fixture".into(),
                version: 1,
            };
            rig.append(
                vec![Fact::Blocked {
                    blocker: BlockerId::new(),
                    reason: reason.clone(),
                }],
                vec![],
            )
            .await?;
            assert!(
                driver
                    .state
                    .ready_runs_with_cause(
                        owner,
                        at(),
                        None,
                        64,
                        ReadyCause::CapabilitySourceChanged
                    )
                    .await?
                    .iter()
                    .any(|entry| entry.run == run),
                "source change did not wake the parked Run"
            );
            let exit = maka_agent_engine::Engine::new(driver.state.clone())
                .current_authority_unavailable(
                    driver.access.claim().clone(),
                    AuthorityStage::WorkspaceScope,
                    "control drain has no current execution ports".into(),
                    at(),
                )
                .await?;
            assert!(
                matches!(
                    exit,
                    maka_agent_engine::DriverExit::Terminal {
                        terminal: Terminal::Failed,
                        ..
                    }
                ),
                "unrecoverable run did not settle through the actual Engine"
            );
            assert!(
                driver.state.frontier(run).await?.attempts.is_empty(),
                "control recovery admitted business work"
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(&result, Ok(Ok(Ok(())))),
            "assessed Stop recovery regression failed: {result:?}"
        );
        assert!(
            cleanup.is_empty(),
            "owned Stop recovery fixture did not settle"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ended_unknown_external_host_tool_keeps_mcp_open_and_releases_custody() {
        use maka_agent_facts::tool_output::{ToolOutput, ToolSuccess};
        use maka_plugin_core::{
            contract::Transport,
            deployment::DeploymentRef,
            operation::{
                OperationCleanup, OperationOutcome, OperationReply, Receipt, RecoveryContract,
                RecoveryProtocol, RecoveryRef,
            },
        };

        struct ScriptedHostTool(
            StdMutex<std::collections::VecDeque<Result<ToolOutput, ToolError>>>,
        );
        impl ToolPreparer for ScriptedHostTool {
            fn names(&self) -> Vec<String> {
                vec!["cua_repl".into()]
            }
            fn prepare(
                &self,
                _name: String,
                _input: Value,
                _context: ToolCallContext,
                _cancellation: CancellationToken,
            ) -> PreparationFuture {
                let outcome = self.0.lock().unwrap().pop_front().unwrap();
                Box::pin(async move {
                    Ok(PreparedEffect::new(|_| {
                        Box::pin(async move { outcome.map(ToolSuccess::from) })
                    }))
                })
            }
        }

        let mut rig = Rig::new().expect("external host-tool fixture");
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig
                .start_configured(None, |config| {
                    config["external"] = json!({"runtimes": {"codex": true}});
                })
                .await?;
            let make_reply = |cleanup: OperationCleanup, diagnostic: &str| {
                let digest = format!("sha256-{}", "a".repeat(64));
                OperationReply {
                    reference: RecoveryRef {
                        source: DeploymentRef {
                            state_domain: "b".repeat(64),
                            deployment: Uuid::new_v4(),
                            revision: 1,
                        },
                        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
                        export: "computer".into(),
                        method: "evaluate".into(),
                        operation: Uuid::new_v4(),
                        fingerprint: digest.clone(),
                        contract: RecoveryContract {
                            name: "maka.workspace.Computer".into(),
                            version: 1,
                            transport: Transport::Remote,
                            digest,
                        },
                        recovery: RecoveryProtocol::JournalV1,
                    },
                    receipt: Receipt::Recorded {
                        outcome: OperationOutcome::Unknown {
                            diagnostic: diagnostic.into(),
                        },
                        cleanup,
                    },
                }
            };
            let diag_err = "paste did not produce an observable change; inspect the UI before trying another action";
            let diag_ok = "second paste outcome unknown";
            let diag_unconfirmed = "third action still running";
            rig.extra_tools.push(ToolRegistration {
                definition: ToolDefinition {
                    name: "cua_repl".into(),
                    description: "scripted host computer operation".into(),
                    input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
                    provider: None,
                    freeform: None,
                    output_schema: None,
                },
                nesting: ToolNesting::DirectOnly,
                semantics: ToolSemantics::Parallel,
                handler: ToolHandler::Prepared(Arc::new(ScriptedHostTool(StdMutex::new(
                    std::collections::VecDeque::from([
                        Err(ToolError::OperationUnknown {
                            message: "outcome unknown".into(),
                            observation: Box::new(make_reply(OperationCleanup::Confirmed, diag_err)),
                        }),
                        Ok(ToolOutput::Operation(Box::new(make_reply(
                            OperationCleanup::Confirmed,
                            diag_ok,
                        )))),
                        Ok(ToolOutput::Text("inspected UI".into())),
                        Err(ToolError::OperationUnknown {
                            message: "outcome unknown".into(),
                            observation: Box::new(make_reply(
                                OperationCleanup::Unconfirmed,
                                diag_unconfirmed,
                            )),
                        }),
                    ]),
                )))),
            });

            rig.assemble_backend(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
                true,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap().clone();
            let run = driver.access.execution().run_id;
            let task = ExternalTaskId::new();
            let source = maka_agent_facts::executor::Binding {
                executor_id: "external".to_string().try_into()?,
                package_id: "maka.agent".into(),
                entry_id: "maka.agent".into(),
                activation: "fixture".into(),
            };
            let task_descriptor = ContentBlob::json(&maka_agent_facts::executor::TaskDescriptor {
                protocol: maka_agent_facts::executor::NATIVE_TASK_PROTOCOL.into(),
                source: source.clone(),
                payload: json!({}),
            })?;
            rig.append(
                vec![
                    Fact::ExternalTaskPrepared {
                        task,
                        descriptor: task_descriptor.reference().clone(),
                        live_workspace: true,
                    },
                    Fact::ExternalTaskAdmitted { task },
                ],
                vec![task_descriptor],
            )
            .await?;

            let effects = driver
                .external_effects
                .get()
                .cloned()
                .ok_or("external effects missing")?;
            let tools = crate::executor::external::Tools::for_test(
                driver.catalog.clone(),
                Arc::new(effects),
                driver.access.execution().clone(),
                driver.access.custody().clone(),
                task,
                source,
            );

            // 1) Err(OperationUnknown) with Confirmed cleanup: non-fatal MCP error, releases custody.
            let (first, fatal) = tools
                .invoke("cua_repl".into(), json!({}), CancellationToken::new())
                .await;
            assert!(fatal.is_none(), "confirmed cleanup must keep MCP open: {fatal:?}");
            assert_eq!(first["isError"], true);
            let first_payload: Value =
                serde_json::from_str(first["content"][0]["text"].as_str().unwrap())?;
            assert_eq!(
                first_payload["message"],
                maka_agent_facts::tool_output::ended_unknown_message(diag_err)
            );
            assert!(driver.state.frontier(run).await?.blockers.is_empty());

            // 2) Ok(ToolOutput::Operation) with Unknown + Confirmed in the SAME turn: also non-fatal.
            let (second, fatal) = tools
                .invoke("cua_repl".into(), json!({}), CancellationToken::new())
                .await;
            assert!(fatal.is_none(), "returned unknown receipt must keep MCP open: {fatal:?}");
            assert_eq!(second["isError"], true);
            let second_payload: Value =
                serde_json::from_str(second["content"][0]["text"].as_str().unwrap())?;
            assert_eq!(
                second_payload["message"],
                maka_agent_facts::tool_output::ended_unknown_message(diag_ok)
            );

            // 3) Subsequent normal inspection tool in the SAME turn succeeds cleanly.
            let (third, fatal) = tools
                .invoke("cua_repl".into(), json!({}), CancellationToken::new())
                .await;
            assert!(fatal.is_none(), "{fatal:?}");
            assert_ne!(third["isError"], true);
            assert!(
                third["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("inspected UI"),
                "{third}"
            );
            let after_third = driver.state.frontier(run).await?;
            let effects = &after_third.external.as_ref().unwrap().effects;
            assert_eq!(effects.len(), 2);
            assert!(effects
                .values()
                .all(|effect| effect.ended_unknown() && !effect.unsettled()));

            // 4) Unconfirmed cleanup stays fatal and leaves that effect unsettled.
            let (_fourth, fatal) = tools
                .invoke("cua_repl".into(), json!({}), CancellationToken::new())
                .await;
            assert!(
                matches!(fatal, Some(maka_agent_ports::executor::Error::Unknown)),
                "unconfirmed cleanup must stay fatal: {fatal:?}"
            );
            let after_fourth = driver.state.frontier(run).await?;
            assert!(after_fourth
                .external
                .as_ref()
                .unwrap()
                .effects
                .values()
                .any(|effect| effect.unsettled()));

            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(matches!(&result, Ok(Ok(Ok(())))), "{result:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }
}

mod model_recovery {
    mod bot_tools;
    mod checkpoint_handoff;
    mod codex_switch;
    mod compaction;
    mod discovery;
    mod execution;
    mod memory;
    mod predictions;
    mod preset_acceptance;
    mod roles;
    mod work_groups;
    mod workspace_change;

    use super::*;
    use maka_process::lifetime::{ProcessIdentity, ProcessObservation};
    use std::path::{Path, PathBuf};

    const CHILD_ENV: &str = "MAKA_NATIVE_MODEL_RECOVERY_CHILD";
    #[derive(serde::Serialize, serde::Deserialize)]
    pub(super) struct Boot {
        pub(super) deployment: Uuid,
        pub(super) agent: Uuid,
        pub(super) settings: Uuid,
        pub(super) gateway: Uuid,
        #[serde(default)]
        pub(super) web: Option<Uuid>,
        pub(super) source: Value,
        pub(super) base_url: String,
        #[serde(default)]
        pub(super) replay: bool,
    }
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Frozen {
        session: String,
        run: RunId,
        attempt: ModelAttemptId,
        spec: Value,
        request: Value,
        request_bytes: Vec<u8>,
        provenance_bytes: Vec<u8>,
        upstream: Value,
        facts: Vec<Value>,
    }

    pub(super) async fn root(base: &Path, create: bool) -> TestResult<Arc<RootStore>> {
        let base = base.to_path_buf();
        let owner = tokio::task::spawn_blocking(move || {
            let namespaces = RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            };
            if create {
                std::fs::create_dir_all(base.join("workspace"))?;
                RootOwner::create(&base.join("root"), &namespaces)
            } else {
                RootOwner::open(&base.join("root"), &namespaces)
            }
        })
        .await??;
        let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        migrations.sort_by_key(|migration| migration.version);
        Ok(Arc::new(
            RootStore::open(Arc::new(owner), &migrations).await?,
        ))
    }
    pub(super) async fn bootstrap(base: &Path, base_url: String, todo: bool) -> TestResult<Boot> {
        bootstrap_with(base, base_url, |config| config["todo"] = json!(todo)).await
    }
    pub(super) async fn bootstrap_with(
        base: &Path,
        base_url: String,
        configure: impl FnOnce(&mut Value),
    ) -> TestResult<Boot> {
        bootstrap_deployment(base, base_url, false, configure).await
    }
    async fn bootstrap_deployment(
        base: &Path,
        base_url: String,
        with_web: bool,
        configure: impl FnOnce(&mut Value),
    ) -> TestResult<Boot> {
        let mut configuration = json!({
            "locale": "en",
            "permissions": {"access": "read_only", "requestPermissions": false},
            "workspaceRoots": [{"label": "model test", "path": base.join("workspace")}],
            "tools": [],
        });
        if with_web {
            configuration["tools"] = json!([{
                "input":"web","result":"json","confirmation":"preapproved",
                "name":"WebFetch","description":"Fetch a web page.",
                "target":{"kind":"import","name":"web"},"method":"fetch"
            }]);
        }
        configure(&mut configuration);
        let memory_peer = configuration
            .as_object_mut()
            .unwrap()
            .remove("memoryTestPeer")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let uses_target = |name: &str| {
            configuration["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|tool| tool["target"]["name"] == name))
        };
        let with_processes = uses_target("processes");
        let with_management = uses_target("management");

        let mut boot = Boot {
            deployment: Uuid::new_v4(),
            agent: Uuid::new_v4(),
            settings: Uuid::new_v4(),
            gateway: Uuid::new_v4(),
            web: with_web.then(Uuid::new_v4),
            source: Value::Null,
            base_url,
            replay: false,
        };
        let agent = package(
            "maka.tests.model-agent",
            maka_agent_api::native(),
            [
                (
                    "files".into(),
                    Import {
                        contract: maka_workspace_api::files::contract(),
                        cardinality: Cardinality::One,
                    },
                ),
                (
                    "web".into(),
                    Import {
                        contract: maka_web_api::contract(),
                        cardinality: Cardinality::One,
                    },
                ),
            ]
            .into_iter()
            .chain(with_processes.then(|| {
                (
                    "processes".into(),
                    Import {
                        contract: maka_workspace_api::processes::contract(),
                        cardinality: Cardinality::One,
                    },
                )
            }))
            .chain(with_management.then(|| {
                (
                    "management".into(),
                    Import {
                        contract:
                            maka_plugin_core::deployment::management::deployment_manager_contract(),
                        cardinality: Cardinality::One,
                    },
                )
            }))
            .collect(),
        )?;
        let files = package(
            "maka.tests.files",
            maka_workspace_api::files::native(),
            BTreeMap::new(),
        )?;
        let web = package("maka.tests.web", maka_web_api::native(), BTreeMap::new())?;
        let settings = package(
            "maka.tests.model-settings",
            maka_settings_native::native(),
            BTreeMap::new(),
        )?;
        let receipts = package(
            "maka.tests.memory-receipts",
            maka_host_runtime::application::operations::native(),
            BTreeMap::new(),
        )?;
        let mut client_imports = BTreeMap::from([
            (
                "receipts".into(),
                Import {
                    contract: maka_plugin_core::operation::receipt_reader_contract(),
                    cardinality: Cardinality::One,
                },
            ),
            (
                "web".into(),
                Import {
                    contract: maka_web_api::contract(),
                    cardinality: Cardinality::One,
                },
            ),
            (
                "agent".into(),
                Import {
                    contract: maka_agent_api::contract(),
                    cardinality: Cardinality::One,
                },
            ),
            (
                "settings".into(),
                Import {
                    contract: maka_settings_native::contract::contract(),
                    cardinality: Cardinality::One,
                },
            ),
        ]);
        if memory_peer {
            client_imports.insert(
                "memory_peer".into(),
                Import {
                    contract: maka_agent_api::contract(),
                    cardinality: Cardinality::One,
                },
            );
        }
        let client = package("maka.tests.model-client", gateway_native(), client_imports)?;
        let mut input = Input {
            base: None,
            ui: None,
            instances: BTreeMap::from([
                (
                    "receipts".into(),
                    node(
                        Uuid::new_v4(),
                        receipts.application_ref(),
                        json!({}),
                        BTreeMap::new(),
                    ),
                ),
                (
                    "files".into(),
                    node(
                        Uuid::new_v4(),
                        files.application_ref(),
                        json!({}),
                        BTreeMap::new(),
                    ),
                ),
                (
                    "web".into(),
                    node(
                        boot.web.unwrap_or_else(Uuid::new_v4),
                        web.application_ref(),
                        json!({"network": if with_web { "denied" } else { "allowed" }}),
                        BTreeMap::new(),
                    ),
                ),
                (
                    "agent".into(),
                    node(
                        boot.agent,
                        agent.application_ref(),
                        configuration,
                        ["files", "web"]
                            .into_iter()
                            .chain(with_processes.then_some("processes"))
                            .map(|name| (name, name))
                            .chain(with_management.then_some(("management", "Management")))
                            .map(|(name, export)| {
                                (
                                    name.into(),
                                    vec![Target::Instance {
                                        path: vec![name.into()],
                                        export: export.into(),
                                    }],
                                )
                            })
                            .collect(),
                    ),
                ),
                (
                    "settings".into(),
                    node(
                        boot.settings,
                        settings.application_ref(),
                        json!({}),
                        BTreeMap::new(),
                    ),
                ),
                (
                    "client".into(),
                    node(
                        boot.gateway,
                        client.application_ref(),
                        json!({}),
                        BTreeMap::from([
                            (
                                "receipts".into(),
                                vec![Target::Instance {
                                    path: vec!["receipts".into()],
                                    export: "Receipts".into(),
                                }],
                            ),
                            (
                                "web".into(),
                                vec![Target::Instance {
                                    path: vec!["web".into()],
                                    export: "web".into(),
                                }],
                            ),
                            (
                                "agent".into(),
                                vec![Target::Instance {
                                    path: vec!["agent".into()],
                                    export: "agent".into(),
                                }],
                            ),
                            (
                                "settings".into(),
                                vec![Target::Instance {
                                    path: vec!["settings".into()],
                                    export: "Settings".into(),
                                }],
                            ),
                        ]),
                    ),
                ),
            ]),
        };
        if memory_peer {
            let mut peer = input.instances["agent"].clone();
            peer.key = Uuid::new_v4();
            input.instances.insert("memory_peer".into(), peer);
            input.instances.get_mut("client").unwrap().bindings.insert(
                "memory_peer".into(),
                vec![Target::Instance {
                    path: vec!["memory_peer".into()],
                    export: "agent".into(),
                }],
            );
        }
        let mut packages = vec![agent, settings, client, files, web, receipts];
        if with_management {
            let manager = package(
                "maka.tests.deployment-manager",
                maka_host_runtime::application::management::native(),
                BTreeMap::new(),
            )?;
            input.instances.insert(
                "management".into(),
                node(
                    Uuid::new_v4(),
                    manager.application_ref(),
                    json!({}),
                    BTreeMap::new(),
                ),
            );
            packages.push(manager);
        }
        if with_processes {
            let processes = package(
                "maka.tests.processes",
                maka_workspace_api::processes::native(),
                BTreeMap::from([(
                    "web".into(),
                    Import {
                        contract: maka_web_api::contract(),
                        cardinality: Cardinality::One,
                    },
                )]),
            )?;
            input.instances.insert(
                "processes".into(),
                node(
                    Uuid::new_v4(),
                    processes.application_ref(),
                    // Grants may add network; each command's base sandbox still denies it.
                    json!({
                        "filesystem": {"default":"write","rules":[],"denyGlobs":[]},
                        "network":"allowed",
                        "sessionOwner":InstanceId(vec![boot.agent]),
                    }),
                    BTreeMap::from([(
                        "web".into(),
                        vec![Target::Instance {
                            path: vec!["web".into()],
                            export: "web".into(),
                        }],
                    )]),
                ),
            );
            packages.push(processes);
        }
        let store = root(base, true).await?;
        store
            .commit_application(boot.deployment, 0, input, vec![], packages)
            .await?;
        let loaded = store
            .load_application(boot.deployment)
            .await?
            .ok_or("test deployment missing")?;
        boot.source = serde_json::to_value(loaded.source())?;
        store.shutdown().await?;
        Ok(boot)
    }
    pub(super) async fn attach(rig: &mut Rig, boot: &Boot) -> TestResult<()> {
        let store = root(rig.directory.path(), false).await?;
        let loaded = store
            .load_application(boot.deployment)
            .await?
            .ok_or("original test deployment missing")?;
        assert!(
            serde_json::to_value(loaded.source())? == boot.source,
            "reopen changed original deployment or instance keys"
        );
        if let Some(web) = boot.web {
            rig.native_grants.push(NativeGrant {
                origin: InstanceId(vec![boot.agent]),
                consumer: InstanceId(vec![boot.agent]),
                provider: InstanceId(vec![web]),
                export: maka_web_api::EXPORT.into(),
                methods: ["capture".into()].into(),
                recovery: false,
            });
        }
        rig.attach_host(
            store,
            boot.deployment,
            boot.gateway,
            true,
            boot.replay
                .then_some(replay_observation as crate::model::Observation),
        )
        .await
    }
    pub(super) async fn call(
        client: &HostClient,
        endpoint: &str,
        method: &str,
        input: Value,
    ) -> TestResult<Value> {
        call_with_attachments(client, endpoint, method, input, Attachments::new()).await
    }
    async fn call_with_attachments(
        client: &HostClient,
        endpoint: &str,
        method: &str,
        input: Value,
        attachments: Attachments,
    ) -> TestResult<Value> {
        let mut call = client
            .call(endpoint, method.into(), input, attachments)
            .await?;
        call.start().await?;
        let value = match call.receive().await? {
            Reply::Prepared { .. } => {
                let Reply::Mutation { reply, cleanup } = call
                    .confirm(json!({"test":"native-model-recovery"}))
                    .await?
                else {
                    return Err("test mutation did not return its original receipt".into());
                };
                cleanup?;
                let Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                    cleanup: OperationCleanup::Confirmed,
                } = &reply.receipt
                else {
                    return Err(format!("{endpoint}.{method}: {:?}", reply.receipt).into());
                };
                value.clone()
            }
            Reply::Finished { result, cleanup } => {
                cleanup?;
                result?
            }
            reply => return Err(format!("{endpoint}.{method}: unexpected reply {reply:?}").into()),
        };
        call.close().await?;
        Ok(value)
    }
    async fn facts(state: &Store, run: RunId) -> TestResult<Vec<Value>> {
        let (mut after, mut result) = (0, vec![]);
        loop {
            let page = state.history(run, after, 64).await?;
            if page.is_empty() {
                return Ok(result);
            }
            for fact in page {
                after = fact.revision;
                result.push(serde_json::to_value(fact)?);
            }
        }
    }
    pub(super) async fn serve(
        listener: tokio::net::TcpListener,
        posts: Arc<std::sync::atomic::AtomicUsize>,
        requests: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> std::io::Result<MockAiServer> {
        MockAiBuilder::new()
            .handler_fn(move |req, _| {
                posts.fetch_add(1, Ordering::SeqCst);
                if let Some(requests) = &requests {
                    let _ = requests.send(req.raw_body.clone());
                }
                TurnPlan::new()
                    .with_response_id("native-cleanup")
                    .push_text("Native cleanup retained.")
                    .with_usage(Usage::new(100, 10))
                    .finish(FinishReason::Stop)
            })
            .start_with_listener(listener)
            .await
    }

    // This fixture supplies provider observations, not ChatGPT authentication/inventory.
    fn replay_observation(
        binding: &maka_agent_facts::execution::ModelBinding,
        model: &mut maka_agent_ports::provider::Model,
    ) -> maka_agent_facts::context::ModelRequestContext {
        use maka_agent_facts::context::{
            CodexCompatibility, CodexRequestProvenance, ModelOperation, ModelRequestContext,
        };
        model.adapter = "codex-responses".into();
        model.protocol = maka_agent_ports::model::ProviderKind::OpenaiResponses;
        model.provider_options =
            json!({"openai":{"instructions":"Follow the conversation.","store":false}});
        model
            .info
            .capabilities
            .get_or_insert_default()
            .native_compaction = Some(false);
        model.info.capabilities.as_mut().unwrap().web_search = Some(true);
        let source = binding.model == "llama3.2";
        ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "chatgpt".into(),
            codex: Some(CodexRequestProvenance {
                connection_id: binding.connection_id.clone(),
                account_id: Some(if source { "account-a" } else { "account-b" }.into()),
                compatibility: Some(CodexCompatibility {
                    comp_hash: if binding.connection_slug == "replay-different" {
                        "4000"
                    } else {
                        "3000"
                    }
                    .into(),
                    fetched_at: 1,
                }),
            }),
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: Some(108_800),
        }
    }

    fn replay_reasoning() -> Value {
        json!({"type":"reasoning","id":"rs_response-0_0","encrypted_content":"opaque-original",
            "summary":[{"type":"summary_text","text":"visible summary"}]})
    }

    #[derive(Clone, Copy, PartialEq)]
    enum FirstResponse {
        Hold,
        StartSearch,
        Reasoning,
    }

    /// Main Responses conversations use the WebSocket transport: each
    /// `response.create` text frame is one physical request.
    async fn serve_replay(
        listener: tokio::net::TcpListener,
        posts: Arc<std::sync::atomic::AtomicUsize>,
        requests: tokio::sync::mpsc::Sender<Vec<u8>>,
        first: FirstResponse,
    ) -> std::io::Result<MockAiServer> {
        MockAiBuilder::new()
            .handler_fn(move |req, _| {
                assert_eq!(req.protocol, maka_mock_ai::Protocol::OpenaiResponsesWs);
                let index = posts.fetch_add(1, Ordering::SeqCst);
                let _ = requests.try_send(req.raw_wire_bytes.to_vec());
                match (index, first) {
                    (0, FirstResponse::Hold) => TurnPlan::stall(),
                    (0, FirstResponse::StartSearch) => TurnPlan::new()
                        .push(TurnEvent::NativeTool(
                            maka_mock_ai::NativeToolEvent::WebSearchStarted {
                                id: "ws_original".into(),
                                query: String::new(),
                            },
                        ))
                        .push(TurnEvent::Stall),
                    (0, FirstResponse::Reasoning) => TurnPlan::new()
                        .with_response_id("response-0")
                        .push_reasoning_encrypted("visible summary", "opaque-original")
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::Stop),
                    (1, FirstResponse::Reasoning) => {
                        TurnPlan::http_error(HttpErrorSpec::rate_limit(None, "retry fixture"))
                    }
                    _ => TurnPlan::new()
                        .with_response_id(format!("response-{index}"))
                        .push_text("target-answer")
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::Stop),
                }
            })
            .start_with_listener(listener)
            .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn continue_run_with_web_tools_reaches_the_model() -> TestResult<()> {
        let mut rig = Rig::new()?;
        let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
        let boot = bootstrap_deployment(
            rig.directory.path(),
            format!("http://{}/v1", listener.local_addr()?),
            true,
            |_| {},
        )
        .await?;
        attach(&mut rig, &boot).await?;
        let (requests, mut received) = tokio::sync::mpsc::channel(4);
        let server = MockAiBuilder::new()
            .handler_fn(move |req, ctx| {
                let _ = requests.try_send(req.raw_body.clone());
                if ctx.global_turn == 1 {
                    TurnPlan::http_error(HttpErrorSpec::new(
                        400,
                        "invalid_request_error",
                        "Injected model failure",
                    ))
                } else {
                    TurnPlan::new()
                        .push_text("Continued")
                        .with_usage(Usage::new(100, 10))
                        .finish(FinishReason::Stop)
                }
            })
            .start_with_listener(listener)
            .await?;
        let result = tokio::time::timeout(Duration::from_secs(25), async {
            let client = rig.client.as_ref().unwrap();
            let tools = call(client, "agent", "tools", json!({})).await?;
            assert!(tools["names"].as_array().unwrap().contains(&json!("WebFetch")));
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision":catalog["revision"],
                "connection":{"slug":"continuation","name":"Continuation",
                    "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                    "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                    "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
            })).await?;
            assert_eq!(connection["kind"], "committed");
            let connection_id = &connection["connection"]["connectionId"];
            let created = call(client, "agent", "create", json!({
                "title":"Continue a stopped request","automaticTitle":false,"labels":[],
                "workspace":{"kind":"directory","path":rig.directory.path().join("workspace")}
            })).await?;
            let session = created["session"]["id"].as_str().ok_or("session missing")?;
            let sent = call(client, "agent", "send", json!({
                "sessionId":session,"message":"Remember the original prompt.",
                "backend":{"kind":"model","connectionId":connection_id,"modelId":"llama3.2"}
            })).await?;
            assert_eq!(sent["kind"], "queued");
            let _ = received.recv().await.ok_or("original request missing")?;
            let target = json!({"kind":"message","messageId":sent["messageId"]});
            loop {
                let readiness = call(client, "agent", "workReadiness",
                    json!({"sessionId":session,"target":target})).await?;
                match readiness["kind"].as_str() {
                    Some("ready") => break,
                    Some("pending") => tokio::task::yield_now().await,
                    _ => return Err(format!("source Run unavailable: {readiness}").into()),
                }
            }
            let original = call(client, "agent", "work", json!({"sessionId":session,"target":target})).await?;
            let original = &original["execution"];
            assert_eq!(original["state"]["kind"], "failed", "{original}");
            let continued = call(client, "agent", "continueRun", json!({
                "sessionId":session,"sourceRunId":original["runId"],"sourceHighWater":original["highWater"],
                "model":{"connectionId":connection_id,"modelId":"llama3.2"}
            })).await?;
            assert_eq!(continued["kind"], "started", "{continued}");
            assert_ne!(continued["execution"]["runId"], original["runId"]);
            let request = received.recv().await.ok_or("continued model request missing")?;
            assert!(request["messages"].as_array().unwrap().iter().any(|message|
                message["role"] == "user" && message["content"].to_string().contains("Remember the original prompt.")
            ), "{request}");
            let continued_target = json!({"kind":"run","runId":continued["execution"]["runId"]});
            loop {
                let work = call(client, "agent", "work", json!({"sessionId":session,"target":continued_target})).await?;
                match work["execution"]["state"]["kind"].as_str() {
                    Some("completed") => break,
                    Some("failed" | "cancelled") => return Err(format!("continuation failed: {work}").into()),
                    _ => tokio::task::yield_now().await,
                }
            }
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }).await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn output_cut_off_at_the_length_limit_continues_and_enforces_frontier_cap()
    -> TestResult<()> {
        let mut rig = Rig::new()?;
        let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
        let boot = bootstrap_deployment(
            rig.directory.path(),
            format!("http://{}/v1", listener.local_addr()?),
            true,
            |_| {},
        )
        .await?;
        attach(&mut rig, &boot).await?;
        let (requests, mut received) = tokio::sync::mpsc::channel(16);
        let server = MockAiBuilder::new()
            .handler_fn(move |req, ctx| {
                let _ = requests.try_send(req.raw_body.clone());
                let index = ctx.global_turn - 1;
                let plan = match index {
                    0 => TurnPlan::new().push_text("PART_ONE of the answer"),
                    1 => TurnPlan::new().push_reasoning("deep hidden thought cut off"),
                    2 => TurnPlan::new().push_tool_call(
                        "call-cut",
                        "WebFetch",
                        json!(r#"{"url":"https://exa"#),
                    ),
                    3 => TurnPlan::new().push_text("PART_TWO"),
                    _ => TurnPlan::new().push_text(format!("TRUNCATED_{index}")),
                };
                plan.with_usage(Usage::new(100, 10)).finish(if index == 3 {
                    FinishReason::Stop
                } else {
                    FinishReason::Length
                })
            })
            .start_with_listener(listener)
            .await?;
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let client = rig.client.as_ref().unwrap();
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision":catalog["revision"],
                "connection":{"slug":"cut","name":"Cut",
                    "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                    "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                    "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
            })).await?;
            assert_eq!(connection["kind"], "committed");
            let connection_id = &connection["connection"]["connectionId"];
            let created = call(client, "agent", "create", json!({
                "title":"Cut off at the length limit","automaticTitle":false,"labels":[],
                "workspace":{"kind":"directory","path":rig.directory.path().join("workspace")}
            })).await?;
            let session = created["session"]["id"].as_str().ok_or("session missing")?;
            let backend = json!({"kind":"model","connectionId":connection_id,"modelId":"llama3.2"});

            // Turn 1: text cut-off, reasoning-only cut-off, tool-call cut-off, then completion.
            let sent = call(client, "agent", "send", json!({
                "sessionId":session,"message":"Write the long answer.","backend":backend
            })).await?;
            assert_eq!(sent["kind"], "queued");
            let _ = received.recv().await.ok_or("first request missing")?;
            let after_text = received.recv().await.ok_or("text continuation missing")?;
            let messages = after_text["messages"].as_array().ok_or("messages missing")?;
            assert!(messages.iter().any(|m| m["role"] == "assistant"
                && m["content"].to_string().contains("PART_ONE of the answer")), "{after_text}");
            let last = messages.last().ok_or("empty prompt")?;
            assert!(last["role"] == "user"
                && last["content"].to_string().contains("Continue from where the previous response stopped"),
                "{after_text}");

            let after_reasoning = received.recv().await.ok_or("reasoning continuation missing")?;
            let last = after_reasoning["messages"].as_array().ok_or("messages missing")?.last().ok_or("empty prompt")?;
            assert!(last["role"] == "user"
                && last["content"].to_string().contains("before producing a visible answer"),
                "{after_reasoning}");

            let after_tool = received.recv().await.ok_or("tool continuation missing")?;
            assert!(after_tool["messages"].as_array().ok_or("messages missing")?.iter().any(|m|
                m["role"] == "tool" && m["content"].to_string().contains("output length limit")
            ), "{after_tool}");

            let target = json!({"kind":"message","messageId":sent["messageId"]});
            loop {
                let work = call(client, "agent", "work", json!({"sessionId":session,"target":target})).await?;
                match work["execution"]["state"]["kind"].as_str() {
                    Some("completed") => break,
                    Some("failed" | "cancelled") => return Err(format!("turn 1 failed: {work}").into()),
                    _ => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
            assert_eq!(server.request_count(), 4);

            // Turn 2: persistent frontier counter must stop on the 4th consecutive length truncation.
            let sent2 = call(client, "agent", "send", json!({
                "sessionId":session,"message":"Keep hitting length.","backend":backend
            })).await?;
            assert_eq!(sent2["kind"], "queued");
            let target2 = json!({"kind":"message","messageId":sent2["messageId"]});
            loop {
                let work = call(client, "agent", "work", json!({"sessionId":session,"target":target2})).await?;
                match work["execution"]["state"]["kind"].as_str() {
                    Some("failed") => break,
                    Some("completed" | "cancelled") => return Err(format!("turn 2 unexpected: {work}").into()),
                    _ => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
            // Exactly 4 requests for turn 2 (indices 4, 5, 6, 7), zero 5th request.
            assert_eq!(server.request_count(), 8);
            let history = call(client, "agent", "history", json!({
                "sessionId":session,"position":{"kind":"tail"},"includeThinking":false,"view":"conversation"
            })).await?;
            assert!(
                history.to_string().contains("reached its length limit again after being asked to continue"),
                "{history}"
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queued_run_keeps_native_tools_after_host_replacement() -> TestResult<()> {
        let mut old = Rig::new()?;
        let mut boot = bootstrap_deployment(
            old.directory.path(),
            format!("http://{}/v1", old.model_listener.local_addr()?),
            true,
            |config| {
                config["tools"] = json!([
                    {"name":"ModelList","description":"List models.","result":"json",
                     "confirmation":"preapproved","target":{"kind":"export","name":"agent"},
                     "method":"models"},
                    {"name":"WebStatus","description":"Read web availability.","result":"json",
                     "confirmation":"preapproved","target":{"kind":"import","name":"web"},
                     "method":"capture"}
                ]);
            },
        )
        .await?;
        attach(&mut old, &boot).await?;
        let client = old.client.as_ref().unwrap();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
            "expectedCatalogRevision":catalog["revision"],
            "connection":{"slug":"restart-tools","name":"Restart Tools",
                "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
        })).await?;
        assert_eq!(connection["kind"], "committed", "{connection}");
        let created = call(
            client,
            "agent",
            "create",
            json!({
                "title":"Restart tool bindings","automaticTitle":false,"labels":[],
                "workspace":{"kind":"directory","path":old.directory.path().join("workspace")}
            }),
        )
        .await?;
        let session = created["session"]["id"].as_str().ok_or("session missing")?;
        let owner = old.captured.lock().unwrap().clone().unwrap();
        // Hold admission on the old Host so the queued request first runs after the reopen.
        owner.runs.state().await.preparing.insert(
            session.into(),
            super::super::super::PreparingRun {
                run: RunId::new(),
                cancellation: CancellationToken::new(),
                completion: futures_util::future::ready(OperationCleanup::Confirmed)
                    .boxed()
                    .shared(),
            },
        );
        let sent = call(client, "agent", "send", json!({
            "sessionId":session,"message":"Reply with hello.",
            "backend":{"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"}
        })).await;
        owner.stop.cancel();
        owner.producers.close();
        owner.producers.wait().await;
        owner.runs.state().await.preparing.remove(session);
        let sent = sent?;
        assert_eq!(sent["kind"], "queued", "{sent}");
        assert!(owner.durable.latest_run(session.into()).await?.is_none());
        let cleanup = old.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");

        let listener = tokio::net::TcpListener::from_std(old.model_listener.try_clone()?)?;
        let directory =
            std::mem::replace(&mut old.directory, TestDirectory::Borrowed(PathBuf::new()));
        drop(owner);
        drop(old);
        let base = directory.path();
        let store = root(base, false)
            .await
            .map_err(|error| format!("reopen Root for deployment edit: {error}"))?;
        let deployment = store
            .load_application(boot.deployment)
            .await?
            .ok_or("deployment missing")?;
        let mut input = deployment.source().input.clone();
        input
            .instances
            .get_mut("web")
            .unwrap()
            .configuration
            .values
            .insert("network".into(), json!("allowed"));
        store
            .commit_application(
                boot.deployment,
                deployment.source().reference.revision,
                input,
                vec![],
                deployment.packages().to_vec(),
            )
            .await?;
        boot.source = serde_json::to_value(
            store
                .load_application(boot.deployment)
                .await?
                .ok_or("updated deployment missing")?
                .source(),
        )?;
        store.shutdown().await?;
        drop(store);

        let (requests, mut received) = tokio::sync::mpsc::channel(2);
        let server = MockAiBuilder::new()
            .handler_fn(move |req, ctx| {
                if requests.try_send(req.raw_body.clone()).is_err() {
                    return TurnPlan::http_error(HttpErrorSpec::plain(503, ""));
                }
                if ctx.global_turn == 1 {
                    TurnPlan::new()
                        .push_tool_call("web-status", "WebStatus", json!({}))
                        .finish(FinishReason::ToolCalls)
                } else {
                    TurnPlan::text("Hello")
                }
            })
            .start_with_listener(listener)
            .await?;
        let mut new = Rig::new()?;
        new.directory = TestDirectory::Borrowed(base.into());
        let result = tokio::time::timeout(Duration::from_secs(25), async {
            attach(&mut new, &boot)
                .await
                .map_err(|error| format!("attach replacement Host: {error}"))?;
            let request = received
                .recv()
                .await
                .ok_or("restored model request missing")?;
            for name in ["ModelList", "WebStatus"] {
                if !request["tools"]
                    .as_array()
                    .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == name))
                {
                    return Err(
                        format!("{name} missing from the restored request: {request}").into(),
                    );
                }
            }
            let response = received.recv().await.ok_or("tool result request missing")?;
            let result = response["messages"]
                .as_array()
                .ok_or("model request has no messages")?
                .iter()
                .find(|message| {
                    message["role"] == "tool" && message["tool_call_id"] == "web-status"
                })
                .ok_or("WebStatus result missing")?;
            let capture: Value = serde_json::from_str(
                result["content"]
                    .as_str()
                    .ok_or("WebStatus result is not text")?,
            )?;
            if capture
                != json!({
                    "basis": {"revision": null, "credentialRevision": null},
                    "available": true,
                    "source": "model",
                    "customAvailable": false
                })
            {
                return Err(format!("unexpected WebStatus result: {capture}").into());
            }
            completed_message(new.client.as_ref().unwrap(), session, &sent["messageId"]).await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        server.shutdown().await;
        let cleanup = new.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepared_model_request_survives_package_rebuild_and_settles_on_rejection()
    -> TestResult<()> {
        use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
        use std::sync::atomic::AtomicUsize;

        for same_adapter in [true, false] {
            let mut rig = Rig::new()?;
            rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
            let session = rig.start().await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let view = driver.state.frontier(run).await?;
            let model = driver.model()?;
            let before = model.history.capture().await?;
            let mut prepared = driver
                .model()?
                .prepare_step(
                    &view,
                    Preparation::Initial,
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let step = prepared.request.step;
            let body = ContentBlob::json(&prepared.request)?;
            prepared.contents.push(body.clone());
            rig.append(
                vec![Fact::StepPrepared {
                    step,
                    request: body.reference().clone(),
                    adjudications: vec![],
                }],
                prepared.contents,
            )
            .await?;
            // Dispatch must rebuild the wire from the durable bytes after losing the live arena.
            prepared
                .prompt
                .ok_or("live dispatch prompt missing")?
                .close()
                .await?;
            let frozen: Value = serde_json::from_slice(
                &driver.state.content(run, prepared.request.request).await?,
            )?;
            let denied = model
                .history
                .verify_prompt_refs(
                    &before,
                    run,
                    &serde_json::from_value(frozen["prompt"].clone())?,
                    &serde_json::from_value::<Vec<_>>(frozen["promptChunks"].clone())?,
                )
                .await;
            assert!(
                matches!(
                    denied,
                    Err(maka_event_log::StoreError::InvalidTransition(ref message))
                        if message == "content is not owned by this Run within the captured source cut"
                ),
                "{denied:?}"
            );

            let driver = Arc::get_mut(rig.driver.as_mut().unwrap())
                .ok_or("driver shared before dispatch")?;
            let mut replacement = driver.owner.revision.clone();
            replacement.revision = "rebuilt-agent-package".into();
            if !same_adapter {
                replacement.entry_id = "different-adapter-entry".into();
            }
            let NativeBackend::Model { model, .. } = &mut driver.backend else {
                unreachable!();
            };
            model.executor =
                maka_model::ModelExecutor::for_source(Duration::from_secs(30), replacement)?;

            let posts = Arc::new(AtomicUsize::new(0));
            let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
            let server = serve(listener, posts.clone(), None).await?;
            let driver = rig.driver.as_ref().unwrap().clone();
            let result = tokio::time::timeout(Duration::from_secs(15), async {
                let engine = Engine::new(driver.state.clone());
                let mut changes = driver.state.subscribe()?;
                let terminal = loop {
                    changes.borrow_and_update();
                    match engine
                        .drive(
                            driver.access.claim().clone(),
                            driver.clone(),
                            CancellationToken::new(),
                        )
                        .await?
                    {
                        DriverExit::Terminal { terminal, .. } => break terminal,
                        DriverExit::Waiting { .. } => changes.changed().await?,
                        other => {
                            return Err(
                                format!("prepared request did not settle: {other:?}").into()
                            );
                        }
                    }
                };
                let view = driver.state.frontier(run).await?;
                let attempt = view.current_attempt.ok_or("model attempt missing")?;
                Ok::<_, Box<dyn Error + Send + Sync>>((
                    terminal,
                    view.blocks_followup(),
                    view.attempts[&attempt].cleanup.clone(),
                ))
            })
            .await;
            drop(driver);
            let cleanup = rig.finish().await;
            assert!(cleanup.is_empty(), "{cleanup:?}");
            server.shutdown().await;
            let (terminal, blocked, cleanup) = result??;
            assert_eq!(
                terminal,
                if same_adapter {
                    Terminal::Completed
                } else {
                    Terminal::Failed
                }
            );
            assert_eq!(posts.load(Ordering::SeqCst), usize::from(same_adapter));
            assert_eq!(cleanup, OperationCleanup::Confirmed);
            assert!(!blocked, "the failed attempt must not block a follow-up");
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_history_resumes_at_the_byte_budget_and_preserves_the_old_cut() -> TestResult<()> {
        let mut rig = Rig::new()?;
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let run = driver.access.execution().run_id;
            let mut expected = Vec::new();
            for _ in 0..32 {
                let commit = rig
                    .append(vec![Fact::BudgetCharged { tokens: 0 }; 256], vec![])
                    .await?;
                expected.extend(commit.facts);
            }
            let view = driver.state.frontier(run).await?;
            let cut = model.history.capture().await?;
            // Read once to warm the prefix, then append a fact beyond the old cut.
            let mut after = 0;
            while after < view.revision {
                let page = model.replay_live_history_page(&cut, &view, after).await?;
                after = page.last().expect("whole history through the cut").revision;
            }
            rig.append(vec![Fact::BudgetCharged { tokens: 0 }], vec![])
                .await?;

            let mut after = 0;
            let mut returned = Vec::new();
            loop {
                let page = model.replay_live_history_page(&cut, &view, after).await?;
                if page.is_empty() {
                    break;
                }
                after = page.last().unwrap().revision;
                returned.extend(page.into_iter().map(|fact| (fact.revision, fact.id)));
            }
            assert_eq!(after, view.revision);
            assert_eq!(
                returned
                    .into_iter()
                    .filter(|(rev, _)| *rev >= expected[0].revision)
                    .collect::<Vec<_>>(),
                expected
                    .iter()
                    .map(|fact| (fact.revision, fact.id))
                    .collect::<Vec<_>>(),
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chat_wire_suffix_matches_full_preparation_at_the_same_tool_result_cut()
    -> TestResult<()> {
        use maka_agent_engine::{ModelSource, ports::Preparation, preparation};
        use maka_agent_facts::tool_output::{
            AcceptedToolResult, DurableToolProjection, ReturnedToolResult, ToolOutput,
        };
        use maka_model::prompt::WireFormat;

        for (changed_control, resident_pressure) in [(false, false), (true, false), (false, true)] {
            let mut rig = Rig::new()?;
            rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let outcome = AssertUnwindSafe(async {
                let (_, attempt, _) = rig
                    .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                    .await?;
                let (tool, _) = rig
                    .tool(attempt, "ordinary_local", "original-call", json!({}))
                    .await?;
                rig.finish_model_request(attempt, None).await?;
                let text = "archive \"雪\"\n".repeat(4096);
                let returned = ContentBlob::json(&ToolReturn {
                    schema_version: SCHEMA_VERSION,
                    artifacts: vec![],
                    body: ReturnedToolResult {
                        output: ToolOutput::Text(text.clone()),
                        projection: DurableToolProjection::Text { text: text.clone() },
                        is_error: false,
                        loaded_tools: Default::default(),
                        display_budget_chars: None,
                    },
                })?;
                let accepted = ContentBlob::json(&AcceptedToolResult::Local {
                    result: returned.reference().clone(),
                })?;
                rig.append(
                    vec![
                        Fact::LocalToolReturned {
                            tool: tool.clone(),
                            settlement: ToolSettlement::Returned,
                            result: returned.reference().clone(),
                            is_error: false,
                            cell_observation: None,
                        },
                        Fact::ToolResultAccepted {
                            tool,
                            result: accepted.reference().clone(),
                            outcome: AcceptedResult::Succeeded,
                        },
                    ],
                    vec![returned, accepted],
                )
                .await?;

                let driver = rig.driver.as_ref().unwrap();
                let model = driver.model()?;
                let run = driver.access.execution().run_id;
                let mut view = driver.state.frontier(run).await?;
                view.control_version += u64::from(changed_control);
                let mode = Preparation::ToolContinuation { attempt };
                let oracle = model
                    .prepare_step(&view, mode.clone(), driver, PrepareStepFor::Publication)
                    .await?;
                let pressure = if resident_pressure {
                    // The existing prefix fits, but the complete tool payload cannot be retained
                    // in this headroom. Normal dispatch can evict this unrelated idle owner.
                    let resources = &model.resources;
                    // Other retained caches already hold part of the pool: leave 32 KiB of
                    // what is actually free.
                    let (mut free, mut limit) = (0, resources.policy().resident_bytes);
                    while free < limit {
                        let probe = free + (limit - free).div_ceil(2);
                        if resources.try_retain_resident(probe).is_some() {
                            free = probe;
                        } else {
                            limit = probe - 1;
                        }
                    }
                    let idle = resources.try_retain_resident(free - 32 * 1024).unwrap();
                    let pressure = resources.retain_idle(idle, 0).unwrap();
                    assert!(model.has_wire_prefix());
                    Some(pressure)
                } else {
                    None
                };
                let before = model.prefix_reuse_stats();
                let mut hot = tokio::time::timeout(
                    Duration::from_secs(15),
                    model.prepare_step(&view, mode, driver, PrepareStepFor::Dispatch),
                )
                .await??;
                // A miss rebuilds and retains a fresh prefix for the next continuation, so
                // whether the predecessor's prefix was extended shows in the reuse counter.
                // Resident pressure still extends the retained predecessor, but non-evicting
                // try_promote declines retaining the grown prefix afterwards.
                assert_eq!(
                    model.prefix_reuse_stats().wire_hits - before.wire_hits,
                    usize::from(!changed_control)
                );
                assert_eq!(model.has_wire_prefix(), !resident_pressure);
                drop(pressure);
                assert_eq!(hot.request.source_capture, oracle.request.source_capture);
                assert_eq!(
                    hot.request.effective_source_digest,
                    oracle.request.effective_source_digest
                );
                assert_eq!(hot.request.provenance, oracle.request.provenance);
                assert_eq!(hot.request.composition, oracle.request.composition);
                drop(oracle);

                let prompt = hot.prompt.take().ok_or("missing hot prompt")?;
                let wire = prompt
                    .model()
                    .wire(WireFormat::ChatCompletions)
                    .ok_or("missing Chat wire")?
                    .clone();
                let body = ContentBlob::json(&hot.request)?;
                hot.contents.push(body.clone());
                rig.append(
                    vec![Fact::StepPrepared {
                        step: hot.request.step,
                        request: body.reference().clone(),
                        adjudications: vec![],
                    }],
                    hot.contents,
                )
                .await?;
                let frozen: Value =
                    serde_json::from_slice(&driver.state.content(run, hot.request.request).await?)?;
                let cut = model.history.capture().await?;
                let restored = preparation::restore_prompt(
                    preparation::PreparationIo::new(&rig.lease.as_ref().unwrap().store())?,
                    model.resources.clone(),
                    &model.history,
                    &cut,
                    run,
                    &serde_json::from_value(frozen["prompt"].clone())?,
                    &serde_json::from_value::<Vec<_>>(frozen["promptChunks"].clone())?,
                    &[],
                    &serde_json::from_value(frozen["layout"].clone())?,
                    &CancellationToken::new(),
                )
                .await?;
                let provider = model.source.capture().await?;
                let encoding = maka_model::WireEncoding::new(
                    Language::EN,
                    &provider.provider,
                    &provider.options,
                    &[],
                )?;
                let cold = encoding
                    .prepare_source(restored.recipes().unwrap(), model.resources.clone())
                    .await?;
                assert_eq!(cold.identity, wire.identity.as_ref());
                let items = |source: Arc<
                    dyn maka_agent_facts::model::prompt_source::WireSource,
                >| async move {
                    let mut cursor = source.open(0);
                    let mut items = Vec::<Vec<u8>>::new();
                    while let Some(chunk) = cursor.next().await? {
                        if chunk.item_start {
                            items.push(Vec::new());
                        }
                        items.last_mut().unwrap().extend_from_slice(&chunk.bytes);
                    }
                    Ok::<_, maka_model::ModelError>(items)
                };
                let hot_items = items(wire.source).await?;
                assert_eq!(hot_items, items(cold.source).await?);
                let result: Value = serde_json::from_slice(hot_items.last().unwrap())?;
                assert_eq!(result["tool_call_id"], "original-call");
                let projection: Value = serde_json::from_str(
                    result["content"]
                        .as_str()
                        .ok_or("missing archived tool content")?,
                )?;
                assert_eq!(projection["kind"], "maka.archived_tool_result");
                assert_eq!(projection["toolName"], "ordinary_local");
                assert_eq!(projection["originalBytes"], 69634);
                prompt.close().await?;
                restored.close().await?;

                Ok::<_, Box<dyn Error + Send + Sync>>(())
            })
            .catch_unwind()
            .await;
            let cleanup = rig.finish().await;
            assert!(cleanup.is_empty(), "{cleanup:?}");
            match outcome {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }

    async fn record_accepted_local_tool(
        rig: &Rig,
        attempt: ModelAttemptId,
        call_id: &str,
        output_text: &str,
    ) -> TestResult<()> {
        use maka_agent_facts::tool_output::{
            AcceptedToolResult, DurableToolProjection, ReturnedToolResult, ToolOutput,
        };
        let (tool, _) = rig
            .tool(attempt, "ordinary_local", call_id, json!({}))
            .await?;
        rig.finish_model_request(attempt, None).await?;
        let returned = ContentBlob::json(&ToolReturn {
            schema_version: SCHEMA_VERSION,
            artifacts: vec![],
            body: ReturnedToolResult {
                output: ToolOutput::Text(output_text.to_owned()),
                projection: DurableToolProjection::Text {
                    text: output_text.to_owned(),
                },
                is_error: false,
                loaded_tools: Default::default(),
                display_budget_chars: None,
            },
        })?;
        let accepted = ContentBlob::json(&AcceptedToolResult::Local {
            result: returned.reference().clone(),
        })?;
        rig.append(
            vec![
                Fact::LocalToolReturned {
                    tool: tool.clone(),
                    settlement: ToolSettlement::Returned,
                    result: returned.reference().clone(),
                    is_error: false,
                    cell_observation: None,
                },
                Fact::ToolResultAccepted {
                    tool,
                    result: accepted.reference().clone(),
                    outcome: AcceptedResult::Succeeded,
                },
            ],
            vec![returned, accepted],
        )
        .await?;
        Ok(())
    }

    async fn read_wire_items(
        source: Arc<dyn maka_agent_facts::model::prompt_source::WireSource>,
    ) -> Result<Vec<Vec<u8>>, maka_model::ModelError> {
        let mut cursor = source.open(0);
        let mut items = Vec::<Vec<u8>>::new();
        while let Some(chunk) = cursor.next().await? {
            if chunk.item_start {
                items.push(Vec::new());
            }
            items.last_mut().unwrap().extend_from_slice(&chunk.bytes);
        }
        Ok(items)
    }

    async fn commit_hot_and_assert_wire_matches_cold(
        rig: &Rig,
        mut hot: maka_agent_engine::ports::PreparedStep,
        format: maka_model::prompt::WireFormat,
    ) -> TestResult<(ModelAttemptId, Vec<Vec<u8>>)> {
        use maka_agent_engine::{ModelSource, preparation};

        let driver = rig.driver.as_ref().unwrap();
        let model = driver.model()?;
        let run = driver.access.execution().run_id;
        let prompt = hot.prompt.take().ok_or("missing hot dispatch prompt")?;
        let wire = prompt
            .model()
            .wire(format)
            .ok_or("missing expected wire format on hot prompt")?
            .clone();
        let hot_items = read_wire_items(wire.source).await?;
        let step = hot.request.step;
        let body = ContentBlob::json(&hot.request)?;
        hot.contents.push(body.clone());
        let attempt = ModelAttemptId::new();
        rig.append(
            vec![
                Fact::StepPrepared {
                    step,
                    request: body.reference().clone(),
                    adjudications: vec![],
                },
                Fact::ModelAttemptPrepared { attempt, step },
                Fact::ModelAttemptAdmitted {
                    attempt,
                    upstream: json!({"fixture": "prefix-step"}),
                },
            ],
            hot.contents,
        )
        .await?;
        let frozen: Value =
            serde_json::from_slice(&driver.state.content(run, hot.request.request).await?)?;
        let cut = model.history.capture().await?;
        let restored = preparation::restore_prompt(
            preparation::PreparationIo::new(&rig.lease.as_ref().unwrap().store())?,
            model.resources.clone(),
            &model.history,
            &cut,
            run,
            &serde_json::from_value(frozen["prompt"].clone())?,
            &serde_json::from_value::<Vec<_>>(frozen["promptChunks"].clone())?,
            &[],
            &serde_json::from_value(frozen["layout"].clone())?,
            &CancellationToken::new(),
        )
        .await?;
        let provider = model.source.capture().await?;
        let encoding = maka_model::WireEncoding::new(
            Language::EN,
            &provider.provider,
            &provider.options,
            &[],
        )?;
        let cold = encoding
            .prepare_source(restored.recipes().unwrap(), model.resources.clone())
            .await?;
        assert_eq!(cold.identity, wire.identity.as_ref());
        let cold_items = read_wire_items(cold.source).await?;
        assert_eq!(hot_items, cold_items);
        prompt.close().await?;
        restored.close().await?;
        Ok((attempt, hot_items))
    }

    async fn assert_hot_request_matches_cold_oracle(
        rig: &Rig,
        view: &maka_agent_state::fold::RunView,
        mode: maka_agent_engine::ports::Preparation,
        hot: &maka_agent_engine::ports::PreparedStep,
    ) -> TestResult<()> {
        let driver = rig.driver.as_ref().unwrap();
        let model = driver.model()?;
        model.clear_prefix_caches();
        let cold = model
            .prepare_step(view, mode, driver, PrepareStepFor::Publication)
            .await?;
        assert_eq!(hot.request.source_capture, cold.request.source_capture);
        assert_eq!(
            hot.request.effective_source_digest,
            cold.request.effective_source_digest
        );
        assert_eq!(hot.request.provenance, cold.request.provenance);
        assert_eq!(hot.request.composition, cold.request.composition);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prefix_reuse_persists_with_unadopted_proactive_summary() -> TestResult<()> {
        use maka_agent_engine::ports::Preparation;
        use maka_agent_facts::accounting::Outcome;
        use maka_model::prompt::WireFormat;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let run = driver.access.execution().run_id;

            // Step 1 -> Step 2: establish a multi-step main line with seeded prompt + wire prefixes.
            let (_, attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            assert!(model.has_prompt_prefix());
            assert!(model.has_wire_prefix());
            record_accepted_local_tool(&rig, attempt1, "call-1", "payload-step-1").await?;
            let view_seed = driver.state.frontier(run).await?;
            let hot_seed = model
                .prepare_step(
                    &view_seed,
                    Preparation::ToolContinuation { attempt: attempt1 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let (attempt_seed, _) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_seed,
                WireFormat::ChatCompletions,
            )
            .await?;
            record_accepted_local_tool(&rig, attempt_seed, "call-seed", "payload-step-seed")
                .await?;

            // Background proactive summary preparation must not clobber main-line prefix caches.
            let view_bg = driver.state.frontier(run).await?;
            let mut summary1 = model
                .prepare_step(
                    &view_bg,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            assert!(model.has_prompt_prefix());
            assert!(model.has_wire_prefix());
            let summary1_body = ContentBlob::json(&summary1.request)?;
            summary1.contents.push(summary1_body.clone());
            let bg1 = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: summary1.request.step,
                        request: summary1_body.reference().clone(),
                        attempt: bg1,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg1,
                        upstream: json!({"fixture": "bg-running"}),
                    },
                ],
                summary1.contents,
            )
            .await?;

            // State A: proactive summary is RUNNING (open, not closed) -> main still hits both prefixes.
            let view2 = driver.state.frontier(run).await?;
            assert_eq!(view2.proactive_summary, Some(bg1));
            assert!(view2.attempts[&bg1].closed.is_none());
            let s_before = model.prefix_reuse_stats();
            let hot2 = model
                .prepare_step(
                    &view2,
                    Preparation::ToolContinuation {
                        attempt: attempt_seed,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            assert!(
                model.has_prompt_prefix(),
                "open proactive summary must not block re-seeding prompt prefix"
            );
            assert!(model.has_wire_prefix());
            let (attempt2, _) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot2, WireFormat::ChatCompletions)
                    .await?;
            record_accepted_local_tool(&rig, attempt2, "call-2", "payload-step-2").await?;

            // State B: proactive summary FAILED & CLOSED -> main still hits both prefixes.
            rig.append(
                vec![
                    Fact::ModelClosed {
                        attempt: bg1,
                        outcome: Outcome::Error,
                        diagnostic: Some("upstream 503".into()),
                        usage: Default::default(),
                        protocol: json!({"finishReason": "error"}),
                    },
                    Fact::ModelCleanupObserved {
                        attempt: bg1,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![],
            )
            .await?;
            let view3 = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot3 = model
                .prepare_step(
                    &view3,
                    Preparation::ToolContinuation { attempt: attempt2 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            let (attempt3, _) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot3, WireFormat::ChatCompletions)
                    .await?;
            record_accepted_local_tool(&rig, attempt3, "call-3", "payload-step-3").await?;

            // State C: second proactive summary SUCCEEDED, UNADOPTED -> main still hits both prefixes.
            let view_bg2 = driver.state.frontier(run).await?;
            let mut summary2 = model
                .prepare_step(
                    &view_bg2,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let summary2_body = ContentBlob::json(&summary2.request)?;
            summary2.contents.push(summary2_body.clone());
            let bg2 = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: summary2.request.step,
                        request: summary2_body.reference().clone(),
                        attempt: bg2,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg2,
                        upstream: json!({"fixture": "bg-succeeded"}),
                    },
                ],
                summary2.contents,
            )
            .await?;
            rig.finish_model_request(bg2, Some("UNADOPTED_BG_SUMMARY_TEXT"))
                .await?;

            let view4 = driver.state.frontier(run).await?;
            assert_eq!(view4.proactive_summary, Some(bg2));
            assert!(view4.baseline.is_none());
            let s_before = model.prefix_reuse_stats();
            let hot4 = model
                .prepare_step(
                    &view4,
                    Preparation::ToolContinuation { attempt: attempt3 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            assert_hot_request_matches_cold_oracle(
                &rig,
                &view4,
                Preparation::ToolContinuation { attempt: attempt3 },
                &hot4,
            )
            .await?;
            let (_, items4) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot4, WireFormat::ChatCompletions)
                    .await?;
            let joined4 = items4
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            assert!(
                !joined4.contains("UNADOPTED_BG_SUMMARY_TEXT"),
                "unadopted proactive summary must not leak into main wire"
            );
            assert!(joined4.contains("payload-step-3"));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prefix_invalidates_on_compaction_adoption_and_reuses_under_stable_checkpoints()
    -> TestResult<()> {
        use maka_agent_engine::{ports::Preparation, preparation::RequestSource};
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint, ModelOperation,
            ModelRequestContext,
        };
        use maka_agent_facts::model::{PlaintextReasoningReplay, PlaintextResponses};
        use maka_agent_ports::model::ProviderKind;
        use maka_model::prompt::WireFormat;

        fn plaintext_responses(
            _: &maka_agent_facts::execution::ModelBinding,
            model: &mut maka_agent_ports::provider::Model,
        ) -> ModelRequestContext {
            model.adapter = "responses".into();
            model.protocol = ProviderKind::OpenResponses(PlaintextResponses {
                reasoning_replay: PlaintextReasoningReplay::PlaintextContent,
                compatibility: None,
            });
            ModelRequestContext {
                operation: ModelOperation::Inference,
                provider_id: "deepseek".into(),
                codex: None,
                context_window: Some(128_000),
                model_context_window: Some(128_000),
                declared_window: Some(1_000),
            }
        }

        fn anthropic_messages(
            _: &maka_agent_facts::execution::ModelBinding,
            model: &mut maka_agent_ports::provider::Model,
        ) -> ModelRequestContext {
            model.adapter = "anthropic-messages".into();
            model.protocol = ProviderKind::Anthropic;
            ModelRequestContext {
                operation: ModelOperation::Inference,
                provider_id: "anthropic".into(),
                codex: None,
                context_window: Some(128_000),
                model_context_window: Some(128_000),
                declared_window: Some(1_000),
            }
        }

        fn chat_completions(
            _: &maka_agent_facts::execution::ModelBinding,
            model: &mut maka_agent_ports::provider::Model,
        ) -> ModelRequestContext {
            model.adapter = "chat-completions".into();
            model.protocol = ProviderKind::OpenaiChatCompletions;
            ModelRequestContext {
                operation: ModelOperation::Inference,
                provider_id: "openai".into(),
                codex: None,
                context_window: Some(128_000),
                model_context_window: Some(128_000),
                declared_window: Some(1_000),
            }
        }

        let cases: [(Option<crate::model::Observation>, WireFormat); 3] = [
            (Some(chat_completions), WireFormat::ChatCompletions),
            (Some(plaintext_responses), WireFormat::Responses),
            (Some(anthropic_messages), WireFormat::Anthropic),
        ];

        for (observation, format) in cases {
            let mut rig = Rig::new()?;
            let session = rig.start_configured(observation, |_| {}).await?;
            rig.assemble(&session).await?;
            let outcome = AssertUnwindSafe(async {
                let driver = rig.driver.as_ref().unwrap();
                let model = driver.model()?;
                let run = driver.access.execution().run_id;

                // Pre-compaction steps 1 & 2.
                let (_, attempt1, _) = rig
                    .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                    .await?;
                record_accepted_local_tool(&rig, attempt1, "pre-1", "BEFORE_CP1_MARKER").await?;
                let view2 = driver.state.frontier(run).await?;
                let hot2 = model
                    .prepare_step(
                        &view2,
                        Preparation::ToolContinuation { attempt: attempt1 },
                        driver,
                        PrepareStepFor::Dispatch,
                    )
                    .await?;
                let (attempt2, _) =
                    commit_hot_and_assert_wire_matches_cold(&rig, hot2, format).await?;
                let large_pre2 = "BEFORE_CP1_STEP2 ".repeat(350);
                record_accepted_local_tool(&rig, attempt2, "pre-2", &large_pre2).await?;

                async fn adopt_checkpoint(
                    rig: &Rig,
                    prev_attempt: ModelAttemptId,
                    proactive_without_attempt: bool,
                    summary_text: &'static str,
                    prev_cp_id: Option<String>,
                    call_id: &'static str,
                    call_output: &'static str,
                ) -> TestResult<(String, u64, u64, ModelAttemptId)> {
                    use maka_agent_engine::ports::CompactionAdoption;
                    use maka_agent_facts::context::SummaryOrigin;
                    use maka_agent_state::Change;

                    let driver = rig.driver.as_ref().unwrap();
                    let model = driver.model()?;
                    let run = driver.access.execution().run_id;

                    // Prepare pending Main step: either unattempted (proactive threshold adoption
                    // where view.current_attempt still points to prev_attempt with observed > 0)
                    // or with a zero-output ContextOverflow attempt.
                    let view_pending = driver.state.frontier(run).await?;
                    let mut pending_main = model
                        .prepare_step(
                            &view_pending,
                            Preparation::ToolContinuation {
                                attempt: prev_attempt,
                            },
                            driver,
                            PrepareStepFor::Dispatch,
                        )
                        .await?;
                    let pending_prompt = pending_main.prompt.take();
                    let pending_body = ContentBlob::json(&pending_main.request)?;
                    pending_main.contents.push(pending_body.clone());
                    let overflow_attempt = (!proactive_without_attempt).then(ModelAttemptId::new);
                    let mut pending_facts = vec![Fact::StepPrepared {
                        step: pending_main.request.step,
                        request: pending_body.reference().clone(),
                        adjudications: vec![],
                    }];
                    if let Some(overflow_attempt) = overflow_attempt {
                        pending_facts.push(Fact::ModelAttemptPrepared {
                            attempt: overflow_attempt,
                            step: pending_main.request.step,
                        });
                        pending_facts.push(Fact::ModelAttemptAdmitted {
                            attempt: overflow_attempt,
                            upstream: json!({"fixture": "overflow-main"}),
                        });
                    }
                    rig.append(pending_facts, pending_main.contents).await?;
                    if let Some(prompt) = pending_prompt {
                        prompt.close().await?;
                    }

                    let view = driver.state.frontier(run).await?;
                    if proactive_without_attempt {
                        assert_eq!(view.current_attempt, Some(prev_attempt));
                        assert!(
                            view.attempts
                                .get(&prev_attempt)
                                .is_some_and(|a| a.observed > 0),
                            "previous step attempt with observed > 0 must remain current_attempt"
                        );
                    }
                    let mut sum = model
                        .prepare_step(
                            &view,
                            Preparation::Summary,
                            driver,
                            PrepareStepFor::Publication,
                        )
                        .await?;
                    let sum_body = ContentBlob::json(&sum.request)?;
                    sum.contents.push(sum_body.clone());
                    let bg = ModelAttemptId::new();
                    let mut bg_facts = vec![
                        Fact::ProactiveSummaryPrepared {
                            step: sum.request.step,
                            request: sum_body.reference().clone(),
                            attempt: bg,
                        },
                        Fact::ModelAttemptAdmitted {
                            attempt: bg,
                            upstream: json!({"fixture": summary_text}),
                        },
                    ];
                    if let Some(overflow_attempt) = overflow_attempt {
                        bg_facts.extend([
                            Fact::ModelInterrupted {
                                attempt: overflow_attempt,
                                diagnostic: "context_length_exceeded".into(),
                            },
                            Fact::AttemptRecoveryRecorded {
                                attempt: overflow_attempt,
                                recovery: AttemptRecovery::ContextOverflow {
                                    observed_output: false,
                                },
                            },
                            Fact::ModelCleanupObserved {
                                attempt: overflow_attempt,
                                cleanup: OperationCleanup::Confirmed,
                            },
                        ]);
                    }
                    rig.append(bg_facts, sum.contents).await?;
                    rig.finish_model_request(bg, Some(summary_text)).await?;

                    let sum_capture: RequestSource = serde_json::from_slice(
                        &driver
                            .state
                            .content(run, sum.request.source_capture.clone())
                            .await?,
                    )?;
                    let material = CompactedContext {
                        summary_origin: None,
                        source_capture: sum.request.source_capture.clone(),
                        checkpoint: ContextCheckpoint {
                            mode: CheckpointMode::PreTurn,
                            covered_through: sum_capture.current.through_sequence,
                            source_digest: sum.request.source_digest.clone(),
                            previous_checkpoint_id: prev_cp_id,
                            summary: CheckpointContent::Text(summary_text.into()),
                            summary_step_id: sum.request.step,
                        },
                        native: None,
                    };
                    let baseline = ContentBlob::json(&material)?;
                    let checkpoint_change = Change::new(
                        Fact::ContextCompacted {
                            baseline: baseline.reference().clone(),
                        },
                        at(),
                    );
                    let cp_fact_id = checkpoint_change.id.to_string();

                    // Run the REAL production Preparation::AdoptCompaction path, which builds
                    // the compacted Main step and directly seeds both prompt and wire prefixes.
                    let view_adopt = driver.state.frontier(run).await?;
                    let mut adopted_step = model
                        .prepare_step(
                            &view_adopt,
                            Preparation::AdoptCompaction(Box::new(CompactionAdoption {
                                origin: SummaryOrigin { run, attempt: bg },
                                checkpoint: checkpoint_change.id,
                                baseline: baseline.reference().clone(),
                                material,
                            })),
                            driver,
                            PrepareStepFor::Publication,
                        )
                        .await?;
                    assert!(model.has_prompt_prefix());
                    assert!(model.has_wire_prefix());
                    let adopted_body = ContentBlob::json(&adopted_step.request)?;
                    adopted_step.contents.push(adopted_body.clone());
                    adopted_step.contents.push(baseline);
                    let adopted_attempt = ModelAttemptId::new();
                    driver
                        .state
                        .append(
                            driver.access.claim(),
                            (&view_adopt).into(),
                            vec![
                                checkpoint_change,
                                Change::new(
                                    Fact::StepPrepared {
                                        step: adopted_step.request.step,
                                        request: adopted_body.reference().clone(),
                                        adjudications: vec![],
                                    },
                                    at(),
                                ),
                                Change::new(
                                    Fact::ModelAttemptPrepared {
                                        attempt: adopted_attempt,
                                        step: adopted_step.request.step,
                                    },
                                    at(),
                                ),
                                Change::new(
                                    Fact::ModelAttemptAdmitted {
                                        attempt: adopted_attempt,
                                        upstream: json!({"fixture": "adopted-main"}),
                                    },
                                    at(),
                                ),
                            ],
                            adopted_step.contents,
                        )
                        .await?;
                    record_accepted_local_tool(rig, adopted_attempt, call_id, call_output).await?;
                    Ok((
                        cp_fact_id,
                        sum_capture.current_revision,
                        view_pending.revision,
                        adopted_attempt,
                    ))
                }

                // --- Adoption #1: None -> CP1 (proactive StepPrepared without attempt!) ---
                assert!(model.has_prompt_prefix());
                assert!(model.has_wire_prefix());
                let (cp1_id, cp1_covered_rev, cp1_capture_rev, cp1_attempt0) = adopt_checkpoint(
                    &rig,
                    attempt2,
                    true,
                    "CHECKPOINT_ONE_SUMMARY",
                    None,
                    "cp1-call-0",
                    "AFTER_CP1_TAIL_0",
                )
                .await?;

                // VERY FIRST ToolContinuation under CP1: BOTH prompt & wire HIT immediately!
                let view_cp1_1 = driver.state.frontier(run).await?;
                let stats_before = model.prefix_reuse_stats();
                let hot_cp1_1 = model
                    .prepare_step(
                        &view_cp1_1,
                        Preparation::ToolContinuation {
                            attempt: cp1_attempt0,
                        },
                        driver,
                        PrepareStepFor::Dispatch,
                    )
                    .await?;
                let stats_after = model.prefix_reuse_stats();
                assert_eq!(
                    stats_after.prompt_hits,
                    stats_before.prompt_hits + 1,
                    "first ToolContinuation after AdoptCompaction must hit prompt prefix"
                );
                assert_eq!(stats_after.prompt_misses, stats_before.prompt_misses);
                assert_eq!(
                    stats_after.wire_hits,
                    stats_before.wire_hits + 1,
                    "first ToolContinuation after AdoptCompaction must hit wire prefix"
                );
                assert_eq!(stats_after.wire_misses, stats_before.wire_misses);
                assert_eq!(stats_after.last_prompt_start_after, Some(cp1_capture_rev));
                assert_eq!(
                    stats_after.last_prompt_covered_through,
                    Some(cp1_covered_rev)
                );
                assert!(model.has_prompt_prefix());
                assert!(model.has_wire_prefix());
                let (cp1_attempt1, items_cp1_1) =
                    commit_hot_and_assert_wire_matches_cold(&rig, hot_cp1_1, format).await?;
                let joined_cp1_1 = items_cp1_1
                    .iter()
                    .map(|b| String::from_utf8_lossy(b))
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(joined_cp1_1.contains("CHECKPOINT_ONE_SUMMARY"));
                assert!(joined_cp1_1.contains("AFTER_CP1_TAIL_0"));
                assert!(!joined_cp1_1.contains("BEFORE_CP1_MARKER"));
                record_accepted_local_tool(&rig, cp1_attempt1, "cp1-call-1", "AFTER_CP1_TAIL_1")
                    .await?;

                // Second ToolContinuation under stable CP1: BOTH prompt & wire prefixes HIT!
                let view_cp1_2 = driver.state.frontier(run).await?;
                let stats_before = model.prefix_reuse_stats();
                let hot_cp1_2 = model
                    .prepare_step(
                        &view_cp1_2,
                        Preparation::ToolContinuation {
                            attempt: cp1_attempt1,
                        },
                        driver,
                        PrepareStepFor::Dispatch,
                    )
                    .await?;
                let stats_after = model.prefix_reuse_stats();
                assert_eq!(stats_after.prompt_hits, stats_before.prompt_hits + 1);
                assert_eq!(stats_after.wire_hits, stats_before.wire_hits + 1);
                assert_eq!(
                    stats_after.last_prompt_start_after,
                    Some(view_cp1_1.revision)
                );
                assert_eq!(
                    stats_after.last_prompt_covered_through,
                    Some(cp1_covered_rev)
                );
                assert!(view_cp1_1.revision > cp1_covered_rev && cp1_covered_rev > 0);
                let (cp1_attempt2, items_cp1_2) =
                    commit_hot_and_assert_wire_matches_cold(&rig, hot_cp1_2, format).await?;
                let joined_cp1_2 = items_cp1_2
                    .iter()
                    .map(|b| String::from_utf8_lossy(b))
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(joined_cp1_2.contains("CHECKPOINT_ONE_SUMMARY"));
                assert!(joined_cp1_2.contains("AFTER_CP1_TAIL_1"));
                assert!(!joined_cp1_2.contains("BEFORE_CP1_MARKER"));
                record_accepted_local_tool(&rig, cp1_attempt2, "cp1-call-2", "AFTER_CP1_TAIL_2")
                    .await?;

                // --- Adoption #2: CP1 -> CP2 (zero-output ContextOverflow adoption) ---
                let (_, cp2_covered_rev, cp2_capture_rev, cp2_attempt0) = adopt_checkpoint(
                    &rig,
                    cp1_attempt2,
                    false,
                    "CHECKPOINT_TWO_SUMMARY",
                    Some(cp1_id),
                    "cp2-call-0",
                    "AFTER_CP2_TAIL_0",
                )
                .await?;

                // VERY FIRST ToolContinuation under CP2: BOTH prompt & wire HIT CP2 (no CP1 bleed)!
                let view_cp2_1 = driver.state.frontier(run).await?;
                let stats_before = model.prefix_reuse_stats();
                let hot_cp2_1 = model
                    .prepare_step(
                        &view_cp2_1,
                        Preparation::ToolContinuation {
                            attempt: cp2_attempt0,
                        },
                        driver,
                        PrepareStepFor::Dispatch,
                    )
                    .await?;
                let stats_after = model.prefix_reuse_stats();
                assert_eq!(
                    stats_after.prompt_hits,
                    stats_before.prompt_hits + 1,
                    "first ToolContinuation under CP2 must hit CP2 prompt prefix"
                );
                assert_eq!(stats_after.prompt_misses, stats_before.prompt_misses);
                assert_eq!(
                    stats_after.wire_hits,
                    stats_before.wire_hits + 1,
                    "first ToolContinuation under CP2 must hit CP2 wire prefix"
                );
                assert_eq!(stats_after.wire_misses, stats_before.wire_misses);
                assert_eq!(stats_after.last_prompt_start_after, Some(cp2_capture_rev));
                assert_eq!(
                    stats_after.last_prompt_covered_through,
                    Some(cp2_covered_rev)
                );
                let (cp2_attempt1, items_cp2_1) =
                    commit_hot_and_assert_wire_matches_cold(&rig, hot_cp2_1, format).await?;
                let joined_cp2_1 = items_cp2_1
                    .iter()
                    .map(|b| String::from_utf8_lossy(b))
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(joined_cp2_1.contains("CHECKPOINT_TWO_SUMMARY"));
                assert!(joined_cp2_1.contains("AFTER_CP2_TAIL_0"));
                assert!(!joined_cp2_1.contains("CHECKPOINT_ONE_SUMMARY"));
                assert!(!joined_cp2_1.contains("BEFORE_CP1_MARKER"));
                record_accepted_local_tool(&rig, cp2_attempt1, "cp2-call-1", "AFTER_CP2_TAIL_1")
                    .await?;

                // Second Dispatch step under stable CP2: BOTH prompt & wire prefixes HIT and match cold oracle!
                let view_cp2_2 = driver.state.frontier(run).await?;
                let stats_before = model.prefix_reuse_stats();
                let hot_cp2_2 = model
                    .prepare_step(
                        &view_cp2_2,
                        Preparation::ToolContinuation {
                            attempt: cp2_attempt1,
                        },
                        driver,
                        PrepareStepFor::Dispatch,
                    )
                    .await?;
                let stats_after = model.prefix_reuse_stats();
                assert_eq!(stats_after.prompt_hits, stats_before.prompt_hits + 1);
                assert_eq!(stats_after.wire_hits, stats_before.wire_hits + 1);
                assert_eq!(
                    stats_after.last_prompt_start_after,
                    Some(view_cp2_1.revision)
                );
                assert_eq!(
                    stats_after.last_prompt_covered_through,
                    Some(cp2_covered_rev)
                );
                assert!(view_cp2_1.revision > cp2_covered_rev && cp2_covered_rev > cp1_covered_rev);
                assert_hot_request_matches_cold_oracle(
                    &rig,
                    &view_cp2_2,
                    Preparation::ToolContinuation {
                        attempt: cp2_attempt1,
                    },
                    &hot_cp2_2,
                )
                .await?;
                commit_hot_and_assert_wire_matches_cold(&rig, hot_cp2_2, format).await?;
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            })
            .catch_unwind()
            .await;
            let cleanup = rig.finish().await;
            assert!(cleanup.is_empty(), "{cleanup:?}");
            match outcome {
                Ok(result) => result?,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn post_compaction_prefix_handles_steering_and_background_summary_isolation()
    -> TestResult<()> {
        use maka_agent_engine::{ports::Preparation, preparation::RequestSource};
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint,
        };
        use maka_agent_facts::message::MessageOrigin;
        use maka_agent_state::Change;
        use maka_model::prompt::WireFormat;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let execution = driver.access.execution();
            let run = execution.run_id;

            // Pre-compaction turn + overflow + CP1 adoption.
            let (_, attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            record_accepted_local_tool(&rig, attempt1, "pre-1", "PRE_COMPACTION_PAYLOAD").await?;
            let view_p = driver.state.frontier(run).await?;
            let mut pending_main = model
                .prepare_step(
                    &view_p,
                    Preparation::ToolContinuation { attempt: attempt1 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let pending_prompt = pending_main.prompt.take();
            let pending_body = ContentBlob::json(&pending_main.request)?;
            pending_main.contents.push(pending_body.clone());
            let overflow_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: pending_main.request.step,
                        request: pending_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: overflow_attempt,
                        step: pending_main.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: overflow_attempt,
                        upstream: json!({"fixture": "overflow"}),
                    },
                ],
                pending_main.contents,
            )
            .await?;
            if let Some(prompt) = pending_prompt {
                prompt.close().await?;
            }
            let view_sum = driver.state.frontier(run).await?;
            let mut sum = model
                .prepare_step(
                    &view_sum,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let sum_body = ContentBlob::json(&sum.request)?;
            sum.contents.push(sum_body.clone());
            let bg1 = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: sum.request.step,
                        request: sum_body.reference().clone(),
                        attempt: bg1,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg1,
                        upstream: json!({"fixture": "bg-cp1"}),
                    },
                    Fact::ModelInterrupted {
                        attempt: overflow_attempt,
                        diagnostic: "context_length_exceeded".into(),
                    },
                    Fact::AttemptRecoveryRecorded {
                        attempt: overflow_attempt,
                        recovery: AttemptRecovery::ContextOverflow {
                            observed_output: false,
                        },
                    },
                    Fact::ModelCleanupObserved {
                        attempt: overflow_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                sum.contents,
            )
            .await?;
            rig.finish_model_request(bg1, Some("STABLE_CP1_SUMMARY"))
                .await?;
            let sum_capture: RequestSource = serde_json::from_slice(
                &driver
                    .state
                    .content(run, sum.request.source_capture.clone())
                    .await?,
            )?;
            let baseline = ContentBlob::json(&CompactedContext {
                summary_origin: None,
                source_capture: sum.request.source_capture.clone(),
                checkpoint: ContextCheckpoint {
                    mode: CheckpointMode::PreTurn,
                    covered_through: sum_capture.current.through_sequence,
                    source_digest: sum.request.source_digest.clone(),
                    previous_checkpoint_id: None,
                    summary: CheckpointContent::Text("STABLE_CP1_SUMMARY".into()),
                    summary_step_id: sum.request.step,
                },
                native: None,
            })?;
            rig.append(
                vec![Fact::ContextCompacted {
                    baseline: baseline.reference().clone(),
                }],
                vec![baseline],
            )
            .await?;

            // First Dispatch step after CP1 adoption seeds both caches under CP1.
            let view_cp1_0 = driver.state.frontier(run).await?;
            let hot_cp1_0 = model
                .prepare_step(
                    &view_cp1_0,
                    Preparation::Initial,
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            assert!(model.has_prompt_prefix());
            assert!(model.has_wire_prefix());
            assert!(model.has_launch_cache());
            let (cp1_a0, _) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_cp1_0,
                WireFormat::ChatCompletions,
            )
            .await?;
            record_accepted_local_tool(&rig, cp1_a0, "cp1-0", "CP1_STEP_0").await?;

            // Interleaved background proactive summary while on CP1 must not clobber
            // main-line prompt_prefix, wire, or launch caches.
            let view_bg2 = driver.state.frontier(run).await?;
            let mut sum2 = model
                .prepare_step(
                    &view_bg2,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            assert!(model.has_prompt_prefix());
            assert!(model.has_wire_prefix());
            assert!(
                model.has_launch_cache(),
                "background summary must not clobber main-line launch cache"
            );
            let sum2_body = ContentBlob::json(&sum2.request)?;
            sum2.contents.push(sum2_body.clone());
            let bg2 = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: sum2.request.step,
                        request: sum2_body.reference().clone(),
                        attempt: bg2,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg2,
                        upstream: json!({"fixture": "bg-cp2-running"}),
                    },
                ],
                sum2.contents,
            )
            .await?;

            // Step 2 under CP1 with running bg2: BOTH prompt & wire hit!
            let view_cp1_1 = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_cp1_1 = model
                .prepare_step(
                    &view_cp1_1,
                    Preparation::ToolContinuation { attempt: cp1_a0 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            let (cp1_a1, _) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_cp1_1,
                WireFormat::ChatCompletions,
            )
            .await?;
            record_accepted_local_tool(&rig, cp1_a1, "cp1-1", "CP1_STEP_1").await?;

            // Enqueue steering while on CP1 and deliver it on Step 3.
            let steering_text = "STEERING_MARKER_AFTER_CP1";
            let owner = &driver.owner;
            owner
                .prepare_notification(
                    execution,
                    &owner.return_route(execution).await?,
                    "post-cp1-steering",
                    |_| steering_text.into(),
                    MessageOrigin::SessionCompletion {
                        session_id: session.clone(),
                        message_id: "steered-task".into(),
                    },
                )
                .await?
                .ok_or("steering notification was not queued")?;
            let view_steer = driver.state.frontier(run).await?;
            let mut hot_steer = model
                .prepare_step(
                    &view_steer,
                    Preparation::ToolContinuation { attempt: cp1_a1 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let steer_prompt = hot_steer.prompt.take();
            let steer_body = ContentBlob::json(&hot_steer.request)?;
            hot_steer.contents.push(steer_body.clone());
            let steer_step = hot_steer.request.step;
            let steer_attempt = ModelAttemptId::new();
            driver
                .state
                .append_steering(
                    driver.access.claim(),
                    (&view_steer).into(),
                    vec![
                        Change::new(
                            Fact::StepPrepared {
                                step: steer_step,
                                request: steer_body.reference().clone(),
                                adjudications: vec![],
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared {
                                attempt: steer_attempt,
                                step: steer_step,
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt: steer_attempt,
                                upstream: json!({"fixture": "steered-step"}),
                            },
                            at(),
                        ),
                    ],
                    hot_steer.contents,
                    hot_steer
                        .steering
                        .ok_or("steering was not prepared for delivery")?,
                )
                .await?;
            if let Some(prompt) = steer_prompt {
                prompt.close().await?;
            }
            record_accepted_local_tool(&rig, steer_attempt, "cp1-steer", "CP1_AFTER_STEER").await?;

            // Step 4 after steering: prompt prefix hits, includes steering, matches cold oracle,
            // and re-seeds wire prefix for Step 5.
            let view_after_steer = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_after_steer = model
                .prepare_step(
                    &view_after_steer,
                    Preparation::ToolContinuation {
                        attempt: steer_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert!(model.has_wire_prefix());
            let (cp1_a3, items_after_steer) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_after_steer,
                WireFormat::ChatCompletions,
            )
            .await?;
            let joined_after_steer = items_after_steer
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            assert!(joined_after_steer.contains("STABLE_CP1_SUMMARY"));
            assert!(joined_after_steer.contains(steering_text));
            assert!(joined_after_steer.contains("CP1_AFTER_STEER"));
            assert!(!joined_after_steer.contains("PRE_COMPACTION_PAYLOAD"));
            record_accepted_local_tool(&rig, cp1_a3, "cp1-final", "CP1_FINAL_PAYLOAD").await?;

            // Step 5: BOTH prompt prefix AND wire prefix hit cleanly after steering + cold equivalence!
            let view_final = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_final = model
                .prepare_step(
                    &view_final,
                    Preparation::ToolContinuation { attempt: cp1_a3 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            assert_hot_request_matches_cold_oracle(
                &rig,
                &view_final,
                Preparation::ToolContinuation { attempt: cp1_a3 },
                &hot_final,
            )
            .await?;
            commit_hot_and_assert_wire_matches_cold(&rig, hot_final, WireFormat::ChatCompletions)
                .await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_summary_start_model_does_not_steal_main_fast_launch() -> TestResult<()> {
        use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
        use std::sync::atomic::AtomicUsize;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let posts = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
        let server = serve(listener, posts.clone(), None).await?;
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let run = driver.access.execution().run_id;

            // Step 1 -> tool 1 accepted so a background summary has logical messages to summarize.
            let (_, attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            record_accepted_local_tool(&rig, attempt1, "call-1", "payload-1").await?;

            // Prepare Main Step 2 (Dispatch) -> populates replay_cache.launch for Main Step 2!
            let view_main = driver.state.frontier(run).await?;
            let mut main2 = model
                .prepare_step(
                    &view_main,
                    Preparation::ToolContinuation { attempt: attempt1 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            assert!(model.has_launch_cache());
            let main2_prompt = main2.prompt.take();
            let main2_body = ContentBlob::json(&main2.request)?;
            main2.contents.push(main2_body.clone());
            let main2_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: main2.request.step,
                        request: main2_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: main2_attempt,
                        step: main2.request.step,
                    },
                ],
                main2.contents,
            )
            .await?;
            if let Some(prompt) = main2_prompt {
                prompt.close().await?;
            }

            // Prepare and commit background Summary so Engine::drive prioritizes starting the
            // background Summary BEFORE Main Step 2.
            let view_sum = driver.state.frontier(run).await?;
            let mut sum = model
                .prepare_step(
                    &view_sum,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            assert!(
                model.has_launch_cache(),
                "Preparation::Summary must not overwrite Main launch cache"
            );
            let sum_body = ContentBlob::json(&sum.request)?;
            sum.contents.push(sum_body.clone());
            let bg_attempt = ModelAttemptId::new();
            rig.append(
                vec![Fact::ProactiveSummaryPrepared {
                    step: sum.request.step,
                    request: sum_body.reference().clone(),
                    attempt: bg_attempt,
                }],
                sum.contents,
            )
            .await?;

            // Drive the real Engine: background summary starts first via start_model, then Main
            // Step 2 starts via start_model and must still hit its cached fast launch!
            let engine = Engine::new(driver.state.clone());
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                match engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?
                {
                    DriverExit::Waiting { .. } => changes.changed().await?,
                    DriverExit::Terminal {
                        terminal: Terminal::Completed,
                        ..
                    } => break,
                    other => {
                        return Err(format!("unexpected exit: {other:?}").into());
                    }
                }
            }
            assert!(
                posts.load(Ordering::SeqCst) >= 2,
                "expected both background Summary and Main Step 2 to execute via start_model"
            );
            assert_eq!(
                model.prefix_reuse_stats().fast_launch_hits,
                1,
                "Main Step 2 must still consume its cached fast launch after background Summary start_model"
            );
            assert!(!model.has_launch_cache());
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result??,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prefix_resumes_after_compaction_following_historical_risk_adjudication()
    -> TestResult<()> {
        use maka_agent_engine::{
            ports::{CompactionAdoption, Preparation},
            preparation::RequestSource,
        };
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint, SummaryOrigin,
        };
        use maka_agent_state::Change;
        use maka_model::prompt::WireFormat;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let run = driver.access.execution().run_id;

            // Step 1 -> record a historical RiskAdjudicated + adjudicated replan StepPrepared.
            let (orig_step, orig_attempt, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            rig.finish_model_request(orig_attempt, None).await?;
            let view_block = driver.state.frontier(run).await?;
            let blocker = BlockerId::new();
            rig.append(
                vec![
                    Fact::Blocked {
                        blocker,
                        reason: BlockerKind::UnsupportedProtocol {
                            protocol: "test-replan".into(),
                            version: 1,
                        },
                    },
                    Fact::RiskAdjudicated {
                        blocker,
                        decision: RiskDecision::AuthorizeReplan {
                            evidence: view_block.spec.input.clone(),
                        },
                        scope: RiskActionScope::ModelReplan {
                            attempt: orig_attempt,
                            base_step: orig_step.step,
                        },
                    },
                ],
                vec![],
            )
            .await?;
            let view_replan = driver.state.frontier(run).await?;
            let mut replan_step = model
                .prepare_step(
                    &view_replan,
                    Preparation::Initial,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            replan_step.request.projection = None;
            replan_step.request.adjudications = vec![AdjudicationBasis {
                blocker,
                evidence: view_block.spec.input.clone(),
            }];
            let replan_body = ContentBlob::json(&replan_step.request)?;
            replan_step.contents.push(replan_body.clone());
            let replan_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: replan_step.request.step,
                        request: replan_body.reference().clone(),
                        adjudications: vec![blocker],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: replan_attempt,
                        step: replan_step.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: replan_attempt,
                        upstream: json!({"fixture": "replan-main"}),
                    },
                ],
                replan_step.contents,
            )
            .await?;
            record_accepted_local_tool(&rig, replan_attempt, "replan-call", "BEFORE_CP_B").await?;

            // Confirm historical risk adjudication exists in durable history while active replans are empty.
            let cut_now = model.history.capture().await?;
            assert!(model.history.has_risk_adjudication(&cut_now, run).await?);
            assert!(driver.state.frontier(run).await?.replans.is_empty());

            // Pending Main step -> no-output ContextOverflow -> background summary -> real AdoptCompaction CP B.
            let view_pending = driver.state.frontier(run).await?;
            let mut pending_main = model
                .prepare_step(
                    &view_pending,
                    Preparation::ToolContinuation {
                        attempt: replan_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let pending_prompt = pending_main.prompt.take();
            let pending_body = ContentBlob::json(&pending_main.request)?;
            pending_main.contents.push(pending_body.clone());
            let overflow_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: pending_main.request.step,
                        request: pending_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: overflow_attempt,
                        step: pending_main.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: overflow_attempt,
                        upstream: json!({"fixture": "overflow-after-risk"}),
                    },
                ],
                pending_main.contents,
            )
            .await?;
            if let Some(prompt) = pending_prompt {
                prompt.close().await?;
            }

            let view_sum = driver.state.frontier(run).await?;
            let mut sum = model
                .prepare_step(
                    &view_sum,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let sum_body = ContentBlob::json(&sum.request)?;
            sum.contents.push(sum_body.clone());
            let bg = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: sum.request.step,
                        request: sum_body.reference().clone(),
                        attempt: bg,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg,
                        upstream: json!({"fixture": "bg-cp-b"}),
                    },
                    Fact::ModelInterrupted {
                        attempt: overflow_attempt,
                        diagnostic: "context_length_exceeded".into(),
                    },
                    Fact::AttemptRecoveryRecorded {
                        attempt: overflow_attempt,
                        recovery: AttemptRecovery::ContextOverflow {
                            observed_output: false,
                        },
                    },
                    Fact::ModelCleanupObserved {
                        attempt: overflow_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                sum.contents,
            )
            .await?;
            rig.finish_model_request(bg, Some("CHECKPOINT_B_AFTER_RISK"))
                .await?;

            let sum_capture: RequestSource = serde_json::from_slice(
                &driver
                    .state
                    .content(run, sum.request.source_capture.clone())
                    .await?,
            )?;
            let material = CompactedContext {
                summary_origin: None,
                source_capture: sum.request.source_capture.clone(),
                checkpoint: ContextCheckpoint {
                    mode: CheckpointMode::PreTurn,
                    covered_through: sum_capture.current.through_sequence,
                    source_digest: sum.request.source_digest.clone(),
                    previous_checkpoint_id: None,
                    summary: CheckpointContent::Text("CHECKPOINT_B_AFTER_RISK".into()),
                    summary_step_id: sum.request.step,
                },
                native: None,
            };
            let baseline = ContentBlob::json(&material)?;
            let checkpoint_change = Change::new(
                Fact::ContextCompacted {
                    baseline: baseline.reference().clone(),
                },
                at(),
            );
            let view_adopt = driver.state.frontier(run).await?;
            let mut adopted = model
                .prepare_step(
                    &view_adopt,
                    Preparation::AdoptCompaction(Box::new(CompactionAdoption {
                        origin: SummaryOrigin { run, attempt: bg },
                        checkpoint: checkpoint_change.id,
                        baseline: baseline.reference().clone(),
                        material,
                    })),
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let adopted_body = ContentBlob::json(&adopted.request)?;
            adopted.contents.push(adopted_body.clone());
            adopted.contents.push(baseline);
            let adopted_attempt = ModelAttemptId::new();
            driver
                .state
                .append(
                    driver.access.claim(),
                    (&view_adopt).into(),
                    vec![
                        checkpoint_change,
                        Change::new(
                            Fact::StepPrepared {
                                step: adopted.request.step,
                                request: adopted_body.reference().clone(),
                                adjudications: vec![],
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared {
                                attempt: adopted_attempt,
                                step: adopted.request.step,
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt: adopted_attempt,
                                upstream: json!({"fixture": "adopted-cp-b"}),
                            },
                            at(),
                        ),
                    ],
                    adopted.contents,
                )
                .await?;
            record_accepted_local_tool(&rig, adopted_attempt, "cp-b-0", "AFTER_CP_B_0").await?;

            // First ToolContinuation under CP B: hits both prompt & wire despite historical risk_adjudicated!
            let view_b1 = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_b1 = model
                .prepare_step(
                    &view_b1,
                    Preparation::ToolContinuation {
                        attempt: adopted_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            let (attempt_b1, items_b1) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot_b1, WireFormat::ChatCompletions)
                    .await?;
            let joined_b1 = items_b1
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined_b1.contains("CHECKPOINT_B_AFTER_RISK"));
            assert!(joined_b1.contains("AFTER_CP_B_0"));
            assert!(!joined_b1.contains("BEFORE_CP_B"));
            record_accepted_local_tool(&rig, attempt_b1, "cp-b-1", "AFTER_CP_B_1").await?;

            // Second ToolContinuation under CP B: ALSO hits both prompt & wire + matches cold oracle!
            let view_b2 = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_b2 = model
                .prepare_step(
                    &view_b2,
                    Preparation::ToolContinuation {
                        attempt: attempt_b1,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            assert_eq!(s_after.last_prompt_start_after, Some(view_b1.revision));
            assert_hot_request_matches_cold_oracle(
                &rig,
                &view_b2,
                Preparation::ToolContinuation {
                    attempt: attempt_b1,
                },
                &hot_b2,
            )
            .await?;
            commit_hot_and_assert_wire_matches_cold(&rig, hot_b2, WireFormat::ChatCompletions)
                .await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopt_compaction_first_continuation_drops_one_shot_cue_and_matches_cold_oracle()
    -> TestResult<()> {
        use maka_agent_engine::{
            ports::{CompactionAdoption, Preparation},
            preparation::RequestSource,
        };
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint, SummaryOrigin,
        };
        use maka_agent_state::Change;
        use maka_model::prompt::WireFormat;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let run = driver.access.execution().run_id;

            // Step 1 -> tool 1 accepted so summary has logical history.
            let (_, attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            record_accepted_local_tool(&rig, attempt1, "call-1", "PRE_CUE_HISTORY").await?;

            // Step 2: closes with finishReason=length and zero emitted parts/tools, so Step 3
            // appends a one-shot length_limit_no_output_cue user message to its frozen prompt.
            let view2 = driver.state.frontier(run).await?;
            let hot2 = model
                .prepare_step(
                    &view2,
                    Preparation::ToolContinuation { attempt: attempt1 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let (attempt2, _) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot2, WireFormat::ChatCompletions)
                    .await?;
            rig.append(
                vec![
                    Fact::ModelClosed {
                        attempt: attempt2,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: json!({"finishReason": "length"}),
                    },
                    Fact::ModelCleanupObserved {
                        attempt: attempt2,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![],
            )
            .await?;

            // Step 3 (pending Main): includes the temporary one-shot cue, then hits no-output overflow.
            let view3 = driver.state.frontier(run).await?;
            let mut pending_main = model
                .prepare_step(
                    &view3,
                    Preparation::ToolContinuation { attempt: attempt2 },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let pending_prompt = pending_main.prompt.take().ok_or("missing pending prompt")?;
            let pending_wire = pending_prompt
                .model()
                .wire(WireFormat::ChatCompletions)
                .ok_or("missing pending wire")?
                .clone();
            let pending_items = read_wire_items(pending_wire.source).await?;
            let pending_joined = pending_items
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join("\n");
            let cue_text = maka_agent_facts::i18n::driver::length_limit_no_output_cue(Language::EN);
            assert!(
                pending_joined.contains(cue_text),
                "pending Main must contain the one-shot length-limit continuation cue"
            );
            let pending_body = ContentBlob::json(&pending_main.request)?;
            pending_main.contents.push(pending_body.clone());
            let overflow_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: pending_main.request.step,
                        request: pending_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: overflow_attempt,
                        step: pending_main.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: overflow_attempt,
                        upstream: json!({"fixture": "overflow-with-cue"}),
                    },
                ],
                pending_main.contents,
            )
            .await?;
            pending_prompt.close().await?;

            // Background summary succeeds -> AdoptCompaction replaces Step 3.
            let view_sum = driver.state.frontier(run).await?;
            let mut sum = model
                .prepare_step(
                    &view_sum,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let sum_body = ContentBlob::json(&sum.request)?;
            sum.contents.push(sum_body.clone());
            let bg = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: sum.request.step,
                        request: sum_body.reference().clone(),
                        attempt: bg,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg,
                        upstream: json!({"fixture": "bg-cue-summary"}),
                    },
                    Fact::ModelInterrupted {
                        attempt: overflow_attempt,
                        diagnostic: "context_length_exceeded".into(),
                    },
                    Fact::AttemptRecoveryRecorded {
                        attempt: overflow_attempt,
                        recovery: AttemptRecovery::ContextOverflow {
                            observed_output: false,
                        },
                    },
                    Fact::ModelCleanupObserved {
                        attempt: overflow_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                sum.contents,
            )
            .await?;
            rig.finish_model_request(bg, Some("CHECKPOINT_WITHOUT_CUE"))
                .await?;

            let sum_capture: RequestSource = serde_json::from_slice(
                &driver
                    .state
                    .content(run, sum.request.source_capture.clone())
                    .await?,
            )?;
            let material = CompactedContext {
                summary_origin: None,
                source_capture: sum.request.source_capture.clone(),
                checkpoint: ContextCheckpoint {
                    mode: CheckpointMode::PreTurn,
                    covered_through: sum_capture.current.through_sequence,
                    source_digest: sum.request.source_digest.clone(),
                    previous_checkpoint_id: None,
                    summary: CheckpointContent::Text("CHECKPOINT_WITHOUT_CUE".into()),
                    summary_step_id: sum.request.step,
                },
                native: None,
            };
            let baseline = ContentBlob::json(&material)?;
            let checkpoint_change = Change::new(
                Fact::ContextCompacted {
                    baseline: baseline.reference().clone(),
                },
                at(),
            );
            let view_adopt = driver.state.frontier(run).await?;
            let mut adopted = model
                .prepare_step(
                    &view_adopt,
                    Preparation::AdoptCompaction(Box::new(CompactionAdoption {
                        origin: SummaryOrigin { run, attempt: bg },
                        checkpoint: checkpoint_change.id,
                        baseline: baseline.reference().clone(),
                        material,
                    })),
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let adopted_body = ContentBlob::json(&adopted.request)?;
            adopted.contents.push(adopted_body.clone());
            adopted.contents.push(baseline);
            let adopted_attempt = ModelAttemptId::new();
            driver
                .state
                .append(
                    driver.access.claim(),
                    (&view_adopt).into(),
                    vec![
                        checkpoint_change,
                        Change::new(
                            Fact::StepPrepared {
                                step: adopted.request.step,
                                request: adopted_body.reference().clone(),
                                adjudications: vec![],
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared {
                                attempt: adopted_attempt,
                                step: adopted.request.step,
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt: adopted_attempt,
                                upstream: json!({"fixture": "adopted-after-cue"}),
                            },
                            at(),
                        ),
                    ],
                    adopted.contents,
                )
                .await?;
            record_accepted_local_tool(&rig, adopted_attempt, "after-cue", "CLEAN_CONTINUATION")
                .await?;

            // First ToolContinuation after AdoptCompaction: prompt prefix HITS from real semantic
            // replay (no leaked one-shot cue!), wire safely rebuilds without the cue, and the full
            // request + wire match a cold full rebuild bit-for-bit!
            let view_first = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_first = model
                .prepare_step(
                    &view_first,
                    Preparation::ToolContinuation {
                        attempt: adopted_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(
                s_after.prompt_hits,
                s_before.prompt_hits + 1,
                "first ToolContinuation must hit semantic prompt prefix"
            );
            assert_eq!(s_after.prompt_misses, s_before.prompt_misses);
            assert_hot_request_matches_cold_oracle(
                &rig,
                &view_first,
                Preparation::ToolContinuation {
                    attempt: adopted_attempt,
                },
                &hot_first,
            )
            .await?;
            let (_, items_first) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_first,
                WireFormat::ChatCompletions,
            )
            .await?;
            let joined_first = items_first
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined_first.contains("CHECKPOINT_WITHOUT_CUE"));
            assert!(joined_first.contains("CLEAN_CONTINUATION"));
            assert!(
                !joined_first.contains(cue_text),
                "one-shot continuation cue from replaced Step 3 must not leak into next continuation"
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopt_compaction_does_not_deadlock_under_tight_staging_budget() -> TestResult<()> {
        use maka_agent_engine::{
            ports::{CompactionAdoption, Preparation},
            preparation::{PromptBuilder, RequestSource},
        };
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint, SummaryOrigin,
        };
        use maka_model::prompt::WireFormat;
        use std::time::Duration;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let run = driver.access.execution().run_id;

            let (_, attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            record_accepted_local_tool(&rig, attempt1, "pre-1", "TIGHT_STAGING_PRE").await?;

            // Step 2 (pending Main) starts, background summary runs in parallel, then Step 2
            // overflows with zero output so AdoptCompaction is legal.
            let view2 = driver.state.frontier(run).await?;
            let mut step2 = model
                .prepare_step(
                    &view2,
                    Preparation::ToolContinuation { attempt: attempt1 },
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let step2_body = ContentBlob::json(&step2.request)?;
            step2.contents.push(step2_body.clone());
            let overflow_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: step2.request.step,
                        request: step2_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: overflow_attempt,
                        step: step2.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: overflow_attempt,
                        upstream: json!({"fixture": "tight-staging-overflow"}),
                    },
                ],
                step2.contents,
            )
            .await?;

            let view_sum = driver.state.frontier(run).await?;
            let mut sum = model
                .prepare_step(
                    &view_sum,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let sum_body = ContentBlob::json(&sum.request)?;
            sum.contents.push(sum_body.clone());
            let bg = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: sum.request.step,
                        request: sum_body.reference().clone(),
                        attempt: bg,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg,
                        upstream: json!({"fixture": "tight-staging-summary"}),
                    },
                    Fact::ModelInterrupted {
                        attempt: overflow_attempt,
                        diagnostic: "context_length_exceeded".into(),
                    },
                    Fact::AttemptRecoveryRecorded {
                        attempt: overflow_attempt,
                        recovery: AttemptRecovery::ContextOverflow {
                            observed_output: false,
                        },
                    },
                    Fact::ModelCleanupObserved {
                        attempt: overflow_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                sum.contents,
            )
            .await?;
            rig.finish_model_request(bg, Some("TIGHT_STAGING_CP"))
                .await?;

            let sum_capture: RequestSource = serde_json::from_slice(
                &driver
                    .state
                    .content(run, sum.request.source_capture.clone())
                    .await?,
            )?;
            let material = CompactedContext {
                summary_origin: None,
                source_capture: sum.request.source_capture.clone(),
                checkpoint: ContextCheckpoint {
                    mode: CheckpointMode::PreTurn,
                    covered_through: sum_capture.current.through_sequence,
                    source_digest: sum.request.source_digest.clone(),
                    previous_checkpoint_id: None,
                    summary: CheckpointContent::Text("TIGHT_STAGING_CP".into()),
                    summary_step_id: sum.request.step,
                },
                native: None,
            };
            let baseline = ContentBlob::json(&material)?;
            let checkpoint_change = Change::new(
                Fact::ContextCompacted {
                    baseline: baseline.reference().clone(),
                },
                at(),
            );

            // Calibrate staging headroom so exactly two concurrent PromptBuilders (+ small
            // snapshot margin, strictly less than a 3rd PromptBuilder) fit in the pool.
            // Holding original + builder + a nested PromptBuilder::new would self-deadlock.
            let resources = model.resources.clone();
            let io = maka_agent_engine::preparation::PreparationIo::new(
                &rig.lease.as_ref().unwrap().store(),
            )?;
            let stop = CancellationToken::new();
            let mut drained = vec![
                resources
                    .reserve_staging(resources.policy().staging_bytes * 7 / 8)
                    .await?,
            ];
            let b1 = PromptBuilder::new(io.clone(), resources.clone(), &stop).await?;
            let b2 = PromptBuilder::new(io.clone(), resources.clone(), &stop).await?;
            let margin = resources.reserve_staging(4 * 1024).await?;
            let mut chunk = resources.policy().staging_bytes / 8;
            while chunk >= 256 {
                while let Some(permit) = resources.try_reserve_staging(chunk)? {
                    drained.push(permit);
                }
                chunk /= 2;
            }
            drop(margin);
            b2.close().await?;
            drop(b2);
            b1.close().await?;
            drop(b1);

            // Prove a 3rd concurrent PromptBuilder cannot fit under this tight budget.
            let probe1 = PromptBuilder::try_new(io.clone(), resources.clone(), &stop)
                .await?
                .ok_or("first builder slot must fit")?;
            let probe2 = PromptBuilder::try_new(io.clone(), resources.clone(), &stop)
                .await?
                .ok_or("second builder slot must fit")?;
            assert!(
                PromptBuilder::try_new(io.clone(), resources.clone(), &stop)
                    .await?
                    .is_none(),
                "third concurrent PromptBuilder must not fit in the remaining staging budget"
            );
            probe2.close().await?;
            drop(probe2);
            probe1.close().await?;
            drop(probe1);

            let view_adopt = driver.state.frontier(run).await?;
            let mut adopted = tokio::time::timeout(
                Duration::from_secs(5),
                model.prepare_step(
                    &view_adopt,
                    Preparation::AdoptCompaction(Box::new(CompactionAdoption {
                        origin: SummaryOrigin { run, attempt: bg },
                        checkpoint: checkpoint_change.id,
                        baseline: baseline.reference().clone(),
                        material,
                    })),
                    driver,
                    PrepareStepFor::Publication,
                ),
            )
            .await
            .map_err(|_| "AdoptCompaction deadlocked on staging semaphore")??;
            drop(drained);

            let adopted_body = ContentBlob::json(&adopted.request)?;
            adopted.contents.push(adopted_body.clone());
            adopted.contents.push(baseline);
            let adopted_attempt = ModelAttemptId::new();
            driver
                .state
                .append(
                    driver.access.claim(),
                    (&view_adopt).into(),
                    vec![
                        checkpoint_change,
                        Change::new(
                            Fact::StepPrepared {
                                step: adopted.request.step,
                                request: adopted_body.reference().clone(),
                                adjudications: vec![],
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared {
                                attempt: adopted_attempt,
                                step: adopted.request.step,
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt: adopted_attempt,
                                upstream: json!({"fixture": "tight-staging-adopted"}),
                            },
                            at(),
                        ),
                    ],
                    adopted.contents,
                )
                .await?;
            record_accepted_local_tool(&rig, adopted_attempt, "after-tight", "AFTER_TIGHT_STAGING")
                .await?;

            // First ToolContinuation after tight-staging adoption matches cold oracle and
            // re-seeds the prefix cleanly once staging pressure eases.
            let view_next = driver.state.frontier(run).await?;
            let hot_next = model
                .prepare_step(
                    &view_next,
                    Preparation::ToolContinuation {
                        attempt: adopted_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let (next_attempt, _) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_next,
                WireFormat::ChatCompletions,
            )
            .await?;
            record_accepted_local_tool(&rig, next_attempt, "after-tight-2", "AFTER_TIGHT_STEP2")
                .await?;

            let view_after = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_after = model
                .prepare_step(
                    &view_after,
                    Preparation::ToolContinuation {
                        attempt: next_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            assert_hot_request_matches_cold_oracle(
                &rig,
                &view_after,
                Preparation::ToolContinuation {
                    attempt: next_attempt,
                },
                &hot_after,
            )
            .await?;
            commit_hot_and_assert_wire_matches_cold(&rig, hot_after, WireFormat::ChatCompletions)
                .await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopt_compaction_first_continuation_preserves_retired_reasoning_only_attempt()
    -> TestResult<()> {
        use maka_agent_engine::{
            ports::{CompactionAdoption, Preparation},
            preparation::RequestSource,
        };
        use maka_agent_facts::context::{
            CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint, SummaryOrigin,
        };
        use maka_agent_facts::message::MessageOrigin;
        use maka_agent_facts::model::{ModelPart, TextKind};
        use maka_model::prompt::WireFormat;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;
            let execution = driver.access.execution();
            let run = execution.run_id;

            // Step 1 + tool result covered by background summary.
            let (_, attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            record_accepted_local_tool(&rig, attempt1, "pre-1", "BEFORE_REASONING_CP").await?;

            // Step 2 starts first; background summary runs in parallel (so its covered_through
            // precedes Step 2's reasoning observation). Then Step 2 emits only Thinking and closes
            // with Outcome::Success + finishReason=stop. replay.rs only keeps this if view.attempts
            // contains its closed Success record.
            let reasoning_marker = "RETIRED_REASONING_ONLY_MARKER";
            let view2 = driver.state.frontier(run).await?;
            let mut step2 = model
                .prepare_step(
                    &view2,
                    Preparation::ToolContinuation { attempt: attempt1 },
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let step2_body = ContentBlob::json(&step2.request)?;
            step2.contents.push(step2_body.clone());
            let reasoning_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: step2.request.step,
                        request: step2_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: reasoning_attempt,
                        step: step2.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: reasoning_attempt,
                        upstream: json!({"fixture": "reasoning-only-step"}),
                    },
                ],
                step2.contents,
            )
            .await?;

            // Prepare background summary covering Step 1 only (before reasoning_attempt emits).
            let view_sum = driver.state.frontier(run).await?;
            let mut sum = model
                .prepare_step(
                    &view_sum,
                    Preparation::Summary,
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let sum_body = ContentBlob::json(&sum.request)?;
            sum.contents.push(sum_body.clone());
            let bg = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::ProactiveSummaryPrepared {
                        step: sum.request.step,
                        request: sum_body.reference().clone(),
                        attempt: bg,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: bg,
                        upstream: json!({"fixture": "summary-before-reasoning"}),
                    },
                ],
                sum.contents,
            )
            .await?;
            rig.finish_model_request(bg, Some("CHECKPOINT_BEFORE_REASONING"))
                .await?;

            // Now reasoning_attempt emits reasoning only and closes cleanly after covered_through.
            rig.append(
                vec![
                    Fact::ModelObserved {
                        attempt: reasoning_attempt,
                        index: 0,
                        part: ModelPart::Text {
                            text_kind: TextKind::Thinking,
                            text: reasoning_marker.into(),
                            provider_options: None,
                        },
                        continuation: None,
                    },
                    Fact::ModelClosed {
                        attempt: reasoning_attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: json!({"finishReason": "stop"}),
                    },
                    Fact::ModelCleanupObserved {
                        attempt: reasoning_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                vec![],
            )
            .await?;

            // Deliver steering on Step 3 so reasoning_attempt retires from the sparse frontier.
            let owner = &driver.owner;
            owner
                .prepare_notification(
                    execution,
                    &owner.return_route(execution).await?,
                    "after-reasoning-steering",
                    |_| "STEERING_AFTER_REASONING".into(),
                    MessageOrigin::SessionCompletion {
                        session_id: session.clone(),
                        message_id: "steer-after-reasoning".into(),
                    },
                )
                .await?
                .ok_or("steering was not queued")?;
            let view3 = driver.state.frontier(run).await?;
            let mut step3 = model
                .prepare_step(
                    &view3,
                    Preparation::Steering {
                        attempt: reasoning_attempt,
                    },
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let step3_body = ContentBlob::json(&step3.request)?;
            step3.contents.push(step3_body.clone());
            let attempt3 = ModelAttemptId::new();
            driver
                .state
                .append_steering(
                    driver.access.claim(),
                    (&view3).into(),
                    vec![
                        Change::new(
                            Fact::StepPrepared {
                                step: step3.request.step,
                                request: step3_body.reference().clone(),
                                adjudications: vec![],
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared {
                                attempt: attempt3,
                                step: step3.request.step,
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt: attempt3,
                                upstream: json!({"fixture": "step3-after-reasoning"}),
                            },
                            at(),
                        ),
                    ],
                    step3.contents,
                    step3.steering.ok_or("steering not consumed")?,
                )
                .await?;
            record_accepted_local_tool(&rig, attempt3, "tail-1", "TAIL_AFTER_REASONING").await?;

            // Step 4 overflows with zero output; reasoning_attempt is now retired from sparse frontier.
            let view4 = driver.state.frontier(run).await?;
            let mut step4 = model
                .prepare_step(
                    &view4,
                    Preparation::ToolContinuation { attempt: attempt3 },
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let step4_body = ContentBlob::json(&step4.request)?;
            step4.contents.push(step4_body.clone());
            let overflow_attempt = ModelAttemptId::new();
            rig.append(
                vec![
                    Fact::StepPrepared {
                        step: step4.request.step,
                        request: step4_body.reference().clone(),
                        adjudications: vec![],
                    },
                    Fact::ModelAttemptPrepared {
                        attempt: overflow_attempt,
                        step: step4.request.step,
                    },
                    Fact::ModelAttemptAdmitted {
                        attempt: overflow_attempt,
                        upstream: json!({"fixture": "step4-overflow"}),
                    },
                    Fact::ModelInterrupted {
                        attempt: overflow_attempt,
                        diagnostic: "context_length_exceeded".into(),
                    },
                    Fact::AttemptRecoveryRecorded {
                        attempt: overflow_attempt,
                        recovery: AttemptRecovery::ContextOverflow {
                            observed_output: false,
                        },
                    },
                    Fact::ModelCleanupObserved {
                        attempt: overflow_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                ],
                step4.contents,
            )
            .await?;

            let view_adopt = driver.state.frontier(run).await?;
            assert!(
                !view_adopt.attempts.contains_key(&reasoning_attempt),
                "reasoning-only attempt must have exited the live sparse frontier before adoption"
            );

            let sum_capture: RequestSource = serde_json::from_slice(
                &driver
                    .state
                    .content(run, sum.request.source_capture.clone())
                    .await?,
            )?;
            let material = CompactedContext {
                summary_origin: None,
                source_capture: sum.request.source_capture.clone(),
                checkpoint: ContextCheckpoint {
                    mode: CheckpointMode::PreTurn,
                    covered_through: sum_capture.current.through_sequence,
                    source_digest: sum.request.source_digest.clone(),
                    previous_checkpoint_id: None,
                    summary: CheckpointContent::Text("CHECKPOINT_BEFORE_REASONING".into()),
                    summary_step_id: sum.request.step,
                },
                native: None,
            };
            let baseline = ContentBlob::json(&material)?;
            let checkpoint_change = Change::new(
                Fact::ContextCompacted {
                    baseline: baseline.reference().clone(),
                },
                at(),
            );
            let mut adopted = model
                .prepare_step(
                    &view_adopt,
                    Preparation::AdoptCompaction(Box::new(CompactionAdoption {
                        origin: SummaryOrigin { run, attempt: bg },
                        checkpoint: checkpoint_change.id,
                        baseline: baseline.reference().clone(),
                        material,
                    })),
                    driver,
                    PrepareStepFor::Publication,
                )
                .await?;
            let adopted_body = ContentBlob::json(&adopted.request)?;
            adopted.contents.push(adopted_body.clone());
            adopted.contents.push(baseline);
            let adopted_attempt = ModelAttemptId::new();
            driver
                .state
                .append(
                    driver.access.claim(),
                    (&view_adopt).into(),
                    vec![
                        checkpoint_change,
                        Change::new(
                            Fact::StepPrepared {
                                step: adopted.request.step,
                                request: adopted_body.reference().clone(),
                                adjudications: vec![],
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptPrepared {
                                attempt: adopted_attempt,
                                step: adopted.request.step,
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::ModelAttemptAdmitted {
                                attempt: adopted_attempt,
                                upstream: json!({"fixture": "adopted-with-reasoning"}),
                            },
                            at(),
                        ),
                    ],
                    adopted.contents,
                )
                .await?;
            record_accepted_local_tool(
                &rig,
                adopted_attempt,
                "after-reasoning",
                "AFTER_REASONING_ADOPT",
            )
            .await?;

            // First ToolContinuation after adoption must hit both prompt and wire prefixes,
            // retain the retired reasoning-only turn, and match cold oracle byte-for-byte.
            let view_first = driver.state.frontier(run).await?;
            let s_before = model.prefix_reuse_stats();
            let hot_first = model
                .prepare_step(
                    &view_first,
                    Preparation::ToolContinuation {
                        attempt: adopted_attempt,
                    },
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s_after = model.prefix_reuse_stats();
            assert_eq!(s_after.prompt_hits, s_before.prompt_hits + 1);
            assert_eq!(s_after.prompt_misses, s_before.prompt_misses);
            assert_eq!(s_after.wire_hits, s_before.wire_hits + 1);
            assert_hot_request_matches_cold_oracle(
                &rig,
                &view_first,
                Preparation::ToolContinuation {
                    attempt: adopted_attempt,
                },
                &hot_first,
            )
            .await?;
            let (_, items_first) = commit_hot_and_assert_wire_matches_cold(
                &rig,
                hot_first,
                WireFormat::ChatCompletions,
            )
            .await?;
            let joined_first = items_first
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            assert!(joined_first.contains("CHECKPOINT_BEFORE_REASONING"));
            assert!(
                joined_first.contains(reasoning_marker),
                "first ToolContinuation after adoption must retain retired reasoning-only attempt"
            );
            assert!(joined_first.contains("AFTER_REASONING_ADOPT"));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interrupted_empty_model_stream_retries_the_same_run() -> TestResult<()> {
        let mut rig = Rig::new()?;
        let session = rig
            .start_configured(Some(replay_observation), |_| {})
            .await?;
        rig.assemble_model(
            &session,
            Budget {
                tokens: None,
                retries: 1,
                deadline: None,
            },
            false,
        )
        .await?;
        let (requests, mut received) = tokio::sync::mpsc::channel(4);
        let wire = serve_replay(
            tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?,
            Arc::default(),
            requests,
            FirstResponse::Hold,
        )
        .await?;
        let driver = rig.driver.as_ref().ok_or("test driver missing")?.clone();
        let run = driver.access.execution().run_id;
        let cancel = CancellationToken::new();
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            let drive = async {
                let engine = maka_agent_engine::Engine::new(driver.state.clone());
                loop {
                    let exit = engine
                        .drive(
                            driver.access.claim().clone(),
                            driver.clone(),
                            cancel.clone(),
                        )
                        .await?;
                    if !matches!(exit, maka_agent_engine::DriverExit::Waiting { .. }) {
                        return Ok::<_, RunError>(exit);
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            let interrupt = async {
                received.recv().await.ok_or("original request missing")?;
                let first = driver
                    .state
                    .frontier(run)
                    .await?
                    .current_attempt
                    .ok_or("original attempt missing")?;
                driver.model()?.cancel_model(run, first).await?;
                Ok::<_, Box<dyn Error + Send + Sync>>(first)
            };
            let (exit, first) = tokio::join!(drive, interrupt);
            let view = driver.state.frontier(run).await?;
            let first = first?;
            let last = view.current_attempt.ok_or("retry attempt missing")?;
            let exit = exit?;
            assert!(
                matches!(
                    exit,
                    maka_agent_engine::DriverExit::Terminal {
                        terminal: Terminal::Completed,
                        ..
                    }
                ),
                "interrupted empty model stream returned {exit:?}"
            );
            assert_ne!(first, last);
            assert_eq!(view.attempts[&first].step, view.attempts[&last].step);
            assert_eq!(view.attempts.len(), 2);
            use maka_agent_state::session_history::{
                ModelRequestRetry, snapshot::CaptureRequest, source_tree::HistoryDataSource,
            };
            use maka_agent_facts::accounting::Outcome;

            let owner = rig.captured.lock().unwrap().clone().ok_or("Native owner missing")?;
            let history = owner.durable.session_history(owner.run_owner(), session.clone());
            let cut = history.capture().await?;
            let page = history.page(&cut, 0, 128).await?;
            let charged = page.items.iter().find(|item| item.recorded.run == run &&
                matches!(item.recorded.fact, Fact::RetryCharged { attempt, .. } if attempt == first))
                .ok_or("retry was not scheduled")?;
            let Fact::RetryCharged { due_at, .. } = charged.recorded.fact else {
                unreachable!();
            };
            let waiting = HistoryDataSource::Live {
                cut: history.capture_at(charged.sequence).await?,
                history: history.clone(),
            }.model_request_traces(run, 0, 24).await?;
            assert!(!waiting.run_terminated);
            let [waiting] = waiting.requests.as_slice() else { return Err("expected one request at retry cut".into()); };
            assert_eq!(waiting.attempt, first);
            assert!(matches!(waiting.retry, Some(ModelRequestRetry::Scheduled { at }) if at == due_at));
            let failure = waiting.finished.as_ref().ok_or("interrupted request is still pending")?;
            assert_eq!(failure.outcome, Outcome::Error);
            assert!(failure.diagnostic.as_deref().is_some_and(|text| text.contains("cancel")), "{failure:?}");

            let snapshot = history.capture_snapshot(CaptureRequest {
                id: maka_agent_facts::history_snapshot::SnapshotId::new(),
                cut: cut.clone(),
            }, CancellationToken::new()).await?;
            for source in [
                HistoryDataSource::Live { history, cut },
                HistoryDataSource::Snapshot(snapshot),
            ] {
                let traces = source.model_request_traces(run, 0, 24).await?;
                assert!(traces.run_terminated);
                let [failed, succeeded] = traces.requests.as_slice() else { return Err("expected a failed request and its retry".into()); };
                assert_eq!(failed.attempt, first);
                assert!(matches!(failed.retry, Some(ModelRequestRetry::Started)));
                let finished = failed.finished.as_ref().ok_or("failed request is still pending")?;
                assert_eq!(finished.outcome, Outcome::Error);
                assert_eq!(finished.diagnostic, failure.diagnostic);
                assert_eq!(succeeded.attempt, last);
                assert_eq!(succeeded.finished.as_ref().map(|result| result.outcome), Some(Outcome::Success));
            }

            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        cancel.cancel();
        wire.shutdown().await;
        assert!(rig.finish().await.is_empty());
        outcome?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recorded_encrypted_replay_survives_root_reopen_and_physical_retry() {
        for (slug, expected) in [("replay-same", true), ("replay-different", false)] {
            let mut rig = Rig::new().expect("owned replay directories");
            let mut child: Option<tokio::process::Child> = None;
            let posts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let (requests_tx, mut requests_rx) = tokio::sync::mpsc::channel(4);
            let mut wire: Option<MockAiServer> = None;
            let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(180), async {
                let base = rig.directory.path().to_path_buf();
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
                let mut boot = bootstrap(&base, format!("http://{}/v1", listener.local_addr()?), false).await?;
                boot.replay = true;
                wire = Some(serve_replay(
                    listener, posts.clone(), requests_tx, FirstResponse::Reasoning,
                ).await?);
                let path = base.join("boot.json");
                tokio::fs::write(&path, serde_json::to_vec(&boot)?).await?;
                let child_test = format!("{}::model_reader_child",
                    module_path!().split_once("::").ok_or("test module missing")?.1);
                child = Some(tokio::process::Command::new(std::env::current_exe()?)
                    .args(["--exact", &child_test, "--nocapture"]).env(CHILD_ENV, &path)
                    .env("MAKA_TEST_MODEL_CLEANUP_BARRIER", base.join("closed"))
                    .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                    .kill_on_drop(true).spawn()?);
                let pid = child.as_ref().and_then(|child| child.id()).ok_or("owned child PID missing")?;
                let identity = tokio::task::spawn_blocking(move || ProcessIdentity::capture(pid)).await??;
                while !tokio::fs::try_exists(base.join("frozen.json")).await? {
                    if child.as_mut().ok_or("owned child missing")?.try_wait()?.is_some() {
                        return Err("replay child ended before its durable model closure".into());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let frozen: Frozen = serde_json::from_slice(&tokio::fs::read(base.join("frozen.json")).await?)?;
                let original_identity: ProcessIdentity =
                    serde_json::from_value(frozen.upstream["nativeReader"]["process"].clone())?;
                assert!(identity == original_identity, "source model did not belong to the owned child");
                let source_wire: Value = serde_json::from_slice(
                    &requests_rx.recv().await.ok_or("source WebSocket request missing")?,
                )?;
                assert_eq!(source_wire["type"], "response.create");
                assert_eq!(source_wire["model"], "llama3.2");
                assert!(source_wire.to_string().contains("question-source"));
                let owned = child.as_mut().ok_or("owned child missing")?;
                owned.start_kill()?;
                assert!(!owned.wait().await?.success(), "owned child was not killed");
                child = None;
                let gone = tokio::task::spawn_blocking(move || maka_process::lifetime::observe(&identity)).await??;
                assert!(matches!(gone, ProcessObservation::Gone(ref proof) if proof.identity() == &original_identity));

                attach(&mut rig, &boot).await?;
                let client = rig.client.as_ref().ok_or("reopened client missing")?;
                loop {
                    let work = call(client, "agent", "work", json!({
                        "sessionId":frozen.session,"target":{"kind":"run","runId":frozen.run}
                    })).await?;
                    if work["execution"]["state"]["kind"] == "completed" { break; }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                let owner = rig.captured.lock().unwrap().clone().ok_or("reopened Native owner missing")?;
                let view = owner.durable.frontier(frozen.run).await?;
                let original = &view.attempts[&frozen.attempt];
                assert!(view.terminal == Some(Terminal::Completed)
                    && original.cleanup == OperationCleanup::Confirmed);
                assert!(serde_json::to_value(&view.spec)? == frozen.spec
                    && view.current_attempt == Some(frozen.attempt));
                let request = owner.durable.request(frozen.run, original.step).await?;
                assert_eq!(serde_json::to_value(&request)?, frozen.request);
                assert_eq!(owner.durable.content(frozen.run, request.request.clone()).await?, frozen.request_bytes);
                assert_eq!(owner.durable.content(frozen.run, request.provenance.clone()).await?, frozen.provenance_bytes);
                let provenance: maka_agent_facts::context::RequestContextEvidence =
                    serde_json::from_slice(&frozen.provenance_bytes)?;
                let producer = provenance.model_context.and_then(|context| context.codex)
                    .ok_or("normal source preparation did not record provider observation")?;
                assert_eq!(request.accounting.model_id, "llama3.2");
                assert_eq!(producer.account_id.as_deref(), Some("account-a"));
                assert_eq!(producer.compatibility.as_ref().map(|value| value.comp_hash.as_str()), Some("3000"));
                assert_eq!(posts.load(Ordering::SeqCst), 1, "source recovery must not resend its request");
                assert!(facts(&owner.durable, frozen.run).await?.starts_with(&frozen.facts));

                let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
                let connection = call(client, "settings", "create", json!({
                    "expectedCatalogRevision":catalog["revision"],
                    "connection":{"slug":slug,"name":slug,
                        "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                        "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.1"],
                        "modelOverrides":{"llama3.1":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
                })).await?;
                assert_eq!(connection["kind"], "committed");
                let models = call(client, "agent", "models", json!({"kind":"start"})).await?;
                let selection = models["choices"].as_array().ok_or("target model choices missing")?
                    .iter().find(|choice| choice["selection"]["connectionId"] == connection["connection"]["connectionId"]
                        && choice["selection"]["modelId"] == "llama3.1")
                    .ok_or("target model not selectable")?["selection"].clone();
                let sent = call(client, "agent", "send", json!({
                    "sessionId":frozen.session,"message":"question-target","backend":selection,"delivery":"queue"
                })).await?;
                assert_eq!(sent["kind"], "queued");
                let target_run: RunId = loop {
                    let work = call(client, "agent", "work", json!({
                        "sessionId":frozen.session,"target":{"kind":"message","messageId":sent["messageId"]}
                    })).await?;
                    if work["execution"]["state"]["kind"] == "completed" {
                        break serde_json::from_value(work["execution"]["runId"].clone())?;
                    }
                    if work["execution"]["state"]["kind"] == "failed" {
                        return Err(format!("target inference failed: {work}").into());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                };
                assert!(target_run != frozen.run, "normal new send reused the completed source Run");
                let first = requests_rx.recv().await.ok_or("target WebSocket request missing")?;
                let retry = requests_rx.recv().await.ok_or("429 physical retry missing")?;
                assert_eq!(first, retry, "physical retry changed frozen opaque replay bytes");
                let sent: Value = serde_json::from_slice(&first)?;
                assert_eq!(sent["model"], "llama3.1");
                let items = sent["input"].as_array().ok_or("Responses input missing")?;
                assert_eq!(items.contains(&replay_reasoning()), expected, "{slug}: {sent}");
                let body = sent.to_string();
                assert!(body.contains("question-source") && body.contains("question-target"),
                    "history replay lost a user boundary: {sent}");
                if !expected {
                    assert!(!body.contains("opaque-original"), "incompatible encrypted state leaked: {sent}");
                }
                let target = owner.durable.frontier(target_run).await?;
                let current = &target.attempts[&target.current_attempt.ok_or("target attempt missing")?];
                let target_request = owner.durable.request(target_run, current.step).await?;
                let target_context: maka_agent_facts::context::RequestContextEvidence =
                    serde_json::from_slice(&owner.durable.content(target_run, target_request.provenance.clone()).await?)?;
                let target_codex = target_context.model_context.and_then(|context| context.codex)
                    .ok_or("target provider observation not recorded")?;
                assert_eq!(target_codex.account_id.as_deref(), Some("account-b"));
                assert_ne!(target_codex.connection_id, producer.connection_id);
                assert_eq!(target_codex.compatibility.as_ref().map(|value| value.comp_hash.as_str()),
                    Some(if expected { "3000" } else { "4000" }));
                assert_eq!(owner.durable.content(frozen.run, request.provenance.clone()).await?, frozen.provenance_bytes);
                assert_eq!(posts.load(Ordering::SeqCst), 3, "unexpected provider dispatch outside source + target + retry");
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            })).catch_unwind().await;
            if let Some(mut owned) = child {
                let _ = owned.kill().await;
                let _ = owned.wait().await;
            }
            drop(requests_rx);
            if let Some(wire) = wire {
                wire.shutdown().await;
            }
            let cleanup =
                AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), rig.finish()))
                    .catch_unwind()
                    .await;
            assert!(
                matches!(result, Ok(Ok(Ok(())))),
                "encrypted replay failed for {slug}: {result:?}"
            );
            assert!(
                matches!(cleanup, Ok(Ok(ref errors)) if errors.is_empty()),
                "replay fixture did not physically settle"
            );
        }
    }

    // Only this fixture uses the counter; capture changes at the actual HTTP boundary.
    static GROUPING_REQUESTS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    fn grouping_observation(
        binding: &maka_agent_facts::execution::ModelBinding,
        model: &mut maka_agent_ports::provider::Model,
    ) -> maka_agent_facts::context::ModelRequestContext {
        let mut context = replay_observation(binding, model);
        model.adapter = "chat-completions".into();
        model.protocol = maka_agent_ports::model::ProviderKind::OpenaiCompatible {
            name: "deepseek".into(),
        };
        model.provider_options = json!({"maka":{"openAiChatReasoningField":"reasoning_content"}});
        model.info.capabilities.get_or_insert_default().reasoning = Some(true);
        if binding.connection_slug == "batch-source"
            && GROUPING_REQUESTS.load(Ordering::SeqCst) == 0
        {
            context
                .codex
                .as_mut()
                .expect("fixture Codex observation")
                .compatibility = None;
        }
        context
    }

    async fn serve_grouped_reasoning(
        listener: tokio::net::TcpListener,
        requests: tokio::sync::mpsc::Sender<Value>,
    ) -> std::io::Result<MockAiServer> {
        MockAiBuilder::new()
            .handler_fn(move |req, _| {
                let index = GROUPING_REQUESTS.fetch_add(1, Ordering::SeqCst);
                if requests.try_send(req.raw_body.clone()).is_err() {
                    return TurnPlan::http_error(HttpErrorSpec::plain(503, ""));
                }
                let (plan, finish) = if index < 2 {
                    let n = index + 1;
                    (
                        TurnPlan::new()
                            .push_reasoning(format!("thinking-{n}"))
                            .push_text(format!("visible-{n}"))
                            .push_tool_call(format!("todo-call-{n}"), "todo_read", json!({})),
                        FinishReason::ToolCalls,
                    )
                } else {
                    (
                        TurnPlan::new().push_text(if index == 2 {
                            "source-finished"
                        } else {
                            "target-finished"
                        }),
                        FinishReason::Stop,
                    )
                };
                plan.with_response_id(format!("batch-{index}"))
                    .with_usage(Usage::new(100, 10))
                    .finish(finish)
            })
            .start_with_listener(listener)
            .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delegated_task_attention_is_delivered_once_and_completion_still_follows() {
        delegated_notifications("stop", Waits::Answered).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delegated_notifications_survive_caller_failure_before_consumption() {
        delegated_notifications("failed", Waits::Answered).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_delegated_questions_time_out_from_first_notice_not_creation() {
        delegated_notifications("stop", Waits::ParallelTimedOut).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delegated_permission_no_one_answers_times_out() {
        delegated_notifications("stop", Waits::Permission).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn steered_delegated_task_notifies_once_per_run() {
        use maka_agent_facts::interaction::{InteractionOutcome, InteractionRecord};
        use maka_agent_state::queue::MessageResolution;
        let mut rig = Rig::new().unwrap();
        let mut server = MockAiBuilder::new().interactive(4).start().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(90), async {
            let base = rig.directory.path().to_path_buf();
            let boot = bootstrap_with(&base, server.base_url(), |c| {
                c["todo"] = json!(false);
            })
            .await?;
            rig.attach_host(root(&base, false).await?, boot.deployment, boot.gateway, true, None)
                .await?;
            let client = rig.client.as_ref().unwrap();
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": "dedup", "name": "dedup",
                    "provider": {"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                    "configuration": {"baseUrl": boot.base_url}, "enabled": true, "enabledModelIds": ["llama3.2"],
                    "modelOverrides": {"llama3.2": {"codeMode": false, "apiProtocol": "openai-chat-completions"}}
                }
            })).await?;
            let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
            let mut sessions = Vec::new();
            for title in ["Caller", "Worker"] {
                let created = call(client, "agent", "create", json!({
                    "title": title, "automaticTitle": false, "labels": [], "tools": [],
                    "workspace": {"kind":"directory","path": base.join("workspace")}
                })).await?;
                sessions.push(created["session"]["id"].as_str().ok_or("session missing")?.to_owned());
            }
            let (caller, worker) = (&sessions[0], &sessions[1]);

            // Turn A dispatches primary task and completes normally.
            let turn_a = call(client, "agent", "send", json!({"sessionId":caller,"message":"Turn A","backend":backend})).await?;
            let caller_a = server.next_turn().await.ok_or("caller A turn missing")?;
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let primary = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Initial task.", "backend": backend, "onComplete": "notify_caller"
            })).await?;
            let primary_msg = primary["messageId"].as_str().ok_or("primary messageId")?.to_owned();
            let worker_turn_1 = server.next_turn().await.ok_or("worker turn 1 missing")?;
            caller_a.reply_text_with_usage("Dispatched.", Usage::new(10, 5));
            quiescent_message(client, caller, &turn_a["messageId"]).await?;

            // Turn B steers the still-running worker Run; verify both land in the same Run.
            call(client, "agent", "send", json!({"sessionId":caller,"message":"Turn B","backend":backend})).await?;
            let caller_b = server.next_turn().await.ok_or("caller B turn missing")?;
            let caller_b_run = owner.durable.latest_run(caller.clone()).await?.ok_or("caller B run missing")?;
            let steered = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Steer.", "backend": backend, "delivery": "steer", "onComplete": "notify_caller"
            })).await?;
            let steer_msg = steered["messageId"].as_str().ok_or("steer messageId")?.to_owned();
            worker_turn_1.reply_text_with_usage("Acknowledged.", Usage::new(10, 5));
            let worker_turn_2 = server.next_turn().await.ok_or("worker turn 2 missing")?;
            let (
                MessageResolution::Delivered { run: run1, shared: false },
                MessageResolution::Delivered { run: steer_run, shared: true },
            ) = (
                owner.durable.queue().resolve_message(worker.clone(), primary_msg.clone()).await?,
                owner.durable.queue().resolve_message(worker.clone(), steer_msg).await?,
            ) else {
                return Err("expected primary and steer in the same Run".into());
            };
            assert_eq!(run1, steer_run);

            // Live Turn B must immediately receive ONE steered Attention notice citing primary_msg.
            let worker_access = owner.runs.state().await.controls.get(worker)
                .and_then(|c| c.access.upgrade()).ok_or("worker access missing")?;
            let view = owner.durable.frontier(run1).await?;
            let t0 = now();
            owner.durable.interactions().establish(
                worker_access.claim(), (&view).into(),
                InteractionRecord {
                    execution: worker_access.execution().clone(), request_id: "steer-question".into(), created_at: t0,
                    request: serde_json::from_value(json!({"kind":"question","toolUseId":"steer-q-tool",
                        "questions":[{"question":"Continue?","options":[{"label":"Yes"},{"label":"No"}]}]}))?,
                    outcome: None,
                }, None, vec![],
            ).await?;
            owner.deliver_completions_at(t0).await?;
            caller_b.reply_text_with_usage("Watching.", Usage::new(10, 5));
            let caller_b_steered = server.next_turn().await.ok_or("live Turn B did not receive attention")?;
            assert_eq!(owner.durable.latest_run(caller.clone()).await?, Some(caller_b_run));
            let last_user = |body: &Value| -> String {
                body["messages"].as_array().unwrap().iter().rev()
                    .find(|m| m["role"] == "user").unwrap().to_string()
            };
            let attention_text = last_user(caller_b_steered.body());
            assert!(attention_text.contains("steer-question") && attention_text.contains(&primary_msg), "{attention_text}");

            // Answer question and finish Run 1 while Turn B is live; Turn B receives ONE steered
            // completion notice citing primary_msg and both watches settle together.
            owner.durable.interactions().commit_outcome(worker, "steer-question",
                InteractionOutcome::QuestionAnswer { answers: vec![Some("Yes".into())], committed_at: now() }).await?;
            worker_turn_2.reply_text_with_usage("Run 1 done.", Usage::new(20, 10));
            completed_message(client, worker, &primary["messageId"]).await?;
            owner.deliver_completions().await?;
            assert!(owner.store.message_completions(&owner.prefix, None).await?.is_empty());
            caller_b_steered.reply_text_with_usage("Answered.", Usage::new(5, 5));
            let r1_notice = server.next_turn().await.ok_or("live Turn B did not receive Run 1 completion")?;
            assert_eq!(owner.durable.latest_run(caller.clone()).await?, Some(caller_b_run));
            let r1_text = last_user(r1_notice.body());
            assert!(r1_text.contains("Run 1 done.") && r1_text.contains(&primary_msg), "{r1_text}");

            // A second Run on the same worker must still emit its own completion notice.
            let second = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Second task.", "backend": backend, "onComplete": "notify_caller"
            })).await?;
            let second_msg = second["messageId"].as_str().ok_or("second messageId")?.to_owned();
            let Trigger::Message { message_id: b_caller_msg } = owner.durable.frontier(caller_b_run).await?.spec.trigger else {
                return Err("missing caller B trigger".into());
            };
            r1_notice.reply_text_with_usage("Handled Run 1.", Usage::new(10, 5));
            quiescent_message(client, caller, &json!(b_caller_msg)).await?;

            let worker_run2 = server.next_turn().await.ok_or("worker run 2 turn missing")?;
            worker_run2.reply_text_with_usage("Run 2 done.", Usage::new(20, 10));
            completed_message(client, worker, &second["messageId"]).await?;
            owner.deliver_completions().await?;
            let r2_notice = server.next_turn().await.ok_or("Run 2 completion missing")?;
            let r2_text = last_user(r2_notice.body());
            assert!(r2_text.contains("Run 2 done.") && r2_text.contains(&second_msg), "{r2_text}");
            let r2_run = owner.durable.latest_run(caller.clone()).await?.ok_or("r2 caller run missing")?;
            let Trigger::Message { message_id: r2_caller_msg } = owner.durable.frontier(r2_run).await?.spec.trigger else {
                return Err("missing r2 trigger".into());
            };
            r2_notice.reply_text_with_usage("Handled Run 2.", Usage::new(10, 5));
            quiescent_message(client, caller, &json!(r2_caller_msg)).await?;
            assert!(owner.store.message_completions(&owner.prefix, None).await?.is_empty());
            assert_eq!(call(client, "agent", "queue", json!({"sessionId": caller})).await?["entries"], json!([]));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result.expect("steered completion test timed out").unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_steer_requires_an_admissible_followup_and_freezes_its_backend() {
        let mut rig = Rig::new().unwrap();
        let mut server = MockAiBuilder::new().interactive(3).start().await.unwrap();
        let mut second = MockAiBuilder::new().interactive(2).start().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let base = rig.directory.path().to_path_buf();
            let boot = bootstrap(&base, server.base_url(), false).await?;
            attach(&mut rig, &boot).await?;
            let client = rig.client.as_ref().unwrap();
            let mut backends = Vec::new();
            for (slug, provider, url) in [
                ("running", "ollama", server.base_url()),
                ("next-turn", "ollama", second.base_url()),
                ("missing-key", "new-api", second.base_url()),
            ] {
                let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
                let connection = call(client, "settings", "create", json!({
                    "expectedCatalogRevision": catalog["revision"],
                    "connection": {
                        "slug": slug, "name": slug,
                        "provider": {"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":provider},
                        // An overlay disables mid-stream interruption; steering can still land between steps.
                        "requestBodyOverlay": {"temperature":0},
                        "configuration": {"baseUrl": url}, "enabled": true, "enabledModelIds": ["llama3.2"],
                        "modelOverrides": {"llama3.2": {"codeMode": false, "apiProtocol": "openai-chat-completions"}}
                    }
                })).await?;
                backends.push(json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"}));
            }
            let created = call(client, "agent", "create", json!({
                "title":"Unbound", "automaticTitle":false, "labels":[], "tools":[],
                "workspace":{"kind":"directory","path":rig.directory.path().join("workspace")}
            })).await?;
            let session = created["session"]["id"].as_str().ok_or("missing session")?;
            call(client, "agent", "send", json!({
                "sessionId":session, "message":"Start on the default model.", "backend":backends[0], "delivery":"steer"
            })).await?;
            let step = server.next_turn().await.ok_or("missing initial model request")?;
            let observed = call(client, "agent", "observe", json!({"sessionId":session})).await?;
            assert!(observed["session"]["backend"].is_null());
            assert_eq!(observed["run"]["backend"], "model");
            let run: RunId = serde_json::from_value(observed["run"]["runId"].clone())?;
            let steer = |text| json!({
                "sessionId":session, "message":text, "backend":null, "delivery":"steer", "expectedRunId":run
            });
            let before = call(client, "agent", "queue", json!({"sessionId":session})).await?;
            let unbound = call(client, "agent", "send", steer("Steer while unbound.")).await?;
            assert_eq!(unbound["kind"], "rejected");
            assert_eq!(unbound["reason"], "model_unavailable");

            let selected = call(client, "agent", "selectBackend", json!({
                "sessionId":session, "backend":backends[2]
            })).await?;
            assert_eq!(selected["session"]["backend"]["connectionId"], backends[2]["connectionId"]);
            let error = call(client, "agent", "send", steer("Do not route around a missing key.")).await.unwrap_err();
            assert!(error.to_string().contains("agent_authentication_required"), "{error}");
            assert_eq!(call(client, "agent", "queue", json!({"sessionId":session})).await?, before);

            let selected = call(client, "agent", "selectBackend", json!({
                "sessionId":session, "backend":backends[1]
            })).await?;
            assert_eq!(selected["session"]["backend"]["connectionId"], backends[1]["connectionId"]);
            let switched = call(client, "agent", "send", steer("Steer after switching next-turn model.")).await?;
            assert_eq!(switched["kind"], "queued");

            step.reply_text_with_usage("Continuing.", Usage::new(10, 5));
            let next = server.next_turn().await.ok_or("missing steered model request")?;
            let request = next.body().to_string();
            assert!(request.contains("Steer after switching next-turn model."), "{request}");
            let missed = call(client, "agent", "send", steer("Deliver this in a follow-up.")).await?;
            assert_eq!(missed["kind"], "queued");
            // A later selection must not retarget this already queued message.
            call(client, "agent", "selectBackend", json!({"sessionId":session, "backend":backends[0]})).await?;
            // End A before it can take another steering cut.
            next.http_error(HttpErrorSpec::new(400, "invalid_request_error", "end run A")).await;
            let followup = tokio::select! {
                turn = second.next_turn() => turn.ok_or("missing follow-up request")?,
                _ = server.next_turn() => panic!("follow-up went to the active model"),
            };
            assert!(followup.body().to_string().contains("Deliver this in a follow-up."));
            followup.reply_text_with_usage("Done.", Usage::new(10, 5));
            assert_ne!(completed_message(client, session, &missed["messageId"]).await?, run);
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }).await;
        server.shutdown().await;
        second.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result.expect("native steering test timed out").unwrap();
    }

    #[tokio::test]
    async fn steering_during_open_text_part_advances_to_steered_turn() {
        let mut rig = Rig::new().unwrap();
        let mut server = MockAiBuilder::new().interactive(3).start().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            let base = rig.directory.path().to_path_buf();
            let boot = bootstrap_with(&base, server.base_url(), |c| {
                c["todo"] = json!(false);
            })
            .await?;
            rig.attach_host(root(&base, false).await?, boot.deployment, boot.gateway, true, None)
                .await?;
            let client = rig.client.as_ref().unwrap();
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": "open-part-steer",
                    "name": "open-part-steer",
                    "provider": {"packageId": "maka.providers", "entryId": "maka.providers", "scope": "profile", "name": "ollama"},
                    "configuration": {"baseUrl": boot.base_url},
                    "enabled": true,
                    "enabledModelIds": ["llama3.2"],
                    "modelOverrides": {"llama3.2": {"codeMode": false, "apiProtocol": "openai-chat-completions"}}
                }
            }))
            .await?;
            let backend = json!({
                "kind": "model",
                "connectionId": connection["connection"]["connectionId"],
                "modelId": "llama3.2"
            });
            let created = call(client, "agent", "create", json!({
                "title": "Open-part steer",
                "automaticTitle": false,
                "labels": [],
                "tools": [],
                "workspace": {"kind": "directory", "path": rig.directory.path().join("workspace")}
            }))
            .await?;
            let session = created["session"]["id"].as_str().ok_or("missing session")?;
            let first = call(client, "agent", "send", json!({
                "sessionId": session,
                "message": "Start streaming a reply.",
                "backend": backend,
                "delivery": "steer"
            }))
            .await?;

            let step = server.next_turn().await.ok_or("missing initial model request")?;
            // Emit a first text delta without closing the part or finishing the stream.
            step.delta("Partial open delta before steering").await;

            let observed = call(client, "agent", "observe", json!({"sessionId": session})).await?;
            let run: RunId = serde_json::from_value(observed["run"]["runId"].clone())?;

            // Wait until the Host live preview observes the open delta (so pending_first_token is set).
            let owner = rig.captured.lock().unwrap().clone().ok_or("missing owner")?;
            let mut preview = owner
                .preview_reader(session)
                .await
                .ok_or("missing live preview reader")?;
            loop {
                let seen = preview.borrow_and_update().as_ref().is_some_and(|cut| {
                    cut.revision > 0
                        && format!("{cut:?}").contains("Partial open delta before steering")
                });
                if seen {
                    break;
                }
                preview.changed().await?;
            }

            let steered = call(client, "agent", "send", json!({
                "sessionId": session,
                "message": "Interrupt mid-part with new direction.",
                "backend": backend,
                "delivery": "steer",
                "expectedRunId": run
            }))
            .await?;
            assert_eq!(steered["kind"], "queued");

            // The original stream must abort cleanly and trigger the next steered model request.
            let next = server
                .next_turn()
                .await
                .ok_or("missing steered model request after open-part steer")?;
            let next_body = next.body().to_string();
            assert!(
                next_body.contains("Interrupt mid-part with new direction."),
                "{next_body}"
            );
            next.reply_text_with_usage("Steered answer.", Usage::new(10, 5));
            completed_message(client, session, &first["messageId"]).await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result.expect("open-part steering test timed out").unwrap();
    }

    // The scenario's future outgrows the 2 MiB test thread when pinned and polled there; run it
    // as a task on large worker stacks like the other long session-tool scenarios.
    #[test]
    fn session_read_tail_claims_completion_notice() {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_stack_size(16 * 1024 * 1024)
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { tokio::spawn(session_read_tail_claims()).await })
            .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
    }

    async fn session_read_tail_claims() {
        use maka_plugin_core::contract::ServiceTarget;
        let mut rig = Rig::new().unwrap();
        let mut server = MockAiBuilder::new().interactive(4).start().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(90), async {
            let base = rig.directory.path().to_path_buf();
            let boot = bootstrap_with(&base, server.base_url(), |c| {
                c["todo"] = json!(false);
            })
            .await?;
            rig.attach_host(root(&base, false).await?, boot.deployment, boot.gateway, true, None)
                .await?;
            let client = rig.client.as_ref().unwrap();
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": "tail-claim", "name": "tail-claim",
                    "provider": {"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                    "configuration": {"baseUrl": boot.base_url}, "enabled": true, "enabledModelIds": ["llama3.2"],
                    "modelOverrides": {"llama3.2": {"codeMode": false, "apiProtocol": "openai-chat-completions"}}
                }
            })).await?;
            let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
            let mut sessions = Vec::new();
            for title in ["Caller", "Worker"] {
                let created = call(client, "agent", "create", json!({
                    "title": title, "automaticTitle": false, "labels": [], "tools": [],
                    "workspace": {"kind":"directory","path": base.join("workspace")}
                })).await?;
                sessions.push(created["session"]["id"].as_str().ok_or("session missing")?.to_owned());
            }
            let (caller, worker) = (&sessions[0], &sessions[1]);
            let owner = rig.captured.lock().unwrap().clone().unwrap();

            let read_as_caller = |input: Value| {
                let owner = owner.clone();
                let caller = caller.clone();
                async move {
                    let access = owner
                        .runs
                        .state()
                        .await
                        .controls
                        .get(&caller)
                        .and_then(|control| control.access.upgrade())
                        .ok_or("caller access missing")?;
                    let target = ServiceTarget::Export { name: "agent".into() };
                    let services = owner.services.select_method(&target, "sessionRead")?;
                    let request = services.request_with_work(
                        maka_capabilities::call::Identity::Agent {
                            execution: access.execution().clone(),
                            operation_id: None,
                        },
                        CancellationToken::new(),
                        access.custody().clone(),
                    )?;
                    let output = owner
                        .session_read_tool(serde_json::from_value(input)?, request.scope())
                        .await?;
                    request.finish().await?;
                    Ok::<_, Box<dyn Error + Send + Sync>>(output)
                }
            };

            // 1. Delivery-window claim + stale-snapshot replay: tail SessionRead claims before
            //    deliver_completions runs; a concurrent sweep holding an older watch snapshot
            //    must not re-enqueue the retracted completion.
            let t1 = call(client, "agent", "send", json!({"sessionId":caller,"message":"Turn 1","backend":backend})).await?;
            let caller_1 = server.next_turn().await.ok_or("caller 1 turn missing")?;
            let caller_1_run = owner.durable.latest_run(caller.clone()).await?.ok_or("caller 1 run missing")?;
            let w1 = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Task 1.", "backend": backend, "onComplete": "notify_caller"
            })).await?;
            let stale_snapshot = owner
                .store
                .message_completions_for_recipient(&owner.prefix, worker, caller, None)
                .await?;
            assert_eq!(stale_snapshot.len(), 1);
            let worker_1 = server.next_turn().await.ok_or("worker 1 turn missing")?;
            worker_1.reply_text_with_usage("Run 1 done.", Usage::new(20, 10));
            completed_message(client, worker, &w1["messageId"]).await?;

            let read_1 = read_as_caller(json!({"sessionId": worker})).await?;
            assert!(serde_json::to_string(&read_1)?.contains("Run 1 done."));
            owner.deliver_completion_batch(stale_snapshot, now()).await?;
            owner.deliver_completions().await?;
            assert!(owner.store.message_completions(&owner.prefix, None).await?.is_empty());
            assert_eq!(call(client, "agent", "queue", json!({"sessionId": caller})).await?["entries"], json!([]));
            caller_1.reply_text_with_usage("Integrated Run 1.", Usage::new(10, 5));
            quiescent_message(client, caller, &t1["messageId"]).await?;
            owner.deliver_completions().await?;
            assert_eq!(owner.durable.latest_run(caller.clone()).await?, Some(caller_1_run));
            assert_eq!(call(client, "agent", "queue", json!({"sessionId": caller})).await?["entries"], json!([]));

            // 2. Already-enqueued completion: deliver_completions enqueues first, then caller
            //    reads the finished tail; pending completion is retracted and no followup runs.
            let t2 = call(client, "agent", "send", json!({"sessionId":caller,"message":"Turn 2","backend":backend})).await?;
            let caller_2 = server.next_turn().await.ok_or("caller 2 turn missing")?;
            let caller_2_run = owner.durable.latest_run(caller.clone()).await?.ok_or("caller 2 run missing")?;
            let w2 = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Task 2.", "backend": backend, "onComplete": "notify_caller"
            })).await?;
            let worker_2 = server.next_turn().await.ok_or("worker 2 turn missing")?;
            worker_2.reply_text_with_usage("Run 2 done.", Usage::new(20, 10));
            completed_message(client, worker, &w2["messageId"]).await?;
            owner.deliver_completions().await?;
            assert_eq!(call(client, "agent", "queue", json!({"sessionId": caller})).await?["entries"].as_array().map(Vec::len), Some(1));

            let read_2 = read_as_caller(json!({"sessionId": worker})).await?;
            assert!(serde_json::to_string(&read_2)?.contains("Run 2 done."));
            assert_eq!(call(client, "agent", "queue", json!({"sessionId": caller})).await?["entries"], json!([]));
            caller_2.reply_text_with_usage("Integrated Run 2.", Usage::new(10, 5));
            quiescent_message(client, caller, &t2["messageId"]).await?;
            assert_eq!(owner.durable.latest_run(caller.clone()).await?, Some(caller_2_run));

            // 3. Negative controls: status_only and position=start must NOT retract completion.
            call(client, "agent", "send", json!({"sessionId":caller,"message":"Turn 3","backend":backend})).await?;
            let caller_3 = server.next_turn().await.ok_or("caller 3 turn missing")?;
            let w3 = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Task 3.", "backend": backend, "onComplete": "notify_caller"
            })).await?;
            let worker_3 = server.next_turn().await.ok_or("worker 3 turn missing")?;
            worker_3.reply_text_with_usage("Run 3 done.", Usage::new(20, 10));
            completed_message(client, worker, &w3["messageId"]).await?;

            let _ = read_as_caller(json!({"sessionId": worker, "view": "status_only"})).await?;
            let _ = read_as_caller(json!({"sessionId": worker, "view": "turns", "position": "start"})).await?;
            owner.deliver_completions().await?;
            caller_3.reply_text_with_usage("Checked status only.", Usage::new(10, 5));

            let r3_notice = server.next_turn().await.ok_or("Run 3 completion wakeup missing")?;
            let r3_text = r3_notice.body()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|m| m["role"] == "user")
                .unwrap()
                .to_string();
            assert!(r3_text.contains("Run 3 done."), "{r3_text}");
            let r3_run = owner.durable.latest_run(caller.clone()).await?.ok_or("r3 caller run missing")?;
            let Trigger::Message { message_id: r3_msg } = owner.durable.frontier(r3_run).await?.spec.trigger else {
                return Err("missing r3 trigger".into());
            };
            r3_notice.reply_text_with_usage("Handled Run 3.", Usage::new(10, 5));
            quiescent_message(client, caller, &json!(r3_msg)).await?;
            assert!(owner.store.message_completions(&owner.prefix, None).await?.is_empty());
            assert_eq!(call(client, "agent", "queue", json!({"sessionId": caller})).await?["entries"], json!([]));

            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result
            .expect("session_read tail claim test timed out")
            .unwrap();
    }

    #[tokio::test]
    async fn user_stop_held_completion_survives_session_read_claim() {
        let mut rig = Rig::new().unwrap();
        let mut server = MockAiBuilder::new().interactive(4).start().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(90), async {
            let base = rig.directory.path().to_path_buf();
            let boot = bootstrap_with(&base, server.base_url(), |c| {
                c["todo"] = json!(false);
            })
            .await?;
            rig.attach_host(root(&base, false).await?, boot.deployment, boot.gateway, true, None)
                .await?;
            let client = rig.client.as_ref().unwrap();
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision": catalog["revision"],
                "connection": {
                    "slug": "held-claim", "name": "held-claim",
                    "provider": {"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                    "configuration": {"baseUrl": boot.base_url}, "enabled": true, "enabledModelIds": ["llama3.2"],
                    "modelOverrides": {"llama3.2": {"codeMode": false, "apiProtocol": "openai-chat-completions"}}
                }
            })).await?;
            let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
            let mut sessions = Vec::new();
            for title in ["Caller", "Worker"] {
                let created = call(client, "agent", "create", json!({
                    "title": title, "automaticTitle": false, "labels": [], "tools": [],
                    "workspace": {"kind":"directory","path": base.join("workspace")}
                })).await?;
                sessions.push(created["session"]["id"].as_str().ok_or("session missing")?.to_owned());
            }
            let (caller, worker) = (&sessions[0], &sessions[1]);
            let owner = rig.captured.lock().unwrap().clone().unwrap();

            call(client, "agent", "send", json!({"sessionId":caller,"message":"Turn","backend":backend})).await?;
            let _caller_turn = server.next_turn().await.ok_or("caller turn missing")?;
            let caller_run = owner.durable.latest_run(caller.clone()).await?.ok_or("caller run missing")?;
            let sent = bot_tools::agent_call(&owner, caller, "send", json!({
                "sessionId": worker, "message": "Task.", "backend": backend, "onComplete": "notify_caller"
            })).await?;
            let worker_turn = server.next_turn().await.ok_or("worker turn missing")?;
            worker_turn.reply_text_with_usage("Done.", Usage::new(20, 10));
            completed_message(client, worker, &sent["messageId"]).await?;
            let worker_run = owner.durable.latest_run(worker.clone()).await?.ok_or("worker run missing")?;
            owner.deliver_completions().await?;
            call(client, "agent", "stop", json!({"sessionId": caller, "runId": caller_run})).await?;
            while owner.durable.frontier(caller_run).await?.terminal.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let held = call(client, "agent", "queue", json!({"sessionId": caller})).await?;
            assert_eq!(held["entries"][0]["kind"], "held", "{held}");

            owner
                .claim_completion_on_session_read(worker, caller, worker_run)
                .await?;
            let still_held = call(client, "agent", "queue", json!({"sessionId": caller})).await?;
            assert_eq!(still_held["entries"][0]["kind"], "held", "{still_held}");
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result
            .expect("held completion claim test timed out")
            .unwrap();
    }

    /// What the delegated task waits on after it asks its caller.
    #[derive(Clone, Copy, PartialEq)]
    enum Waits {
        /// A question recorded by hand, which the caller answers.
        Answered,
        /// Two parallel questions created together; Q2's deadline must start when Q2 is first noticed.
        ParallelTimedOut,
        /// A WebFetch permission request that no one answers.
        Permission,
    }

    async fn delegated_notifications(caller_finish: &'static str, waits: Waits) {
        use maka_agent_facts::interaction::{ClosureReason, InteractionOutcome, InteractionRecord};
        use maka_plugin_core::contract::ServiceTarget;
        let mut rig = Rig::new().unwrap();
        let mut server = MockAiBuilder::new().interactive(4).start().await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(90), async {
            let base = rig.directory.path().to_path_buf();
            let boot = bootstrap_with(&base, server.base_url(), |config| {
                config["todo"] = json!(false);
                config["permissions"]["requestPermissions"] = json!(true);
                config["tools"] = json!([
                    {"name":"WebFetch","description":"Fetch a web page.","target":{"kind":"import","name":"web"},
                        "method":"fetch","input":"web","result":"json","confirmation":"preapproved"}
                ]);
            }).await?;
            rig.attach_host(root(&base, false).await?, boot.deployment, boot.gateway, true, None).await?;
            let client = rig.client.as_ref().unwrap();
            let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
            let connection = call(client, "settings", "create", json!({
                "expectedCatalogRevision":catalog["revision"],
                "connection":{"slug":"delegation", "name":"delegation",
                    "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                    "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
                    "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
            })).await?;
            assert_eq!(connection["kind"], "committed");
            let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"llama3.2"});
            let worker_tools = match waits {
                Waits::Answered | Waits::ParallelTimedOut => json!([]),
                Waits::Permission => json!(["WebFetch"]),
            };
            let mut sessions = Vec::new();
            for (title, tools) in [("Caller", json!([])), ("Worker", worker_tools)] {
                let created = call(client, "agent", "create", json!({
                    "title":title,"automaticTitle":false,"labels":[],"tools":tools,
                    "workspace":{"kind":"directory","path":base.join("workspace")}
                })).await?;
                assert_eq!(created["kind"], "created");
                sessions.push(created["session"]["id"].as_str().ok_or("session missing")?.to_owned());
            }
            let caller = &sessions[0];
            let worker = &sessions[1];
            let sent = call(client, "agent", "send", json!({
                "sessionId":caller,"message":"Delegate the work, then rest.","backend":backend
            })).await?;
            assert_eq!(sent["kind"], "queued");
            let caller_reply = server.next_turn().await.ok_or("caller HTTP request missing")?;
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let access = owner.runs.state().await.controls.get(caller)
                .and_then(|control| control.access.upgrade()).ok_or("caller access missing")?;
            let services = owner.services.select_method(&ServiceTarget::Export {name:"agent".into()}, "send")?;
            let request = services.request_with_work(
                maka_capabilities::call::Identity::Agent {execution:access.execution().clone(),operation_id:None},
                CancellationToken::new(), access.custody().clone())?;
            let completed = request.begin_mutation_target(&ServiceTarget::Export {name:"agent".into()},
                "send".into(), json!({"sessionId":worker,"message":"Do the delegated task.","backend":backend,
                    "onComplete":"notify_caller"}), Uuid::new_v4(), json!({"test":"delegated-completion"}),
                Attachments::new())?.await?.completion().await;
            completed.cleanup?;
            request.finish().await?;
            let receipt = completed.reply;
            let Receipt::Recorded {outcome:OperationOutcome::Returned {
                result:OperationResult::Success {value:delegated}}, cleanup:OperationCleanup::Confirmed} = receipt.receipt else {
                return Err(format!("delegation did not commit: {:?}", receipt.receipt).into());
            };
            assert_eq!(delegated["kind"], "queued");
            assert_eq!(delegated["completion"], "registered");
            let worker_reply = server.next_turn().await.ok_or("worker HTTP request missing")?;
            let worker_reply = match waits {
                Waits::Answered | Waits::ParallelTimedOut => Some(worker_reply),
                Waits::Permission => {
                    worker_reply.reply_tool_call("call-WebFetch","WebFetch",json!({"url":"https://example.com/"}));
                    None
                }
            };
            let caller_run = access.execution().run_id;
            drop(request);
            drop(access);

            let caller_reply = if caller_finish == "failed" {
                // Settle failure before the worker asks for attention. A notice
                // delivered earlier may now legitimately interrupt the model
                // and continue the same Run before its failure is observed.
                let mut changes = owner.durable.subscribe()?;
                caller_reply.http_error(HttpErrorSpec::new(400, "invalid_request_error","Injected model failure")).await;
                loop {
                    changes.borrow_and_update();
                    if let Some(terminal) = owner.durable.frontier(caller_run).await?.terminal {
                        assert_eq!(terminal, Terminal::Failed);
                        break;
                    }
                    changes.changed().await?;
                }
                None
            } else {
                Some(caller_reply)
            };

            let worker_access = owner.runs.state().await.controls.get(worker)
                .and_then(|control| control.access.upgrade()).ok_or("worker access missing")?;
            let t0 = now();
            let request_id = if waits != Waits::Permission {
                let view = owner.durable.frontier(worker_access.execution().run_id).await?;
                let question = InteractionRecord {
                    execution:worker_access.execution().clone(),request_id:"delegated-question".into(),created_at:t0,
                    request:serde_json::from_value(json!({"kind":"question","toolUseId":"delegated-question-tool",
                        "questions":[{"question":"Which result do you need?","options":[{"label":"Brief"},{"label":"Detailed"}]}]}))?,
                    outcome:None,
                };
                owner.durable.interactions().establish(worker_access.claim(), (&view).into(), question, None, vec![]).await?;
                if waits == Waits::ParallelTimedOut {
                    let view = owner.durable.frontier(worker_access.execution().run_id).await?;
                    let second = InteractionRecord {
                        execution:worker_access.execution().clone(),request_id:"delegated-question-2".into(),created_at:t0,
                        request:serde_json::from_value(json!({"kind":"question","toolUseId":"delegated-question-tool-2",
                            "questions":[{"question":"Second parallel question?","options":[{"label":"Yes"},{"label":"No"}]}]}))?,
                        outcome:None,
                    };
                    owner.durable.interactions().establish(worker_access.claim(), (&view).into(), second, None, vec![]).await?;
                }
                "delegated-question".to_owned()
            } else {
                loop {
                    let pending = call(client, "agent", "pendingInteractions", json!({"sessionId":worker})).await?;
                    if let Some(request) = pending["entries"][0]["requestId"].as_str() {
                        break request.to_owned();
                    }
                    tokio::task::yield_now().await;
                }
            };
            owner.deliver_completions_at(t0).await?;
            if let Some(caller_reply) = caller_reply {
                caller_reply.reply_text_with_usage("The task is delegated.", Usage::new(100,10));
            }
            let attention_reply = server.next_turn().await.ok_or("attention HTTP request missing")?;
            let attention = attention_reply.body();
            let messages = serde_json::to_string(attention["messages"].as_array()
                .and_then(|messages| messages.iter().rev().find(|message| message["role"] == "user"))
                .ok_or("attention user message missing")?)?;
            assert!(messages.contains("needs attention") && messages.contains(&request_id), "{messages}");
            let attention_run = owner.durable.latest_run(caller.clone()).await?.ok_or("attention Run missing")?;
            assert_eq!(attention_run == caller_run, caller_finish == "stop");
            if caller_finish == "failed" {
                assert_eq!(owner.durable.frontier(caller_run).await?.terminal, Some(Terminal::Failed));
            }
            for _ in 0..2 { owner.deliver_completions().await?; }
            let queue = call(client, "agent", "queue", json!({"sessionId":caller})).await?;
            assert_eq!(queue["entries"], json!([]), "the same pending question was queued again");
            assert_eq!(owner.durable.latest_run(caller.clone()).await?, Some(attention_run));
            let worker_reply = match worker_reply {
                Some(worker_reply) => {
                    let minute = 60 * 1000;
                    if waits == Waits::ParallelTimedOut {
                        let q1_answered_at = t0 + 30 * minute + 1_000;
                        owner.durable.interactions().commit_outcome(worker, "delegated-question",
                            InteractionOutcome::QuestionAnswer {answers:vec![Some("Brief".into())],committed_at:q1_answered_at}).await?;
                        // Q2 was created at t0 alongside Q1, but only gets its first caller notice now.
                        let q2_noticed_at = q1_answered_at + 1_000;
                        owner.deliver_completions_at(q2_noticed_at).await?;
                        let q2_after_notice = owner.durable.interactions().read(worker, "delegated-question-2").await?.ok_or("Q2 missing")?;
                        assert!(q2_after_notice.outcome.is_none(), "Q2 closed immediately on first notice: {:?}", q2_after_notice.outcome);
                        // 2 seconds later (30m+4s after creation), Q2 must still be open because the caller only just saw it.
                        owner.deliver_completions_at(q2_noticed_at + 2_000).await?;
                        let q2_after_tick = owner.durable.interactions().read(worker, "delegated-question-2").await?.ok_or("Q2 missing")?;
                        assert!(q2_after_tick.outcome.is_none(), "Q2 closed prematurely 2s after first notice: {:?}", q2_after_tick.outcome);
                        // 29m after first notice: still open.
                        owner.deliver_completions_at(q2_noticed_at + 29 * minute).await?;
                        let q2_before_limit = owner.durable.interactions().read(worker, "delegated-question-2").await?.ok_or("Q2 missing")?;
                        assert!(q2_before_limit.outcome.is_none(), "Q2 closed before 30m from notice: {:?}", q2_before_limit.outcome);
                        // 30m after first notice: closed as TimedOut.
                        owner.deliver_completions_at(q2_noticed_at + 30 * minute).await?;
                        let q2_closed = owner.durable.interactions().read(worker, "delegated-question-2").await?.ok_or("Q2 missing")?;
                        assert!(matches!(q2_closed.outcome, Some(InteractionOutcome::Closure {reason:ClosureReason::TimedOut, ..})), "{:?}", q2_closed.outcome);
                    } else {
                        owner.durable.interactions().commit_outcome(worker, "delegated-question",
                            InteractionOutcome::QuestionAnswer {answers:vec![Some("Brief".into())],committed_at:now()}).await?;
                    }
                    worker_reply
                }
                None => {
                    let timed_out = InteractionOutcome::Closure {reason:ClosureReason::TimedOut,committed_at:t0};
                    assert!(maka_agent_ports::execution::Interactions::commit_outcome(&*worker_access, &request_id, timed_out).await.is_err(),
                        "only the Host closes a request as timed out");
                    // The caller's Run is still open; only the time limit closes the request.
                    owner.deliver_completions_at(t0 + 29 * 60 * 1000).await?;
                    let open = owner.durable.interactions().read(worker, &request_id).await?.ok_or("delegated request missing")?;
                    assert!(open.outcome.is_none(), "closed before the time limit: {:?}", open.outcome);
                    owner.deliver_completions_at(t0 + 31 * 60 * 1000).await?;
                    let closed = owner.durable.interactions().read(worker, &request_id).await?.ok_or("delegated request missing")?;
                    assert!(matches!(closed.outcome, Some(InteractionOutcome::Closure {reason:ClosureReason::TimedOut, ..})), "{:?}", closed.outcome);
                    let worker_reply = server.next_turn().await.ok_or("the delegated task did not continue")?;
            let continued = worker_reply.body();
                    let result = continued["messages"].as_array().unwrap().iter().rev()
                        .find(|message| message["role"] == "tool").ok_or("tool result missing")?.to_string();
                    assert!(
                        result.contains(r#"\"kind\":\"failed\""#)
                            && result.contains("No one approved this request in time"),
                        "{result}"
                    );
                    worker_reply
                }
            };
            worker_reply.reply_text_with_usage("Delegated task completed.",Usage::new(100,10));
            completed_message(client, worker, &delegated["messageId"]).await?;
            owner.deliver_completions().await?;
            attention_reply.reply_text_with_usage("I have seen the pending question.",Usage::new(100,10));
            let completion_reply = server.next_turn().await.ok_or("completion HTTP request missing")?;
            let completion = completion_reply.body();
            let messages = serde_json::to_string(completion["messages"].as_array()
                .and_then(|messages| messages.iter().rev().find(|message| message["role"] == "user"))
                .ok_or("completion user message missing")?)?;
            assert!(messages.contains("ended with status completed") && messages.contains(delegated["messageId"].as_str().unwrap()), "{messages}");
            let final_run = owner.durable.latest_run(caller.clone()).await?.ok_or("completion Run missing")?;
            assert_eq!(final_run == caller_run, caller_finish == "stop");
            let final_view = owner.durable.frontier(final_run).await?;
            let Trigger::Message {message_id} = final_view.spec.trigger else {return Err("completion trigger missing".into())};
            completion_reply.reply_text_with_usage("The delegated result is ready.",Usage::new(100,10));
            quiescent_message(client, caller, &json!(message_id)).await?;
            owner.deliver_completions().await?;
            let queue = call(client, "agent", "queue", json!({"sessionId":caller})).await?;
            assert_eq!(queue["entries"], json!([]));
            assert_eq!(owner.durable.latest_run(caller.clone()).await?, Some(final_run));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }).await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        result
            .expect("delegated notification fixture timed out")
            .unwrap();
    }

    async fn quiescent_message(
        client: &HostClient,
        session: &str,
        message: &Value,
    ) -> TestResult<RunId> {
        loop {
            let readiness = call(
                client,
                "agent",
                "workReadiness",
                json!({
                    "sessionId":session,"target":{"kind":"message","messageId":message}
                }),
            )
            .await?;
            match readiness["kind"].as_str() {
                Some("ready") => return completed_message(client, session, message).await,
                Some("pending") => tokio::task::yield_now().await,
                _ => return Err(format!("fixture work unavailable: {readiness}").into()),
            }
        }
    }

    pub(super) async fn completed_message(
        client: &HostClient,
        session: &str,
        message: &Value,
    ) -> TestResult<RunId> {
        loop {
            let work = call(
                client,
                "agent",
                "work",
                json!({
                    "sessionId":session,"target":{"kind":"message","messageId":message}
                }),
            )
            .await?;
            match work["execution"]["state"]["kind"].as_str() {
                Some("completed") => {
                    return Ok(serde_json::from_value(work["execution"]["runId"].clone())?);
                }
                Some("failed" | "cancelled") => {
                    return Err(format!("fixture Run failed: {work}").into());
                }
                _ => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    }

    #[test]
    fn tail_replay_keeps_reasoning_with_tool_calls_and_resets_the_step_producer() {
        const CHILD: &str = "MAKA_TEST_DEFAULT_STACK_REPLAY";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "tail_replay_keeps_reasoning_with_tool_calls_and_resets_the_step_producer",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env_remove("RUST_MIN_STACK")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_stack_size(2 * 1024 * 1024)
            .enable_all()
            .build()
            .unwrap()
            .block_on(tail_replay());
    }

    async fn tail_replay() {
        use maka_agent_engine::preparation;
        use maka_agent_facts::{
            context::RequestContextEvidence,
            model::prompt_source::source::{
                AssistantRecipe, MessageRecipe, ReplayOrigin, json as source_json,
            },
        };
        GROUPING_REQUESTS.store(0, Ordering::SeqCst);
        let mut rig = Rig::new().expect("owned grouping fixture");
        let (requests_tx, mut requests_rx) = tokio::sync::mpsc::channel(4);
        let mut wire: Option<MockAiServer> = None;
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(180), async {
            let base = rig.directory.path().to_path_buf();
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
            let boot = bootstrap(&base, format!("http://{}/v1", listener.local_addr()?), true).await?;
            wire = Some(serve_grouped_reasoning(listener, requests_tx).await?);
            rig.attach_host(root(&base, false).await?, boot.deployment, boot.gateway, true,
                Some(grouping_observation)).await?;
            let client = rig.client.as_ref().ok_or("Host client missing")?;
            let mut selections = Vec::new();
            for (slug, model) in [("batch-source", "llama3.2"), ("batch-target", "llama3.1")] {
                let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
                let connection = call(client, "settings", "create", json!({
                    "expectedCatalogRevision":catalog["revision"],
                    "connection":{"slug":slug,"name":slug,
                        "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
                        "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":[model],
                        "modelOverrides":{(model):{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
                })).await?;
                assert_eq!(connection["kind"], "committed");
                let models = call(client, "agent", "models", json!({"kind":"start"})).await?;
                let selection = models["choices"].as_array().ok_or("model choices missing")?
                    .iter().find(|choice| choice["selection"]["connectionId"]
                        == connection["connection"]["connectionId"])
                    .ok_or("fixture model not selectable")?["selection"].clone();
                selections.push(selection);
            }
            let created = call(client, "agent", "create", json!({
                "title":"Reasoning and tool-call grouping","automaticTitle":false,
                "labels":[],"tools":["todo_read"],
                "workspace":{"kind":"directory","path":base.join("workspace")}
            })).await?;
            assert_eq!(created["kind"], "created", "{created}");
            let session = created["session"]["id"].as_str().ok_or("session missing")?.to_owned();
            let source = call(client, "agent", "send", json!({
                "sessionId":session,"message":"Use the checklist twice.",
                "backend":selections[0],"delivery":"queue"
            })).await?;
            assert_eq!(source["kind"], "queued");
            let source_run = completed_message(client, &session, &source["messageId"]).await?;
            let target = call(client, "agent", "send", json!({
                "sessionId":session,"message":"Continue from the recorded tool outcomes.",
                "backend":selections[1],"delivery":"queue"
            })).await?;
            assert_eq!(target["kind"], "queued");
            let target_run = completed_message(client, &session, &target["messageId"]).await?;
            assert_ne!(source_run, target_run);

            let mut sent = Vec::new();
            for _ in 0..4 {
                sent.push(requests_rx.recv().await.ok_or("HTTP request missing")?);
            }
            assert_eq!(GROUPING_REQUESTS.load(Ordering::SeqCst), 4);
            for pair in sent[..3].windows(2) {
                let previous = pair[0]["messages"].as_array().ok_or("missing previous request messages")?;
                let continued = pair[1]["messages"].as_array().ok_or("missing continuation messages")?;
                assert!(continued.starts_with(previous), "tool continuation changed its cached message prefix");
            }
            assert_eq!(sent[3]["model"], "llama3.1");
            let messages = sent[3]["messages"].as_array().ok_or("ChatCompletions messages missing")?;
            let mut previous_result = None;
            for n in 1..=2 {
                let id = format!("todo-call-{n}");
                let calls: Vec<_> = messages.iter().enumerate().filter(|(_, message)| {
                    message["role"] == "assistant" && message["tool_calls"].as_array()
                        .is_some_and(|calls| calls.iter().any(|call| call["id"] == id))
                }).collect();
                assert_eq!(calls.len(), 1, "one assistant batch must own {id}: {}", sent[3]);
                let (index, assistant) = calls[0];
                assert_eq!(assistant["reasoning_content"], format!("thinking-{n}"));
                assert_eq!(assistant["content"], format!("visible-{n}"));
                assert_eq!(assistant["tool_calls"][0]["function"]["name"], "todo_read");
                assert_eq!(messages[index + 1]["role"], "tool");
                assert_eq!(messages[index + 1]["tool_call_id"], id);
                if let Some(previous) = previous_result { assert!(index > previous); }
                previous_result = Some(index + 1);
            }
            let finished = messages.iter().find(|message| message["role"] == "assistant"
                && message["content"] == "source-finished").ok_or("source final output missing")?;
            assert!(finished.get("reasoning_content").is_none(), "finish inherited earlier reasoning");
            assert_eq!(messages.iter().filter(|message| message.get("reasoning_content").is_some()).count(), 2);

            let owner = rig.captured.lock().unwrap().clone().ok_or("Native owner missing")?;
            let original = facts(&owner.durable, source_run).await?;
            assert_eq!(original.iter().filter(|fact| fact["fact"]["kind"] == "tool_result_accepted").count(), 2);
            assert_eq!(original.iter().filter(|fact| fact["fact"]["kind"] == "local_tool_returned").count(), 2,
                "the fixture must dispatch the real checklist reader, not replay rejected tool calls");
            let mut contexts = Vec::new();
            for fact in original.iter().filter(|fact| fact["fact"]["kind"] == "step_prepared") {
                let step: StepId = serde_json::from_value(fact["fact"]["step"].clone())?;
                let request = owner.durable.request(source_run, step).await?;
                if request.accounting.purpose == ModelPurpose::Main {
                    let evidence: RequestContextEvidence = serde_json::from_slice(
                        &owner.durable.content(source_run, request.provenance.clone()).await?)?;
                    contexts.push(evidence.model_context.and_then(|context| context.codex)
                        .ok_or("source observation absent")?);
                }
            }
            assert_eq!(contexts.len(), 3, "fixture must cross two real tool-result/StepPrepared boundaries");
            assert!(contexts[0].compatibility.is_none());
            assert_eq!(contexts[1].compatibility.as_ref().map(|value| value.comp_hash.as_str()), Some("3000"));

            let view = owner.durable.frontier(target_run).await?;
            let attempt = &view.attempts[&view.current_attempt.ok_or("target attempt missing")?];
            let request = owner.durable.request(target_run, attempt.step).await?;
            let frozen: Value = serde_json::from_slice(
                &owner.durable.content(target_run, request.request.clone()).await?)?;
            let current = owner.mutable_session(&session).await?;
            let scope = owner.current_work_scope(&session, &current.configuration).await?;
            let (lease, effects) = scope.accept(CancellationToken::new());
            rig.lease = Some(lease);
            rig.work_effects = Some(effects);
            let history = owner.durable.session_history(owner.run_owner(), session.clone());
            let cut = history.capture().await?;
            let resources = owner.services.model_preparation_resources();
            let prompt = preparation::restore_prompt(
                preparation::PreparationIo::new(&rig.lease.as_ref().unwrap().store())?,
                resources.clone(), &history, &cut, target_run,
                &serde_json::from_value(frozen["prompt"].clone())?,
                &serde_json::from_value::<Vec<_>>(frozen["promptChunks"].clone())?,
                &frozen
                    .get("promptMedia")
                    .cloned()
                    .map(serde_json::from_value::<Vec<_>>)
                    .transpose()?
                    .unwrap_or_default(),
                &serde_json::from_value(frozen["layout"].clone())?,
                &CancellationToken::new(),
            ).await?;
            let checked = async {
                let mut cursor = prompt.recipes().ok_or("frozen recipes missing")?.open(0);
                let mut found = Vec::new();
                while let Some(message) = cursor.next().await? {
                    if let MessageRecipe::Assistant { content, .. } = message {
                        let mut parts = content.open(0);
                        while let Some(part) = parts.next().await? {
                            if let AssistantRecipe::Reasoning { provider_options, .. } = part {
                                found.push(provider_options);
                            }
                        }
                    }
                }
                assert_eq!(found.len(), 2);
                assert!(found[0].is_none(), "incompatible first-step provider options were not stripped");
                let second = found[1].as_ref().ok_or("compatible second-step provider options disappeared")?;
                assert_eq!(second.replay_origin(), ReplayOrigin::observed("llama3.2", Some(&contexts[1])),
                    "the first attempt's unhashed producer leaked into the second batch");
                let work = resources.acquire_work().await?;
                let field = source_json::field(second, &["maka", "openAiChatReasoningField"], work.budget())
                    .await?.ok_or("recorded reasoning field missing")?;
                assert!(source_json::text_eq(&field.text()?, "reasoning_content", work.budget()).await?);
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            }.await;
            prompt.close().await?;
            checked?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })).catch_unwind().await;
        drop(requests_rx);
        if let Some(wire) = wire {
            wire.shutdown().await;
        }
        let cleanup =
            AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), rig.finish()))
                .catch_unwind()
                .await;
        assert!(
            matches!(result, Ok(Ok(Ok(())))),
            "grouped TailReplay regression failed: {result:?}"
        );
        assert!(
            matches!(cleanup, Ok(Ok(ref errors)) if errors.is_empty()),
            "grouping Root did not settle"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn responses_replay_keeps_reasoning_and_tool_calls_before_early_results() -> TestResult<()>
    {
        use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
        use maka_agent_facts::{
            context::{ModelOperation, ModelRequestContext},
            model::{ModelFinishReason, PlaintextReasoningReplay, PlaintextResponses, TextKind},
            tool_output::{AcceptedToolResult, DurableToolProjection},
        };
        use maka_agent_ports::model::ProviderKind;

        fn plaintext_responses(
            _: &maka_agent_facts::execution::ModelBinding,
            model: &mut maka_agent_ports::provider::Model,
        ) -> ModelRequestContext {
            model.adapter = "responses".into();
            model.protocol = ProviderKind::OpenResponses(PlaintextResponses {
                reasoning_replay: PlaintextReasoningReplay::PlaintextContent,
                compatibility: None,
            });
            model.info.capabilities.get_or_insert_default().reasoning = Some(true);
            ModelRequestContext {
                operation: ModelOperation::Inference,
                provider_id: "deepseek".into(),
                codex: None,
                context_window: Some(128_000),
                model_context_window: Some(128_000),
                declared_window: Some(128_000),
            }
        }

        let mut rig = Rig::new()?;
        let listener = tokio::net::TcpListener::from_std(rig.model_listener.try_clone()?)?;
        let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
        let server = serve(listener, Default::default(), Some(requests)).await?;
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig
                .start_configured(Some(plaintext_responses), |_| {})
                .await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries: 0,
                    deadline: None,
                },
                false,
            )
            .await?;
            let (_, attempt, _) = rig.record_model_request(Preparation::Initial).await?;
            rig.append(
                vec![Fact::ModelObserved {
                    attempt,
                    index: 0,
                    part: ModelPart::Text {
                        text_kind: TextKind::Thinking,
                        text: "same-attempt reasoning".into(),
                        provider_options: None,
                    },
                    continuation: None,
                }],
                vec![],
            )
            .await?;

            for id in ["early-call", "later-call"] {
                let (tool, _) = rig
                    .tool(attempt, "exec", id, json!({"code": "fixture"}))
                    .await?;
                if id == "later-call" {
                    rig.append(
                        vec![
                            Fact::ModelClosed {
                                attempt,
                                outcome: maka_agent_facts::accounting::Outcome::Success,
                                diagnostic: None,
                                usage: Default::default(),
                                protocol: json!({"finishReason": ModelFinishReason::ToolCalls}),
                            },
                            Fact::ModelCleanupObserved {
                                attempt,
                                cleanup: OperationCleanup::Confirmed,
                            },
                        ],
                        vec![],
                    )
                    .await?;
                }
                let returned = ContentBlob::json(&ToolReturn {
                    schema_version: SCHEMA_VERSION,
                    artifacts: vec![],
                    body: ReturnedToolResult {
                        output: ToolOutput::Text(id.into()),
                        projection: DurableToolProjection::Text { text: id.into() },
                        is_error: false,
                        loaded_tools: Default::default(),
                        display_budget_chars: None,
                    },
                })?;
                let accepted = ContentBlob::json(&AcceptedToolResult::Local {
                    result: returned.reference().clone(),
                })?;
                rig.append(
                    vec![
                        Fact::LocalToolReturned {
                            tool: tool.clone(),
                            result: returned.reference().clone(),
                            settlement: ToolSettlement::Returned,
                            is_error: false,
                            cell_observation: None,
                        },
                        Fact::ToolResultAccepted {
                            tool,
                            result: accepted.reference().clone(),
                            outcome: AcceptedResult::Succeeded,
                        },
                    ],
                    vec![returned, accepted],
                )
                .await?;
            }

            let driver = rig.driver.as_ref().unwrap();
            let engine = Engine::new(driver.state.clone());
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                match engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?
                {
                    DriverExit::Terminal {
                        terminal: Terminal::Completed,
                        ..
                    } => break,
                    DriverExit::Waiting { .. } => changes.changed().await?,
                    other => return Err(format!("unexpected run outcome: {other:?}").into()),
                }
            }
            let wire = received.try_recv()?;
            let items = wire["input"].as_array().ok_or("missing Responses input")?;
            let index = items
                .iter()
                .position(|item| item["type"] == "reasoning")
                .ok_or("missing plaintext reasoning")?;
            assert_eq!(items[index]["content"][0]["text"], "same-attempt reasoning");
            let tool_items: Vec<_> = items[index + 1..]
                .iter()
                .map(|item| (item["type"].as_str(), item["call_id"].as_str()))
                .collect();
            assert_eq!(
                tool_items,
                [
                    (Some("function_call"), Some("early-call")),
                    (Some("function_call"), Some("later-call")),
                    (Some("function_call_output"), Some("early-call")),
                    (Some("function_call_output"), Some("later-call")),
                ]
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        server.shutdown().await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match outcome {
            Ok(result) => result?,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn model_reader_child() -> TestResult<()> {
        let Some(path) = std::env::var_os(CHILD_ENV) else {
            return Ok(());
        };
        let path = PathBuf::from(path);
        let base = path
            .parent()
            .ok_or("test child base missing")?
            .to_path_buf();
        let boot: Boot = serde_json::from_slice(&tokio::fs::read(&path).await?)?;
        let mut rig = Rig::new()?;
        rig.directory = TestDirectory::Borrowed(base.clone());
        let socket_directory = base.join("child-socket");
        tokio::fs::create_dir_all(&socket_directory).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&socket_directory, std::fs::Permissions::from_mode(0o700))
                .await?;
        }
        rig.socket_directory = TestDirectory::Borrowed(socket_directory);
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().ok_or("test client missing")?;
        let root_owner = rig
            .store
            .as_ref()
            .ok_or("test Root missing")?
            .owned_root()?;
        let mut configuration_changes = root_owner.capability_changes();
        configuration_changes.borrow_and_update();
        let catalog = call(client, "settings", "connections", json!({"kind":"start"})).await?;
        let connection = call(client, "settings", "create", json!({
        "expectedCatalogRevision":catalog["revision"],
        "connection":{"slug":"native-cleanup","name":"Native cleanup",
            "provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"ollama"},
            "configuration":{"baseUrl":boot.base_url},"enabled":true,"enabledModelIds":["llama3.2"],
            "modelOverrides":{"llama3.2":{"codeMode":false,"apiProtocol":"openai-chat-completions"}}}
    })).await?;
        assert!(
            connection["kind"] == "committed",
            "normal settings connection was not committed"
        );
        assert!(
            configuration_changes.has_changed()?,
            "independent Settings store did not invalidate Agent's shared Root source"
        );
        let models = call(client, "agent", "models", json!({"kind":"start"})).await?;
        let selection = models["choices"]
            .as_array()
            .ok_or("model choices missing")?
            .iter()
            .find(|choice| {
                choice["selection"]["connectionId"] == connection["connection"]["connectionId"]
            })
            .ok_or("created native model not selectable")?["selection"]
            .clone();
        let created = call(client, "agent", "create", json!({
        "title":"Native model cleanup recovery","automaticTitle":false,"labels":[],"tools":[],
        "workspace":{"kind":"directory","path":base.join("workspace")}
    })).await?;
        let session = created["session"]["id"]
            .as_str()
            .ok_or("test session missing")?
            .to_owned();
        let sent = call(client, "agent", "send", json!({
        "sessionId":session,
        "message":if boot.replay { "question-source" } else { "Return the fixed fixture response." },
        "backend":selection,"delivery":"queue"
    })).await?;
        assert!(sent["kind"] == "queued", "normal send did not queue");
        tokio::time::timeout(Duration::from_secs(90), async {
            loop {
                let work = call(client, "agent", "work", json!({
                "sessionId":session,"target":{"kind":"message","messageId":sent["messageId"]}
            })).await?;
                if tokio::fs::try_exists(base.join("closed")).await?
                    && work["execution"]["state"]["kind"] == "waiting"
                {
                    let run: RunId = serde_json::from_value(work["execution"]["runId"].clone())?;
                    let owner = rig
                        .captured
                        .lock()
                        .unwrap()
                        .clone()
                        .ok_or("native factory owner missing")?;
                    let view = owner.durable.frontier(run).await?;
                    let attempt = view.current_attempt.ok_or("original attempt missing")?;
                    let original = &view.attempts[&attempt];
                    assert!(
                        view.spec.owner == owner.run_owner()
                            && view.spec.owner.deployment == boot.deployment
                            && view.spec.owner.namespace == InstanceId(vec![boot.agent])
                            && view.spec.session_id == session,
                        "normal send did not retain the actual Native owner and session"
                    );
                    assert!(
                        view.terminal.is_none() && original.cleanup != OperationCleanup::Confirmed,
                        "barrier did not retain original cleanup"
                    );
                    let closed = original
                        .closed
                        .as_ref()
                        .ok_or("model closure not durable")?;
                    let protocol: maka_agent_facts::context::ModelClosureProtocol =
                        serde_json::from_value(closed.protocol.clone())?;
                    assert!(
                        closed.outcome == maka_agent_facts::accounting::Outcome::Success
                            && closed.diagnostic.is_none()
                            && protocol.finish_reason
                                == maka_agent_facts::model::ModelFinishReason::Stop,
                        "native model did not close successfully at Stop"
                    );
                    let request = owner.durable.request(run, original.step).await?;
                    assert!(
                        request.accounting.purpose == ModelPurpose::Main
                            && request.protocol != "maka.tests.native-wait",
                        "test did not exercise normal Native preparation"
                    );
                    let upstream = original
                        .admission
                        .as_ref()
                        .ok_or("original admission missing")?
                        .upstream
                        .clone();
                    assert!(
                        upstream["request"] == serde_json::to_value(&request.request)?,
                        "descriptor changed original full request reference"
                    );
                    assert!(
                        upstream["nativeReader"]["version"] == 1,
                        "normal Native descriptor missing"
                    );
                    assert!(
                        upstream["nativeReader"]["owner"]
                            == serde_json::to_value(&view.spec.owner)?
                            && upstream["nativeReader"]["execution"]
                                == serde_json::to_value(ExecutionIdentity {
                                    session_id: session.clone(),
                                    turn_id: view.spec.turn_id.clone(),
                                    run_id: run,
                                })?
                            && upstream["nativeReader"]["step"]
                                == serde_json::to_value(original.step)?
                            && upstream["nativeReader"]["attempt"]
                                == serde_json::to_value(attempt)?
                            && upstream["nativeReader"]["source"]
                                == serde_json::to_value(&owner.revision)?,
                        "descriptor did not bind the full actual execution and Native source"
                    );
                    let frozen = Frozen {
                        session: session.clone(),
                        run,
                        attempt,
                        spec: serde_json::to_value(&view.spec)?,
                        request_bytes: owner.durable.content(run, request.request.clone()).await?,
                        provenance_bytes: owner
                            .durable
                            .content(run, request.provenance.clone())
                            .await?,
                        request: serde_json::to_value(request)?,
                        upstream,
                        facts: facts(&owner.durable, run).await?,
                    };
                    tokio::fs::write(base.join("frozen.json"), serde_json::to_vec(&frozen)?)
                        .await?;
                    return Ok::<_, Box<dyn Error + Send + Sync>>(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        std::future::pending::<()>().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gone_native_reader_is_acked_and_completed_without_replaying_the_original_model() {
        let mut rig = Rig::new().expect("owned test directories");
        let mut child: Option<tokio::process::Child> = None;
        let posts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut wire: Option<MockAiServer> = None;
        let mut stage = "bootstrap";
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(180), async {
        let base = rig.directory.path().to_path_buf();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let boot = bootstrap(&base, format!("http://{}/v1", listener.local_addr()?), false).await?;
        wire = Some(serve(listener, posts.clone(), None).await?);
        let path = base.join("boot.json");
        tokio::fs::write(&path, serde_json::to_vec(&boot)?).await?;
        let child_test = format!("{}::model_reader_child", module_path!().split_once("::").ok_or("test module missing")?.1);
        child = Some(tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &child_test, "--nocapture"]).env(CHILD_ENV, &path)
            .env("MAKA_TEST_MODEL_CLEANUP_BARRIER", base.join("closed"))
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).kill_on_drop(true).spawn()?);
        let pid = child.as_ref().and_then(|child| child.id()).ok_or("owned child PID missing")?;
        let identity = tokio::task::spawn_blocking(move || ProcessIdentity::capture(pid)).await??;
        stage = "native_send_and_closed_barrier";
        while !tokio::fs::try_exists(base.join("frozen.json")).await? {
            if child.as_mut().ok_or("owned child missing")?.try_wait()?.is_some() {
                return Err("native model child ended before its durable barrier".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let frozen: Frozen = serde_json::from_slice(&tokio::fs::read(base.join("frozen.json")).await?)?;
        let original_identity: ProcessIdentity = serde_json::from_value(frozen.upstream["nativeReader"]["process"].clone())?;
        assert!(identity == original_identity, "admission did not stamp the actual child process");
        assert!(matches!(tokio::task::spawn_blocking({
            let identity = identity.clone(); move || maka_process::lifetime::observe(&identity)
        }).await??, ProcessObservation::Alive), "original source was not alive at the barrier");
        stage = "owned_kill_and_reap";
        let owned = child.as_mut().ok_or("owned child missing")?;
        owned.start_kill()?;
        assert!(!owned.wait().await?.success(), "owned child was not killed");
        child = None;
        let proof = tokio::task::spawn_blocking({
            let identity = identity.clone(); move || maka_process::lifetime::observe(&identity)
        }).await??;
        assert!(matches!(proof, ProcessObservation::Gone(ref proof) if proof.identity() == &original_identity), "fresh official observation did not prove the original process gone");
        stage = "same_root_new_native_factory";
        attach(&mut rig, &boot).await?;
        let client = rig.client.as_ref().ok_or("reopened client missing")?;
        loop {
            let work = call(client, "agent", "work", json!({"sessionId":frozen.session,"target":{"kind":"run","runId":frozen.run}})).await?;
            if work["execution"]["state"]["kind"] == "completed" { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stage = "full_original_evidence";
        let owner = rig.captured.lock().unwrap().clone().ok_or("new actual native factory missing")?;
        let view = owner.durable.frontier(frozen.run).await?;
        let original = &view.attempts[&frozen.attempt];
        assert!(view.terminal == Some(Terminal::Completed) && original.cleanup == OperationCleanup::Confirmed, "original model did not canonically complete after its physical ACK");
        assert!(serde_json::to_value(&view.spec)? == frozen.spec && view.current_attempt == Some(frozen.attempt), "original execution identity changed");
        let request = owner.durable.request(frozen.run, original.step).await?;
        assert!(serde_json::to_value(&request)? == frozen.request, "original request changed");
        assert!(owner.durable.content(frozen.run, request.request.clone()).await? == frozen.request_bytes, "original request bytes changed");
        assert!(original.admission.as_ref().ok_or("original admission lost")?.upstream == frozen.upstream, "original upstream descriptor changed");
        let all = facts(&owner.durable, frozen.run).await?;
        assert!(all.starts_with(&frozen.facts), "original canonical fact prefix changed");
        assert!(all.iter().filter(|fact| fact["fact"]["kind"] == "model_attempt_admitted").count() == 1, "original model was admitted again");
        assert!(all.iter().filter(|fact| fact["fact"]["kind"] == "model_attempt_prepared").count() == 1, "another model attempt was prepared");
        assert!(posts.load(Ordering::SeqCst) == 1, "original provider request was replayed");
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    })).catch_unwind().await;
        if let Some(mut owned) = child {
            let _ = owned.kill().await;
            let _ = owned.wait().await;
        }
        if let Some(wire) = wire {
            wire.shutdown().await;
        }
        let cleanup =
            AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), rig.finish()))
                .catch_unwind()
                .await;
        assert!(
            matches!(outcome, Ok(Ok(Ok(())))),
            "native cleanup recovery failed at static stage {stage}"
        );
        assert!(
            matches!(cleanup, Ok(Ok(ref errors)) if errors.is_empty()),
            "owned recovery Root cleanup did not settle"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn budget_child_failure_remains_failed_after_bounded_frontier_drops_cancelled_wait() {
        let mut rig = Rig::new().expect("owned test directories");
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), async {
        let session = rig.start().await?;
        rig.assemble_budget(&session, Some(110)).await?;
        // Logical State/Engine fixture only: no Native model launch or physical ACK is asserted.
        let attempt = rig.attempt().await?;
        let wait = WaitId::new();
        rig.append(vec![
            Fact::ModelClosed {
                attempt, outcome: maka_agent_facts::accounting::Outcome::Success, diagnostic: None,
                usage: maka_agent_facts::model::ModelUsage { input_tokens: Some(100), output_tokens: Some(10), ..Default::default() },
                protocol: serde_json::to_value(maka_agent_facts::context::ModelClosureProtocol {
                    model_time_ms: None,
                    finish_reason: maka_agent_facts::model::ModelFinishReason::Stop,
                    provider_options: None, cache_read_reported: None, response_id: None, model: None, timestamp: None, compaction: None, summary: None,
                })?,
            },
            Fact::BudgetCharged { tokens: 110 },
            Fact::WaitRegistered { wait, reason: WaitReason::Child { run: RunId::new() }, due_at: None },
        ], vec![]).await?;
        let driver = rig.driver.as_ref().ok_or("logical test driver missing")?;
        let run = driver.access.execution().run_id;
        let engine = maka_agent_engine::Engine::new(driver.state.clone());
        let initial = driver.state.frontier(run).await?;
        assert!(initial.waits.contains_key(&wait), "actual initial frontier lost the Child obligation");
        let first = engine.current_authority_unavailable(driver.access.claim().clone(), AuthorityStage::BackendScope, "logical bounded frontier test has no execution ports".into(), at()).await?;
        assert!(matches!(first, maka_agent_engine::DriverExit::Terminal { terminal: Terminal::Failed, .. }), "Child budget fence did not choose Failed");
        let bounded = driver.state.frontier(run).await?;
        assert!(bounded.revision == initial.revision + 2, "Child cancellation and failure did not form the selected two-fact settlement");
        assert!(bounded.terminal == Some(Terminal::Failed) && !bounded.waits.contains_key(&wait), "State did not return the terminal bounded frontier");
        assert!(bounded.attempts[&attempt].cleanup != OperationCleanup::Confirmed, "logical fixture fabricated a model cleanup ACK");
        let second = engine.current_authority_unavailable(driver.access.claim().clone(), AuthorityStage::BackendScope, "next bounded level".into(), at()).await?;
        assert!(matches!(second, maka_agent_engine::DriverExit::Terminal { terminal: Terminal::Failed, .. }), "next level flipped the Child failure to success");
        assert!(driver.state.frontier(run).await?.revision == bounded.revision, "next level appended another outcome");
        let history = driver.state.history(run, 0, 64).await?;
        assert!(history.windows(2).any(|pair| matches!(&pair[0].fact, Fact::WaitCancelled { wait: id, .. } if *id == wait)
            && matches!(&pair[1].fact, Fact::RunTerminated { terminal: Terminal::Failed, .. })), "Child cancellation was not committed with the selected failure");
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    })).catch_unwind().await;
        let cleanup =
            AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), rig.finish()))
                .catch_unwind()
                .await;
        assert!(
            matches!(result, Ok(Ok(Ok(())))),
            "Child bounded-frontier regression failed"
        );
        assert!(
            matches!(cleanup, Ok(Ok(ref errors)) if errors.is_empty()),
            "Child fixture cleanup did not settle"
        );
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_run_session_reuses_prompt_and_wire_prefix() -> TestResult<()> {
        use maka_agent_engine::{ports::Preparation, preparation::RequestSource};
        use maka_agent_facts::durable::Terminal;
        use maka_model::prompt::WireFormat;

        let mut rig = Rig::new()?;
        rig.model_overrides = json!({"llama3.2":{"apiProtocol":"openai-chat-completions"}});
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let outcome = AssertUnwindSafe(async {
            // Run 1: execute a tool round and terminate cleanly so Run 2 sees through_sequence > 0.
            let (_, run1_attempt1, _) = rig
                .record_model_request_for(Preparation::Initial, PrepareStepFor::Dispatch)
                .await?;
            let run1_output = "RUN1_HISTORICAL_OUTPUT_LINE\n".repeat(300);
            record_accepted_local_tool(&rig, run1_attempt1, "run1-call", &run1_output).await?;
            let (_, run1_attempt2, _) = rig
                .record_model_request_for(
                    Preparation::ToolContinuation {
                        attempt: run1_attempt1,
                    },
                    PrepareStepFor::Dispatch,
                )
                .await?;
            // Facts after Run 1's last prompt prefix, which Run 2 must replay on top of it.
            record_accepted_local_tool(&rig, run1_attempt2, "run1-call-2", "RUN1_TAIL_OUTPUT")
                .await?;
            rig.append(
                vec![Fact::RunTerminated {
                    terminal: Terminal::Completed,
                    diagnostic: None,
                }],
                vec![],
            )
            .await?;

            let run1_driver = rig.driver.take().ok_or("run1 driver missing")?;
            let owner = rig
                .captured
                .lock()
                .unwrap()
                .clone()
                .ok_or("captured owner missing")?;
            let state = run1_driver.state.clone();
            let run1_id = run1_driver.access.execution().run_id;
            let run1_view = state.frontier(run1_id).await?;
            let lease = rig.lease.as_ref().ok_or("session lease missing")?;
            let model1 = run1_driver.model()?;
            let source = model1.source.clone();
            let catalog = run1_driver.catalog.clone();

            // Admit and claim Run 2 in the SAME session (later message with through_sequence > 0).
            let run2_input = ContentBlob::json(&RunInput::Message {
                content: "Second user message in the same session".to_string().into(),
                request_fingerprint: None,
                source_messages: vec![],
            })?;
            let mut run2_spec = run1_view.spec.clone();
            run2_spec.turn_id = Uuid::new_v4().to_string();
            run2_spec.trigger = Trigger::Message {
                message_id: Uuid::new_v4().to_string(),
            };
            run2_spec.input = run2_input.reference().clone();
            let admission2 = Admission::new(run2_spec, at(), vec![run2_input]);
            let run2_id = admission2.run();
            state.admit(admission2).await?;
            let view2_init = state.frontier(run2_id).await?;
            let claim2 = state.claim(run2_id).await?;
            let access2 = owner.run_access(Arc::new(view2_init.spec.clone()), claim2, lease)?;
            let workers2 = TaskTracker::new();
            let cleanup2 = Evidence::default();
            let cells2 = RunCells::new(
                owner.clone(),
                access2.clone(),
                owner.code_executor.clone(),
                workers2.clone(),
                cleanup2.clone(),
            )?;
            let model2 = DriverModel {
                memory: None,
                state: state.clone(),
                history: state.session_history(
                    view2_init.spec.owner.clone(),
                    view2_init.spec.session_id.clone(),
                ),
                log: Arc::new(lease.store()),
                source,
                executor: owner.credentials.executor.clone(),
                resources: owner.services.model_preparation_resources(),
                execution: access2.execution().clone(),
                cancellation: CancellationToken::new(),
                cleanup: cleanup2.clone(),
                workers: workers2.clone(),
                original_cleanup: Default::default(),
                conversation: Default::default(),
                replay_cache: Default::default(),
                handoffs: owner.prompt_handoffs.clone(),
                preview: tokio::sync::watch::channel(None).0,
            };
            let driver2 = Arc::new(NativeDriver::new(
                owner.clone(),
                state.clone(),
                access2,
                catalog,
                owner.mcp_projects.base.clone(),
                NativeBackend::Model {
                    model: model2,
                    cells: Some(cells2),
                },
                CancellationToken::new(),
                cleanup2,
                workers2,
            ));
            rig.driver = Some(driver2);

            let driver = rig.driver.as_ref().unwrap();
            let model = driver.model()?;

            // Run 2 Step 1 extends Run 1's last prompt prefix instead of replaying the session.
            // A full replay before the hand-off is the oracle for its wire body.
            let view2_step1 = driver.state.frontier(run2_id).await?;
            let mut cold2_1 = model
                .prepare_step(
                    &view2_step1,
                    Preparation::Initial,
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let cold_prompt = cold2_1
                .prompt
                .take()
                .ok_or("missing cold dispatch prompt")?;
            let cold_wire = cold_prompt
                .model()
                .wire(WireFormat::ChatCompletions)
                .ok_or("missing cold wire")?
                .clone();
            let cold_items = read_wire_items(cold_wire.source).await?;
            cold_prompt.close().await?;
            model.clear_prompt_prefix();
            model1.hand_off_prompt_prefix();
            drop(run1_driver);
            let hot2_1 = model
                .prepare_step(
                    &view2_step1,
                    Preparation::Initial,
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s1 = model.prefix_reuse_stats();
            assert_eq!(s1.inherited_hits, 1);
            assert_eq!(s1.prompt_hits, 0);
            assert_eq!(
                hot2_1.request.source_capture,
                cold2_1.request.source_capture
            );
            assert_eq!(hot2_1.request.provenance, cold2_1.request.provenance);
            let hot_wire = hot2_1
                .prompt
                .as_ref()
                .ok_or("missing hot dispatch prompt")?
                .model()
                .wire(WireFormat::ChatCompletions)
                .ok_or("missing hot wire")?
                .clone();
            assert_eq!(read_wire_items(hot_wire.source).await?, cold_items);
            let step2_1 = hot2_1.request.step;
            let (attempt2_1, _) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot2_1, WireFormat::ChatCompletions)
                    .await?;
            let req2_1 = driver.state.request(run2_id, step2_1).await?;
            let capture2_1: RequestSource = serde_json::from_slice(
                &driver.state.content(run2_id, req2_1.source_capture).await?,
            )?;
            assert!(
                capture2_1.cut.through_sequence > 0,
                "Run 2 must have non-empty prior session history cut"
            );
            record_accepted_local_tool(&rig, attempt2_1, "run2-call-1", "RUN2_ROUND_1_OK").await?;

            // Run 2 Step 2 (warm): MUST hit BOTH prompt and wire prefix caches with through_sequence > 0
            // and produce byte-identical ChatCompletions wire output to a cold rebuild.
            let view2_step2 = driver.state.frontier(run2_id).await?;
            let mode2_2 = Preparation::ToolContinuation {
                attempt: attempt2_1,
            };
            let hot2_2 = model
                .prepare_step(
                    &view2_step2,
                    mode2_2.clone(),
                    driver,
                    PrepareStepFor::Dispatch,
                )
                .await?;
            let s2 = model.prefix_reuse_stats();
            assert_eq!(
                s2.prompt_hits, 1,
                "Run 2 Step 2 must reuse prompt prefix when through_sequence > 0"
            );
            // The oracle and the inherited opening both missed the in-Run prefix.
            assert_eq!(s2.prompt_misses, 2);
            assert_eq!(
                s2.wire_hits, 1,
                "Run 2 Step 2 must also reuse frozen wire prefix when through_sequence > 0"
            );
            // Independent cold history projection with cleared prefix caches must match hot output.
            assert_hot_request_matches_cold_oracle(&rig, &view2_step2, mode2_2, &hot2_2).await?;
            let (_, items2_2) =
                commit_hot_and_assert_wire_matches_cold(&rig, hot2_2, WireFormat::ChatCompletions)
                    .await?;
            let joined2_2 = items2_2
                .iter()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(joined2_2.contains("RUN1_HISTORICAL_OUTPUT_LINE"));
            assert!(joined2_2.contains("RUN1_TAIL_OUTPUT"));
            assert!(joined2_2.contains("RUN2_ROUND_1_OK"));

            Ok::<(), Box<dyn Error + Send + Sync>>(())
        })
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "cleanup: {cleanup:?}");
        match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_only_tool_in_a_real_cell_reports_calling_mode_without_dispatch() {
    let mut rig = Rig::new().expect("owned directories");
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(120), async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let attempt = rig.attempt().await?;
        let input = json!({"code":"await tools.ordinary_local({})","yield_time_ms":30000});
        let (key, sequence) = rig
            .tool(attempt, "exec", "direct-only-diagnostic", input.clone())
            .await?;
        let driver = rig.driver.as_ref().ok_or("driver missing")?;
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let (effect, source) = rig
            .cells
            .as_ref()
            .ok_or("cells missing")?
            .prepare(
                driver.context(&view, &key)?,
                "exec",
                &input,
                driver.catalog.clone(),
                CancellationToken::new(),
                CancellationToken::new(),
            )
            .await?;
        let owner = driver.original_effects.clone();
        rig.begin(
            effect,
            sequence,
            key.clone(),
            source,
            owner,
            Arc::new(AtomicBool::new(false)),
        )?;
        rig.complete().await?;
        let driver = rig.driver.as_ref().ok_or("driver missing")?;
        let view = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let cell = view
            .cells
            .values()
            .find(|cell| {
                matches!(&cell.owner,
                    maka_agent_facts::cells::CellOwner::Agent { call, .. } if call == &key.call
                )
            })
            .ok_or("actual Cell missing")?;
        let maka_agent_facts::cells::CellStatus::Interrupted { report } = &cell.status else {
            return Err("direct-only call did not interrupt the Cell".into());
        };
        let report: maka_agent_facts::cells::CellInterruption =
            serde_json::from_slice(&driver.state.content(view.run, report.clone()).await?)?;
        assert!(
            report.diagnostic.contains(
                "ordinary_local is a direct tool: call it outside exec, not through tools"
            ),
            "{}",
            report.diagnostic
        );
        assert!(
            cell.children.is_empty(),
            "direct-only member must not admit a nested effect"
        );
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "original cleanup: {cleanup:?}");
    match outcome {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => panic!("{error}"),
        Ok(Err(error)) => panic!("diagnostic observation deadline: {error}"),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

mod replay_origin_regressions {
    use super::*;
    use crate::owner::driver_model::{ReplayTarget, append_observed, current_context};
    use maka_agent_engine::{ModelSource, PreparedModel, preparation};
    use maka_agent_facts::{
        context::{
            CodexCompatibility, CodexRequestProvenance, ModelOperation, ModelRequestContext,
        },
        model::prompt_source::source::{
            AssistantRecipe, MessageRecipe, ReplayOrigin, json as source_json,
        },
    };
    use maka_model::prompt::{AssistantPart, Message, Prompt};

    async fn model(rig: &Rig, name: &str, hash: Option<&str>) -> TestResult<PreparedModel> {
        let NativeBackend::Model { model, .. } = &rig.driver.as_ref().unwrap().backend else {
            return Err("expected Native model fixture".into());
        };
        let mut prepared = model.source.capture().await?;
        prepared.provider.model = name.into();
        prepared.provider.kind = maka_model::ProviderKind::OpenaiResponses;
        prepared.provider.adapter = Some("codex-responses".into());
        prepared.options = json!({"openai":{"store":false}});
        prepared.context = Some(ModelRequestContext {
            operation: ModelOperation::Inference,
            provider_id: "chatgpt".into(),
            codex: Some(CodexRequestProvenance {
                connection_id: format!("connection-{name}"),
                account_id: Some(format!("account-{name}")),
                compatibility: hash.map(|hash| CodexCompatibility {
                    comp_hash: hash.into(),
                    fetched_at: 1,
                }),
            }),
            context_window: Some(128_000),
            model_context_window: Some(128_000),
            declared_window: Some(108_800),
        });
        Ok(prepared)
    }

    async fn builder(rig: &Rig) -> TestResult<preparation::PromptBuilder> {
        let driver = rig.driver.as_ref().unwrap();
        Ok(preparation::PromptBuilder::new(
            preparation::PreparationIo::new(&rig.lease.as_ref().unwrap().store())?,
            driver.owner.services.model_preparation_resources(),
            &driver.cancellation,
        )
        .await?)
    }

    async fn finish(
        rig: &Rig,
        builder: preparation::PromptBuilder,
        model: &PreparedModel,
        operation: ModelOperation,
    ) -> TestResult<maka_agent_engine::prepared_prompt::PreparedPrompt> {
        let settings = preparation::PromptSettings {
            operation,
            codex: model
                .context
                .as_ref()
                .and_then(|value| value.codex.as_ref()),
            language: Language::EN,
            provider: &model.provider,
            options: &model.options,
            context_window: Some(128_000),
            tool_choice: maka_model::ToolChoiceMode::Auto,
        };
        Ok(preparation::prepare_prompt(
            builder,
            &settings,
            &rig.driver.as_ref().unwrap().cancellation,
            None,
            ModelPurpose::Main,
            None,
        )
        .await?)
    }

    // Uses the same canonical append/decode path as snapshot_prompt, with a shifted outer directory.
    async fn recapture(
        rig: &Rig,
        model: &PreparedModel,
        source: &Prompt,
        operation: ModelOperation,
    ) -> TestResult<maka_agent_engine::prepared_prompt::PreparedPrompt> {
        let mut builder = builder(rig).await?;
        let result = async {
            builder.append(Message::user("replan boundary")).await?;
            let mut cursor = source
                .recipes()
                .ok_or_else(|| RunError::Internal("source recipes missing".into()))?
                .open(0);
            while let Some(recipe) = cursor.next().await? {
                if let Some(recipe) = ReplayTarget::new(model, operation).recipe(recipe).await? {
                    builder.append_recipe(&recipe).await?;
                }
            }
            Ok::<(), RunError>(())
        }
        .await;
        if let Err(error) = result {
            builder.close().await?;
            return Err(error.into());
        }
        finish(rig, builder, model, operation).await
    }

    async fn parts(prompt: &Prompt) -> TestResult<Vec<AssistantRecipe>> {
        let mut parts = Vec::new();
        let mut messages = prompt.recipes().ok_or("recipes missing")?.open(0);
        while let Some(message) = messages.next().await? {
            if let MessageRecipe::Assistant { content, .. } = message {
                let mut cursor = content.open(0);
                while let Some(part) = cursor.next().await? {
                    parts.push(part);
                }
            }
        }
        Ok(parts)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recapture_keeps_pinned_memory_distinct_from_identical_user_text() -> TestResult<()> {
        let mut rig = Rig::new()?;
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let model = model(&rig, "model", None).await?;
            let mut source = builder(&rig).await?;
            source.append(Message::user("same text")).await?;
            source.append_pinned_memory("same text".into()).await?;
            let source = source.finish().await?;
            let recaptured =
                recapture(&rig, &model, &source.model(), ModelOperation::Inference).await?;
            let directory = recaptured.recipes().ok_or("missing recaptured directory")?;
            let mut metadata = directory.open_metadata(0);
            let mut recipes = directory.open(0);
            let mut labels = Vec::new();
            let mut identities = Vec::new();
            while let Some(message) = metadata.next().await? {
                labels.push((
                    message.is_pinned_memory,
                    recipes.next().await?.unwrap().is_pinned_memory(),
                ));
                identities.push(message.logical_identity);
            }
            assert_eq!(labels, [(false, false), (false, false), (true, true)]);
            assert_eq!(identities[1], identities[2]);
            drop((metadata, recipes, directory));
            let mut unpinned = builder(&rig).await?;
            unpinned.append(Message::user("replan boundary")).await?;
            unpinned.append(Message::user("same text")).await?;
            let unpinned = unpinned.finish().await?;
            use crate::owner::driver_model::CoveredPrefix;
            assert_eq!(
                CoveredPrefix::capture(&recaptured).await?,
                CoveredPrefix::capture(&unpinned).await?,
            );
            unpinned.close().await?;
            recaptured.close().await?;
            source.close().await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = tokio::time::timeout(Duration::from_secs(30), rig.finish()).await?;
        match outcome {
            Ok(result) => result??,
            Err(panic) => std::panic::resume_unwind(panic),
        }
        assert!(cleanup.is_empty(), "{cleanup:?}");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frozen_replan_does_not_fill_a_producers_missing_hash() {
        let mut rig = Rig::new().expect("owned fixture");
        let result =
            AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), async {
                let session = rig.start().await?;
                rig.assemble(&session).await?;
                let original = model(&rig, "model-a", None).await?;
                let middle = model(&rig, "model-a", Some("3000")).await?;
                let target = model(&rig, "model-b", Some("3000")).await?;
                let mut source = builder(&rig).await?;
                for (text, producer) in [("unhashed", &original), ("compatible", &target)] {
                    append_observed(&mut source, Message::Assistant {
                    content: vec![AssistantPart::Reasoning {
                        text: text.into(),
                        provider_options: Some(json!({"openai":{
                            "itemId":text,"reasoningEncryptedContent":format!("opaque-{text}")
                        }})),
                    }],
                    provider_options: None,
                }, ReplayOrigin::observed(&producer.provider.model,
                    producer.context.as_ref().and_then(|value| value.codex.as_ref()))).await?;
                }
                let source = finish(&rig, source, &original, ModelOperation::Inference).await?;
                let middle_prompt =
                    recapture(&rig, &middle, &source.model(), ModelOperation::Inference).await?;
                let final_prompt = recapture(
                    &rig,
                    &target,
                    &middle_prompt.model(),
                    ModelOperation::Inference,
                )
                .await?;
                {
                    let output = parts(&final_prompt.model()).await?;
                    assert_eq!(
                        output.len(),
                        1,
                        "replan's enclosing certificate admitted an older unhashed item"
                    );
                    let AssistantRecipe::Reasoning {
                        provider_options: Some(options),
                        ..
                    } = &output[0]
                    else {
                        return Err("compatible reasoning disappeared".into());
                    };
                    let resources = rig
                        .driver
                        .as_ref()
                        .unwrap()
                        .owner
                        .services
                        .model_preparation_resources();
                    let work = resources.acquire_work().await?;
                    let value = source_json::field(
                        options,
                        &["openai", "reasoningEncryptedContent"],
                        work.budget(),
                    )
                    .await?
                    .ok_or("opaque reasoning missing")?;
                    assert!(
                        source_json::text_eq(&value.text()?, "opaque-compatible", work.budget())
                            .await?
                    );
                }
                final_prompt.close().await?;
                middle_prompt.close().await?;
                source.close().await?;
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            }))
            .catch_unwind()
            .await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(&result, Ok(Ok(Ok(())))),
            "origin replan regression failed: {result:?}"
        );
        assert!(cleanup.is_empty(), "origin fixture did not settle");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adopted_main_records_current_context_and_rechecks_each_tail_origin() {
        let mut rig = Rig::new().expect("owned fixture");
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let old = model(&rig, "model-a", Some("3000")).await?;
            let mut current = model(&rig, "model-a", Some("4000")).await?;
            let mut provenance = json!({"modelContext":old.context});
            current.context = current_context(&mut provenance, &current, ModelOperation::Inference)?;
            let recorded: Option<ModelRequestContext> =
                serde_json::from_value(provenance["modelContext"].clone())?;
            let recorded = recorded.ok_or("current context absent")?;
            assert_eq!(recorded.codex.as_ref().and_then(|value| value.compatibility.as_ref())
                .map(|value| value.comp_hash.as_str()), Some("4000"));
            assert_eq!(recorded.operation, ModelOperation::Inference);
            let mut source = builder(&rig).await?;
            append_observed(&mut source, Message::Assistant {
                content: vec![AssistantPart::CodexCompaction {
                    item: json!({"type":"compaction","id":"converted","encrypted_content":"opaque-4000"}),
                }], provider_options: None,
            }, ReplayOrigin::observed("model-a", current.context.as_ref()
                .and_then(|value| value.codex.as_ref()))).await?;
            append_observed(&mut source, Message::Assistant {
                content: vec![AssistantPart::Reasoning {
                    text: "old tail".into(),
                    provider_options: Some(json!({"openai":{
                        "itemId":"old-tail","reasoningEncryptedContent":"opaque-3000"
                    }})),
                }], provider_options: None,
            }, ReplayOrigin::observed("model-a", old.context.as_ref()
                .and_then(|value| value.codex.as_ref()))).await?;
            let source = finish(&rig, source, &old, ModelOperation::Inference).await?;
            let adopted = recapture(&rig, &current, &source.model(), ModelOperation::Inference).await?;
            {
                let output = parts(&adopted.model()).await?;
                assert_eq!(output.len(), 1, "adopted Main retained a tail certified only by its old hash");
                assert!(matches!(output[0], AssistantRecipe::CodexCompaction { .. }));
            }
            let compatible = model(&rig, "model-b", Some("4000")).await?;
            let via_b = recapture(&rig, &compatible, &adopted.model(), ModelOperation::Inference).await?;
            let changed = model(&rig, "model-b", Some("5000")).await?;
            assert!(recapture(&rig, &changed, &via_b.model(), ModelOperation::CodexCompaction)
                .await.is_err(), "replay through B relabelled A's native checkpoint as same-model B");
            via_b.close().await?;
            adopted.close().await?;
            source.close().await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })).catch_unwind().await;
        let cleanup = rig.finish().await;
        assert!(
            matches!(&result, Ok(Ok(Ok(())))),
            "compaction origin regression failed: {result:?}"
        );
        assert!(cleanup.is_empty(), "compaction fixture did not settle");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_compaction_checkpoint_satisfies_continuation_replay_boundary() {
        let mut rig = Rig::new().expect("owned fixture");
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble(&session).await?;
            let current = model(&rig, "model-a", Some("4000")).await?;
            let origin = ReplayOrigin::observed(
                "model-a",
                current.context.as_ref().and_then(|value| value.codex.as_ref()),
            );
            let checkpoint = Message::Assistant {
                content: vec![AssistantPart::CodexCompaction {
                    item: json!({"type":"compaction","id":"cp-1","encrypted_content":"opaque-4000"}),
                }],
                provider_options: None,
            };
            let mut checkpoint_only = builder(&rig).await?;
            append_observed(&mut checkpoint_only, checkpoint.clone(), origin).await?;
            assert!(!checkpoint_only.needs_continuation_cue());
            let prompt = finish(&rig, checkpoint_only, &current, ModelOperation::Inference).await?;
            maka_agent_engine::preparation::validate_replay_boundary(&prompt).await?;
            prompt.close().await?;

            let mut with_partial = builder(&rig).await?;
            append_observed(&mut with_partial, checkpoint, origin).await?;
            with_partial
                .append(Message::Assistant {
                    content: vec![AssistantPart::Text {
                        text: "Half output".into(),
                        provider_options: None,
                    }],
                    provider_options: None,
                })
                .await?;
            assert!(with_partial.needs_continuation_cue());
            crate::owner::driver_model::append_continuation_cue(Language::ZH_CN, &mut with_partial)
                .await?;
            assert!(!with_partial.needs_continuation_cue());
            let prompt = finish(&rig, with_partial, &current, ModelOperation::Inference).await?;
            maka_agent_engine::preparation::validate_replay_boundary(&prompt).await?;
            prompt.close().await?;

            let driver = rig.driver.as_ref().ok_or("driver missing")?;
            let r0 = driver.access.execution().run_id;
            rig.append(vec![Fact::RunTerminated { terminal: Terminal::Cancelled, diagnostic: None }], vec![]).await?;
            let view = driver.state.frontier(r0).await?;
            let history = driver.state.session_history(view.spec.owner, session);
            assert_eq!(history.continuation_source(r0, view.revision).await?.base, history.capture_before(r0).await?);
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(matches!(&result, Ok(Ok(Ok(())))), "{result:?}");
        assert!(cleanup.is_empty());
    }
}

mod tool_history;

mod goals;
mod permission_boundary;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_an_unconsumed_completion_notice() {
    let mut rig = Rig::new().unwrap();
    let result: TestResult<()> = async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let source = rig.driver.as_ref().unwrap().access.execution().clone();
        let route = owner.return_route(&source).await?;
        let mut request = serde_json::to_value(&route.backend)?;
        request["source"] = json!(source);
        request["workspace"] = json!(route.workspace);
        request["binding"] = json!(route.binding);
        let worker = format!("{}missing-worker", owner.prefix);
        for message in ["00-steer", "task"] {
            owner
                .store
                .register_message_completion(
                    &owner.prefix,
                    &worker,
                    message,
                    &session,
                    request.clone(),
                )
                .await?;
        }
        owner.deliver_completions().await?;
        assert!(
            owner
                .store
                .message_completions(&owner.prefix, None)
                .await?
                .is_empty()
        );
        let queue = owner.durable.queue();
        let pending = queue.steering(session.clone(), source.run_id).await?;
        let [notice] = pending.entries.as_slice() else {
            return Err("original caller did not get the pending notification".into());
        };
        let recovery = owner
            .prepare_notification(
                &source,
                &route,
                &crate::owner::external_recovery::recovery_request_id(source.run_id),
                |_| "Continue the interrupted turn.".into(),
                maka_agent_facts::message::MessageOrigin::Session {
                    hop_count: None,
                    execution: source.clone(),
                },
            )
            .await?
            .ok_or("recovery notification was not prepared")?;
        rig.append(
            vec![Fact::StopRequested {
                diagnostic: "user_requested_stop".into(),
                requester: maka_agent_facts::durable::StopRequester::User,
            }],
            vec![],
        )
        .await?;
        let message = notice.request.message_id.clone();
        assert_eq!(
            queue
                .resolve_message(session.clone(), message.clone())
                .await?,
            maka_agent_state::queue::MessageResolution::Cancelled
        );
        queue.rebuild(session.clone()).await?;
        for id in [message, recovery.message_id] {
            assert_eq!(
                queue.resolve_message(session.clone(), id).await?,
                maka_agent_state::queue::MessageResolution::Cancelled
            );
        }
        Ok(())
    }
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_turn_user_stop_holds_completion_notices() {
    use maka_agent_state::queue::Placement;
    let mut rig = Rig::new().unwrap();
    let result: TestResult<()> = async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let _producer = owner.producer_gate.lock().await;
        let source_a = rig.driver.as_ref().unwrap().access.execution().clone();
        let route = owner.return_route(&source_a).await?;
        rig.append(
            vec![Fact::RunTerminated {
                terminal: Terminal::Completed,
                diagnostic: None,
            }],
            vec![],
        )
        .await?;
        let view_a = owner.durable.frontier(source_a.run_id).await?;
        let mut spec_b = view_a.spec.clone();
        spec_b.turn_id = Uuid::new_v4().to_string();
        spec_b.trigger = Trigger::Message {
            message_id: Uuid::new_v4().to_string(),
        };
        let admission_b = maka_agent_state::Admission::new(spec_b.clone(), at(), vec![]);
        let run_b = admission_b.run();
        // Claim B under the scheduler's lock so it cannot start inference before the stop.
        let runs = owner.runs.state().await;
        owner.durable.admit(admission_b).await?;
        let _claim_b = owner.durable.claim(run_b).await?;
        drop(runs);
        let source_b = maka_agent_facts::durable::ExecutionIdentity {
            session_id: session.clone(),
            turn_id: spec_b.turn_id,
            run_id: run_b,
        };
        let make_req = |src: &maka_agent_facts::durable::ExecutionIdentity| -> TestResult<Value> {
            let mut req = serde_json::to_value(&route.backend)?;
            req["source"] = json!(src);
            req["workspace"] = json!(route.workspace);
            req["binding"] = json!(route.binding);
            Ok(req)
        };
        let queue = owner.durable.queue();

        // An already-queued Completion { caller: A } is moved to Held when user stops B,
        // and a subsequent completion arriving after the user Stop also lands in Held.
        let worker_pre = format!("{}missing-pre", owner.prefix);
        owner
            .store
            .register_message_completion(
                &owner.prefix,
                &worker_pre,
                "a-pre",
                &session,
                make_req(&source_a)?,
            )
            .await?;
        owner.deliver_completions().await?;
        owner
            .store
            .data_writer()?
            .write(owner.durable.stop_run_statement(
                run_b,
                FactId::new(),
                at(),
                maka_agent_facts::durable::StopRequester::User,
            ))
            .await?;
        let worker_2 = format!("{}missing-2", owner.prefix);
        owner
            .store
            .register_message_completion(
                &owner.prefix,
                &worker_2,
                "a-2",
                &session,
                make_req(&source_a)?,
            )
            .await?;
        owner
            .store
            .register_message_completion(
                &owner.prefix,
                &worker_2,
                "b-2",
                &session,
                make_req(&source_b)?,
            )
            .await?;
        owner.deliver_completions().await?;
        assert!(
            owner
                .store
                .message_completions(&owner.prefix, None)
                .await?
                .is_empty()
        );
        let held_entries = queue.read(session.clone()).await?;
        assert_eq!(held_entries.entries.len(), 2);
        assert!(
            held_entries
                .entries
                .iter()
                .all(|e| e.placement == Placement::Held)
        );
        Ok(())
    }
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_did_not_fail_reports_no_failure_reason() {
    let mut rig = Rig::new().unwrap();
    let result: TestResult<()> = async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let run = rig.driver.as_ref().unwrap().access.execution().run_id;
        // A stopped Run whose executor was replaced ends on a diagnostic row.
        let diagnostic = "The external executor changed while the run was interrupted";
        rig.append(
            vec![Fact::RunTerminated {
                terminal: Terminal::Cancelled,
                diagnostic: Some(diagnostic.into()),
            }],
            vec![],
        )
        .await?;
        let result = owner.run_result(&session, run, &Terminal::Cancelled).await;
        assert_eq!(result.failure, None);
        let failed = owner.run_result(&session, run, &Terminal::Failed).await;
        assert_eq!(failed.failure, None);
        Ok(())
    }
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_result_extracts_last_message_and_failure_without_tail_rolloff_narration_leak_or_middle_slice()
 {
    use maka_agent_facts::{
        durable::ExternalTaskId,
        executor::Output,
        model::{ModelPart, TextKind},
    };
    let mut rig = Rig::new().unwrap();
    let result: TestResult<()> = async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let run1 = rig.driver.as_ref().unwrap().access.execution().run_id;

        // 1. Single run with early narration, a 40 KiB final message (with distinct head/tail),
        //    10 trailing thinking/tool rows (exceeding the 8-chunk tail page), and a failure diagnostic.
        let (_request, attempt, _at) = rig
            .record_model_request(maka_agent_engine::ports::Preparation::Initial)
            .await?;
        let long_reply = format!("BEGIN_MARKER\n{}\nEND_MARKER", "x".repeat(40_000));
        let mut facts = vec![
            Fact::ModelObserved {
                attempt,
                index: 0,
                part: ModelPart::Text {
                    text_kind: TextKind::Text,
                    text: "EARLY_NARRATION_SHOULD_NOT_LEAK".into(),
                    provider_options: None,
                },
                continuation: None,
            },
            Fact::ModelObserved {
                attempt,
                index: 1,
                part: ModelPart::Text {
                    text_kind: TextKind::Text,
                    text: long_reply.into(),
                    provider_options: None,
                },
                continuation: None,
            },
        ];
        for i in 0..10 {
            facts.push(Fact::ModelObserved {
                attempt,
                index: 2 + i,
                part: ModelPart::Text {
                    text_kind: TextKind::Thinking,
                    text: format!("thinking-{i}").into(),
                    provider_options: None,
                },
                continuation: None,
            });
        }
        facts.push(Fact::ModelClosed {
            attempt,
            outcome: maka_agent_facts::accounting::Outcome::Error,
            diagnostic: Some("HTTP 400 bad request".into()),
            usage: Default::default(),
            protocol: json!({"finishReason": "error"}),
        });
        facts.push(Fact::ModelCleanupObserved {
            attempt,
            cleanup: OperationCleanup::Confirmed,
        });
        facts.push(Fact::RunTerminated {
            terminal: Terminal::Failed,
            diagnostic: Some("HTTP 400 bad request".into()),
        });
        let committed = rig.append(facts, vec![]).await?;

        // 2. Admit a second external-worker Run in the SAME session to roll run1 off the
        //    session tail page, with early narration, newline-split deltas, and failure.
        let view1 = owner.durable.frontier(run1).await?;
        let mut spec2 = view1.spec.clone();
        spec2.turn_id = Uuid::new_v4().to_string();
        spec2.trigger = Trigger::Message {
            message_id: Uuid::new_v4().to_string(),
        };
        let exec_desc = ContentBlob::json(&json!({"executor": "claude"}))?;
        spec2.backend = BackendSpec::Executor {
            selection: maka_agent_facts::executor::Selection {
                executor: "external".into(),
                settings: Default::default(),
            },
            descriptor: exec_desc.reference().clone(),
        };
        let admission2 = maka_agent_state::Admission::new(spec2, at(), vec![exec_desc]);
        let run2 = admission2.run();
        owner.durable.admit(admission2).await?;
        let claim2 = owner.durable.claim(run2).await?;
        let view2 = owner.durable.frontier(run2).await?;
        let task = ExternalTaskId::new();
        let desc = ContentBlob::json(&json!({"task": task}))?;
        let ext_facts = vec![
            Fact::ExternalTaskPrepared {
                task,
                descriptor: desc.reference().clone(),
                live_workspace: false,
            },
            Fact::ExternalTaskAdmitted { task },
            Fact::ExternalTaskObserved {
                task,
                model_time_ms: None,
                index: 0,
                output: Output::OutputDelta {
                    message_id: "m1".into(),
                    text: "EARLY_EXTERNAL_NARRATION".into(),
                },
            },
            Fact::ExternalTaskObserved {
                task,
                model_time_ms: None,
                index: 1,
                output: Output::OutputDelta {
                    message_id: "m2".into(),
                    text: "Line one".into(),
                },
            },
            Fact::ExternalTaskObserved {
                task,
                model_time_ms: None,
                index: 2,
                output: Output::OutputDelta {
                    message_id: "m2".into(),
                    text: "\n".into(),
                },
            },
            Fact::ExternalTaskObserved {
                task,
                model_time_ms: None,
                index: 3,
                output: Output::OutputDelta {
                    message_id: "m2".into(),
                    text: "Line two".into(),
                },
            },
            Fact::ExternalTaskClosed {
                task,
                outcome: Terminal::Failed,
                diagnostic: Some("usage limit reached".into()),
                final_message: None,
            },
            Fact::ExternalTaskCleanupObserved {
                task,
                cleanup: OperationCleanup::Confirmed,
            },
            Fact::RunTerminated {
                terminal: Terminal::Failed,
                diagnostic: Some("usage limit reached".into()),
            },
        ];
        owner
            .durable
            .append(
                &claim2,
                (&view2).into(),
                ext_facts
                    .into_iter()
                    .map(|f| Change::new(f, at()))
                    .collect(),
                vec![desc],
            )
            .await?;
        drop(claim2);

        // Delayed lookup of run1 (after run2 in the same session) still returns exact head excerpt + failure.
        let r1 = owner.run_result(&session, run1, &Terminal::Failed).await;
        let reply = r1.reply.as_deref().expect("reply present");
        assert!(
            reply.starts_with("BEGIN_MARKER\n"),
            "must excerpt from start of last message, not middle: {}",
            &reply[..reply.len().min(80)]
        );
        assert!(
            reply.ends_with("\n… [truncated]"),
            "long reply must carry truncation marker"
        );
        assert!(
            !reply.contains("EARLY_NARRATION_SHOULD_NOT_LEAK"),
            "must not leak early narration"
        );
        assert_eq!(r1.failure.as_deref(), Some("HTTP 400 bad request"));

        let r2 = owner.run_result(&session, run2, &Terminal::Failed).await;
        assert_eq!(r2.reply.as_deref(), Some("Line one\nLine two"));
        assert_eq!(r2.failure.as_deref(), Some("usage limit reached"));
        let history = owner
            .durable
            .session_history(owner.run_owner(), session.clone());
        let cut = history.capture().await?;
        let sequence = history
            .fact_sequence(&cut, run1, committed.facts[1].id)
            .await?
            .ok_or("missing final reply address")?;
        let mut watch = rig
            .client
            .as_ref()
            .unwrap()
            .call(
                "agent",
                "watch".into(),
                json!({"sessionId": session, "after": sequence}),
                Attachments::new(),
            )
            .await?;
        watch.start().await?;
        assert!(matches!(watch.receive().await?, Reply::Subscribed));
        let events = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let Reply::Item { value } = watch.pull().await? else {
                    return Err("watch ended before replaying the event page".into());
                };
                if let crate::contract::DeliveryPage::Events { events, .. } =
                    serde_json::from_value(value)?
                {
                    return Ok::<_, Box<dyn Error + Send + Sync>>(events);
                }
            }
        })
        .await??;
        watch.cancel().await?;
        let mut turns = events
            .iter()
            .map(|event| (event.run_id, event.turn_id.as_str()))
            .collect::<Vec<_>>();
        turns.dedup();
        assert_eq!(
            turns,
            [
                (run1, view1.spec.turn_id.as_str()),
                (run2, view2.spec.turn_id.as_str())
            ]
        );

        Ok(())
    }
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    result.unwrap();
}

#[tokio::test]
async fn pending_completion_subscription_allows_idle_host_exit() {
    let mut rig = Rig::new().unwrap();
    let result: TestResult<()> = async {
        let session = rig.start().await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        // An unavailable completion can remain durable across Host lifetimes.
        owner
            .store
            .register_message_completion(
                &owner.prefix,
                &session,
                "task",
                &session,
                json!({"unavailable": true}),
            )
            .await?;
        rig.client.take().unwrap().close().await?;
        tokio::time::timeout(
            Duration::from_secs(5),
            rig.host
                .as_ref()
                .unwrap()
                .wait_until_idle(Duration::ZERO, Duration::ZERO),
        )
        .await??;
        assert!(
            owner
                .store
                .has_message_completions(&owner.prefix, &session, &session)
                .await?
        );
        Ok(())
    }
    .await;
    let cleanup = rig.finish().await;
    assert!(result.is_ok(), "{result:?}; {cleanup:?}");
    assert!(cleanup.is_empty(), "{cleanup:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completion_notification_survives_pending_message_edit() {
    use maka_agent_facts::message::{MessageOrigin, RootSourceMessage};
    use maka_agent_state::queue::{QueueCommand, QueueEdit};

    let mut rig = Rig::new().unwrap();
    let result: TestResult<()> = async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let _producer = owner.producer_gate.lock().await;
        let source = rig.driver.as_ref().unwrap().access.execution().clone();
        let route = owner.return_route(&source).await?;
        let mut request = serde_json::to_value(&route.backend)?;
        request["source"] = json!(source);
        request["workspace"] = json!(route.workspace);
        request["binding"] = json!(route.binding);
        let worker = format!("{}missing-worker", owner.prefix);
        owner
            .store
            .register_message_completion(&owner.prefix, &worker, "task", &session, request)
            .await?;
        let notification = owner
            .prepare_notification(
                &source,
                &route,
                "completion-edit",
                |_| "Task finished.".into(),
                MessageOrigin::SessionCompletion {
                    session_id: worker,
                    message_id: "task".into(),
                },
            )
            .await?
            .ok_or("notification not prepared")?;
        let entry = owner
            .store
            .message_completions(&owner.prefix, None)
            .await?
            .remove(0);
        owner
            .store
            .settle_message_completion(
                &owner.prefix,
                &entry.key,
                Some(serde_json::to_value(&notification)?),
            )
            .await?;

        // Resume settlement from the frozen subscription after a legal queue edit.
        let queue = owner.durable.queue();
        let mut edited_source: RootSourceMessage = serde_json::from_slice(
            &queue
                .content(
                    session.clone(),
                    notification.id.clone(),
                    notification.source.clone(),
                )
                .await?,
        )?;
        edited_source.unprepared_content.text = "Read the result and summarize it.".into();
        edited_source.message.content = edited_source.unprepared_content.clone();
        let mut input: RunInput = serde_json::from_slice(
            &queue
                .content(
                    session.clone(),
                    notification.id.clone(),
                    notification.spec.input.clone(),
                )
                .await?,
        )?;
        let RunInput::Message {
            content,
            source_messages,
            ..
        } = &mut input
        else {
            return Err("notification is not a message".into());
        };
        *content = edited_source.message.content.clone();
        *source_messages = vec![edited_source.clone()];
        let source_blob = ContentBlob::json(&edited_source)?;
        let input_blob = ContentBlob::json(&input)?;
        let mut edited = notification.clone();
        edited.source = source_blob.reference().clone();
        edited.spec.input = input_blob.reference().clone();
        queue
            .execute(
                session.clone(),
                QueueCommand {
                    id: FactId::try_from(Uuid::new_v4()).unwrap(),
                    at: at(),
                    expected_revision: queue.read(session.clone()).await?.revision,
                    edit: QueueEdit::Update {
                        request: Box::new(edited.clone()),
                    },
                },
                vec![source_blob, input_blob],
            )
            .await?;

        let mut wrong_identity = notification.clone();
        wrong_identity.message_id = "another-message".into();
        assert_eq!(
            owner.admit_notification(&wrong_identity).await.unwrap_err(),
            "agent_message_identity_changed"
        );
        assert!(owner.admit_notification(&notification).await?);
        owner.deliver_completions().await?;
        assert!(
            owner
                .store
                .message_completions(&owner.prefix, None)
                .await?
                .is_empty()
        );
        let pending = queue.read(session).await?;
        assert_eq!(
            pending.entries.len(),
            1,
            "settlement must not enqueue another notification"
        );
        assert_eq!(pending.entries[0].request, edited);
        Ok(())
    }
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compacted_history_checks_the_producing_requests_original_cut() {
    use maka_agent_engine::ports::Preparation;
    use maka_agent_facts::{
        context::{CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint},
        history_snapshot::RequestSource,
    };
    let mut rig = Rig::new().unwrap();
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        let NativeBackend::Model { model, .. } = &driver.backend else {
            unreachable!()
        };
        let summary_text = "Continue the original task.";
        rig.record_model_reply(Preparation::Initial, None).await?;
        let view = driver.state.frontier(run).await?;
        let mut main = model
            .prepare_step(
                &view,
                Preparation::Initial,
                driver,
                PrepareStepFor::Publication,
            )
            .await?;
        let encoded = ContentBlob::json(&main.request)?;
        main.contents.push(encoded.clone());
        rig.append(
            vec![Fact::StepPrepared {
                step: main.request.step,
                request: encoded.reference().clone(),
                adjudications: vec![],
            }],
            main.contents,
        )
        .await?;
        let (summary, summary_attempt, started) =
            rig.record_model_request(Preparation::Summary).await?;
        let observe = || {
            model_recovery::call(
                rig.client.as_ref().unwrap(),
                "agent",
                "observe",
                json!({"sessionId": session}),
            )
        };
        let observed = observe().await?;
        assert_eq!(
            observed["compacting"],
            json!({"id": summary.step, "startedAt": started.0}),
        );
        rig.finish_model_request(summary_attempt, Some(summary_text))
            .await?;
        assert_eq!(observe().await?["compacting"], Value::Null);
        let capture: RequestSource = serde_json::from_slice(
            &driver
                .state
                .content(run, summary.source_capture.clone())
                .await?,
        )?;
        assert_ne!(
            capture.cut.digest, capture.current.digest,
            "the original request cut must differ from its later live frontier"
        );
        for (digest, accepted) in [
            (summary.source_digest.clone(), true),
            (capture.current.digest.clone(), false),
        ] {
            let baseline = ContentBlob::json(&CompactedContext {
                summary_origin: None,
                source_capture: summary.source_capture.clone(),
                checkpoint: ContextCheckpoint {
                    mode: CheckpointMode::Standalone,
                    covered_through: capture.current.through_sequence,
                    source_digest: digest,
                    previous_checkpoint_id: None,
                    summary: CheckpointContent::Text(summary_text.into()),
                    summary_step_id: summary.step,
                },
                native: None,
            })?;
            let published = rig
                .append(
                    vec![Fact::ContextCompacted {
                        baseline: baseline.reference().clone(),
                    }],
                    vec![baseline],
                )
                .await;
            if accepted {
                published?;
                let view = driver.state.frontier(run).await?;
                model
                    .prepare_step(
                        &view,
                        Preparation::Initial,
                        driver,
                        PrepareStepFor::Publication,
                    )
                    .await?;
            } else {
                let error = published
                    .err()
                    .ok_or("checkpoint with the later frontier digest was accepted")?;
                assert!(
                    error.to_string().contains("original frozen summary source"),
                    "{error}"
                );
            }
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(
        matches!(&outcome, Ok(Ok(Ok(())))),
        "compaction source regression: {outcome:?}"
    );
    assert!(
        cleanup.is_empty(),
        "compaction fixture cleanup: {cleanup:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_admission_wakes_when_goal_or_session_lock_releases() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let result = async {
        let session = rig.start().await?;
        let owner = rig
            .captured
            .lock()
            .unwrap()
            .clone()
            .ok_or("owner missing")?;
        for is_goal in [true, false] {
            let goal = if is_goal {
                Some(owner.goals.gate.clone().lock_owned().await)
            } else {
                None
            };
            let ordered = if is_goal {
                None
            } else {
                Some(owner.runs.ordered(&session).await)
            };
            let mut wake = match owner.queue_admission(&session, true) {
                Ok(_) => return Err("contended admission unexpectedly acquired its locks".into()),
                Err(wake) => wake,
            };
            assert!(futures_util::poll!(&mut wake).is_pending());
            // An unrelated Session must still be admitted while this one waits.
            let other = owner
                .queue_admission("unrelated-session", false)
                .map_err(|_| "a contended admission blocked an unrelated Session")?;
            drop(other);
            drop(ordered);
            drop(goal);
            // Background goal reconciliation can take its queued turn on goals.gate
            // as our guard drops; follow the returned wake chain as queue.rs does.
            let admitted = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    wake.await;
                    match owner.queue_admission(&session, true) {
                        Ok(admitted) => return admitted,
                        Err(next) => wake = next,
                    }
                }
            })
            .await
            .map_err(|_| "released admission remained blocked")?;
            drop(admitted);
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }
    .await;
    let cleanup = rig.finish().await;
    result?;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_cancels_background_request_when_main_finishes() {
    use maka_agent_engine::{DriverExit, Engine, ports::Preparation};

    let mut rig = Rig::new().unwrap();
    rig.model_overrides = json!({"llama3.2":{"compactionThreshold":1_800}});
    let main_ready = Arc::new(tokio::sync::Notify::new());
    let listener =
        tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
    let release = main_ready.clone();
    let server = MockAiBuilder::new()
        .handler_async(move |req, _| {
            let release = release.clone();
            async move {
                Some(
                    if req.raw_body["tools"]
                        .as_array()
                        .is_some_and(|tools| !tools.is_empty())
                    {
                        release.notified().await;
                        TurnPlan::text("Main completed.")
                    } else {
                        TurnPlan::new()
                            .push_text("Background summary still running.")
                            .push(TurnEvent::Stall)
                    },
                )
            }
        })
        .start_with_listener(listener)
        .await
        .unwrap();
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble_model(&session, Budget { tokens:None, retries:0, deadline:None }, false).await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        rig.record_model_reply(Preparation::Initial, None).await?;
        let view = driver.state.frontier(run).await?;
        let mut main = driver.model()?.prepare_step(&view, Preparation::Initial, driver, PrepareStepFor::Publication).await?;
        let body = ContentBlob::json(&main.request)?;
        main.contents.push(body.clone());
        rig.append(vec![Fact::StepPrepared {
            step: main.request.step, request: body.reference().clone(), adjudications: vec![],
        }], main.contents).await?;
        let context: maka_agent_facts::context::RequestContextEvidence =
            serde_json::from_slice(&driver.state.content(run, main.request.provenance).await?)?;
        assert!((1_530..1_800).contains(&context.estimated_input_tokens), "{context:?}");

        let engine = Engine::new(driver.state.clone());
        let mut changes = driver.state.subscribe()?;
        let release_main = async {
            loop {
                changes.borrow_and_update();
                if let Some(background) = driver.state.frontier(run).await?.proactive_summary
                    && driver.state.history(run, 0, 128).await?.iter().any(|fact|
                        matches!(fact.fact, Fact::ModelFirstTokenObserved { attempt } if attempt == background)
                    )
                {
                    main_ready.notify_one();
                    return Ok::<_, Box<dyn Error + Send + Sync>>(background);
                }
                changes.changed().await?;
            }
        };
        let drive = async {
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                let exit = engine.drive(driver.access.claim().clone(), driver.clone(), CancellationToken::new()).await?;
                if !matches!(exit, DriverExit::Waiting { .. }) {
                    return Ok::<_, Box<dyn Error + Send + Sync>>(exit);
                }
                changes.changed().await?;
            }
        };
        let (background, exit) = tokio::try_join!(release_main, Box::pin(drive))?;
        assert!(matches!(exit, DriverExit::Terminal { terminal: Terminal::Completed, .. }), "{exit:?}");
        let history = driver.state.history(run, 0, 128).await?;
        let interruption = history.iter().find_map(|fact| match &fact.fact {
            Fact::ModelInterrupted { attempt, diagnostic } if *attempt == background => Some(diagnostic),
            _ => None,
        }).ok_or("background source was not interrupted")?;
        assert!(interruption.contains("cancel"), "{interruption}");
        assert!(history.iter().any(|fact| matches!(fact.fact,
            Fact::ModelCleanupObserved { attempt, cleanup: OperationCleanup::Confirmed } if attempt == background
        )));
        assert!(!history.iter().any(|fact| matches!(fact.fact,
            Fact::AttemptRecoveryRecorded { attempt, .. } if attempt == background
        )));
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    })).catch_unwind().await;
    main_ready.notify_one();
    server.shutdown().await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result.expect("background cancellation timed out").unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_background_summary_is_prepared_again_on_the_next_step() {
    use axum::{body::Body, http::StatusCode, response::IntoResponse};
    use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
    use maka_agent_facts::accounting::Outcome;
    use std::sync::atomic::AtomicUsize;

    const SUMMARY: &str = "Recovered background summary.";
    let mut rig = Rig::new().unwrap();
    rig.model_overrides = json!({"llama3.2":{"compactionThreshold":1_900}});
    let stop = CancellationToken::new();
    let main_ready = Arc::new(tokio::sync::Notify::new());
    let summaries = Arc::new(AtomicUsize::new(0));
    let (finals, mut final_request) = tokio::sync::mpsc::unbounded_channel();
    let listener =
        tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
    let (release, summary_posts, mains) = (
        main_ready.clone(),
        summaries.clone(),
        Arc::new(AtomicUsize::new(0)),
    );
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(
        move |request: axum::extract::Request| {
            let (release, summaries, mains, finals) =
                (release.clone(), summary_posts.clone(), mains.clone(), finals.clone());
            async move {
                let bytes = axum::body::to_bytes(request.into_body(), 4 * 1024 * 1024).await.unwrap();
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                let reply = |content: &str, finish: &str| {
                    let chunk = |delta: Value, finish: Value| format!("data: {}\n\n", json!({
                        "id":"background-retry","object":"chat.completion.chunk","created":1,"model":"llama3.2",
                        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
                    }));
                    let body = chunk(json!({"role":"assistant","content":content}), Value::Null)
                        + chunk(json!({}), json!(finish)).as_str() + "data: [DONE]\n\n";
                    ([("content-type", "text/event-stream")], Body::from(body)).into_response()
                };
                if request["tools"].as_array().is_none_or(Vec::is_empty) {
                    return if summaries.fetch_add(1, Ordering::SeqCst) == 0 {
                        (StatusCode::SERVICE_UNAVAILABLE, "upstream unavailable").into_response()
                    } else {
                        reply(SUMMARY, "stop")
                    };
                }
                match mains.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        release.notified().await;
                        reply("Partial.", "length")
                    }
                    1 => {
                        release.notified().await;
                        // Pushes the next Step past the threshold, so it must adopt a summary.
                        reply(&"Long output. ".repeat(600), "length")
                    }
                    _ => {
                        finals.send(bytes.to_vec()).unwrap();
                        reply("Done.", "stop")
                    }
                }
            }
        }
    ));
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
    });
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble_model(
            &session,
            Budget {
                tokens: None,
                retries: 1,
                deadline: None,
            },
            false,
        )
        .await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        rig.record_model_reply(Preparation::Initial, None).await?;
        let view = driver.state.frontier(run).await?;
        let mut main = driver
            .model()?
            .prepare_step(
                &view,
                Preparation::Initial,
                driver,
                PrepareStepFor::Publication,
            )
            .await?;
        let body = ContentBlob::json(&main.request)?;
        main.contents.push(body.clone());
        rig.append(
            vec![Fact::StepPrepared {
                step: main.request.step,
                request: body.reference().clone(),
                adjudications: vec![],
            }],
            main.contents,
        )
        .await?;

        // Each main reply waits until the current background summary has settled,
        // so the next Step observes the failure and then the recovered summary.
        let release_main = async {
            let mut changes = driver.state.subscribe()?;
            let mut failed = None;
            loop {
                changes.borrow_and_update();
                let view = driver.state.frontier(run).await?;
                if let Some(background) = view.proactive_summary {
                    let attempt = &view.attempts[&background];
                    if attempt.cleanup == OperationCleanup::Confirmed
                        && let Some(closed) = &attempt.closed
                    {
                        match failed {
                            None => {
                                assert_eq!(closed.outcome, Outcome::Error);
                                failed = Some(background);
                                main_ready.notify_one();
                            }
                            Some(first) if first != background => {
                                assert_eq!(closed.outcome, Outcome::Success);
                                main_ready.notify_one();
                                return Ok::<_, Box<dyn Error + Send + Sync>>(());
                            }
                            Some(_) => {}
                        }
                    }
                }
                changes.changed().await?;
            }
        };
        let engine = Engine::new(driver.state.clone());
        let drive = async {
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                let exit = engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?;
                if !matches!(exit, DriverExit::Waiting { .. }) {
                    return Ok::<_, Box<dyn Error + Send + Sync>>(exit);
                }
                changes.changed().await?;
            }
        };
        let ((), exit) = tokio::try_join!(release_main, Box::pin(drive))?;
        assert!(
            matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Completed,
                    ..
                }
            ),
            "{exit:?}"
        );
        // Compaction adopted the second background summary; no foreground Summary was sent.
        assert_eq!(summaries.load(Ordering::SeqCst), 2);
        let last = String::from_utf8(final_request.try_recv()?)?;
        assert!(last.contains(SUMMARY), "{last}");
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    stop.cancel();
    main_ready.notify_one();
    server.await.unwrap().unwrap();
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result.expect("background summary retry timed out").unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deterministic_422_background_summary_defers_in_soft_window_and_runs_foreground_at_hard_window()
 {
    use axum::{body::Body, http::StatusCode, response::IntoResponse};
    use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
    use maka_agent_facts::accounting::Outcome;
    use std::sync::atomic::AtomicUsize;

    let mut rig = Rig::new().unwrap();
    rig.model_overrides = json!({"llama3.2":{"compactionThreshold":1_900}});
    let stop = CancellationToken::new();
    let main_ready = Arc::new(tokio::sync::Notify::new());
    let summaries = Arc::new(AtomicUsize::new(0));
    let mains = Arc::new(AtomicUsize::new(0));
    let listener =
        tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
    let (release, summary_posts, main_posts) =
        (main_ready.clone(), summaries.clone(), mains.clone());
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |request: axum::extract::Request| {
            let (release, summaries, mains) =
                (release.clone(), summary_posts.clone(), main_posts.clone());
            async move {
                let bytes = axum::body::to_bytes(request.into_body(), 4 * 1024 * 1024)
                    .await
                    .unwrap();
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                let reply = |content: &str, finish: &str| {
                    let chunk = |delta: Value, finish: Value| {
                        format!(
                            "data: {}

",
                            json!({
                                "id":"bg-422","object":"chat.completion.chunk","created":1,"model":"llama3.2",
                                "choices":[{"index":0,"delta":delta,"finish_reason":finish}]
                            })
                        )
                    };
                    let body = chunk(json!({"role":"assistant","content":content}), Value::Null)
                        + chunk(json!({}), json!(finish)).as_str()
                        + "data: [DONE]

";
                    ([("content-type", "text/event-stream")], Body::from(body)).into_response()
                };
                if request["tools"].as_array().is_none_or(Vec::is_empty) {
                    summaries.fetch_add(1, Ordering::SeqCst);
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        json!({"error":{"message":"summary payload rejected"}}).to_string(),
                    )
                        .into_response();
                }
                match mains.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        // Hold first main until background 422 settles.
                        release.notified().await;
                        reply("Soft step 1.", "length")
                    }
                    1 => reply("Soft step 2.", "length"),
                    _ => {
                        // Push past declared window (1_900) to force foreground compaction.
                        reply(&"Overflowing content. ".repeat(600), "length")
                    }
                }
            }
        }),
    );
    let shutdown = stop.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
    });
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble_model(
            &session,
            Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            false,
        )
        .await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        rig.record_model_reply(Preparation::Initial, None).await?;
        let view = driver.state.frontier(run).await?;
        let mut main = driver
            .model()?
            .prepare_step(
                &view,
                Preparation::Initial,
                driver,
                PrepareStepFor::Publication,
            )
            .await?;
        let body = ContentBlob::json(&main.request)?;
        main.contents.push(body.clone());
        rig.append(
            vec![Fact::StepPrepared {
                step: main.request.step,
                request: body.reference().clone(),
                adjudications: vec![],
            }],
            main.contents,
        )
        .await?;

        let release_main = async {
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                let view = driver.state.frontier(run).await?;
                if let Some(background) = view.proactive_summary {
                    let attempt = &view.attempts[&background];
                    if attempt.cleanup == OperationCleanup::Confirmed
                        && let Some(closed) = &attempt.closed
                    {
                        assert_eq!(closed.outcome, Outcome::Error);
                        main_ready.notify_one();
                        return Ok::<_, Box<dyn Error + Send + Sync>>(());
                    }
                }
                changes.changed().await?;
            }
        };
        let engine = Engine::new(driver.state.clone());
        let drive = async {
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                let exit = engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?;
                if !matches!(exit, DriverExit::Waiting { .. }) {
                    return Ok::<_, Box<dyn Error + Send + Sync>>(exit);
                }
                changes.changed().await?;
            }
        };
        let ((), exit) = tokio::try_join!(release_main, Box::pin(drive))?;
        assert!(
            matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Failed,
                    ..
                }
            ),
            "{exit:?}"
        );
        // 3 main steps ran across soft window; only 1 background summary + 1 foreground hard-window
        // summary were sent (no repeated 422 on intermediate soft-window steps).
        assert_eq!(mains.load(Ordering::SeqCst), 3);
        assert_eq!(summaries.load(Ordering::SeqCst), 2);
        // Original 422 failure cause is preserved on the terminal foreground summary attempt.
        let history = driver.state.history(run, 0, 256).await?;
        let fg_closed = history
            .iter()
            .rev()
            .find_map(|fact| match &fact.fact {
                Fact::ModelClosed {
                    outcome: Outcome::Error,
                    protocol,
                    ..
                } => Some(protocol),
                _ => None,
            })
            .ok_or("missing terminal 422 ModelClosed")?;
        let failure: maka_agent_facts::context::ModelFailureProtocol =
            serde_json::from_value(fg_closed.clone())?;
        assert!(matches!(
            failure.failure,
            maka_model::ModelError::Http { status: 422, .. }
        ));
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    stop.cancel();
    main_ready.notify_one();
    server.await.unwrap().unwrap();
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result.expect("422 deferral test timed out").unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_proactive_summary_with_active_model_wait_falls_back_to_foreground_compaction()
{
    use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
    use maka_mock_ai::FinishReason;

    const SUMMARY: &str = "Foreground fallback summary.";
    let mut rig = Rig::new().unwrap();
    rig.model_overrides = json!({"llama3.2":{"compactionThreshold":1_900}});
    let listener =
        tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
    let mut server = MockAiBuilder::new()
        .interactive(8)
        .start_with_listener(listener)
        .await
        .unwrap();
    let mut turns = server.take_interactive_rx().unwrap();
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble_model(
            &session,
            Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            false,
        )
        .await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        rig.record_model_reply(Preparation::Initial, None).await?;
        let view = driver.state.frontier(run).await?;
        let mut main = driver
            .model()?
            .prepare_step(&view, Preparation::Initial, driver, PrepareStepFor::Publication)
            .await?;
        let body = ContentBlob::json(&main.request)?;
        main.contents.push(body.clone());
        rig.append(
            vec![Fact::StepPrepared {
                step: main.request.step,
                request: body.reference().clone(),
                adjudications: vec![],
            }],
            main.contents,
        )
        .await?;

        let is_summary = |handle: &maka_mock_ai::TurnHandle| {
            handle.body()["tools"].as_array().is_none_or(Vec::is_empty)
        };
        let orchestrate = async {
            let mut changes = driver.state.subscribe()?;
            let mut first_main = None;
            let mut bg_summary = None;
            while first_main.is_none() || bg_summary.is_none() {
                let turn = turns.recv().await.ok_or("mock-ai channel closed early")?;
                if is_summary(&turn) {
                    turn.delta("Partial background summary").await;
                    bg_summary = Some(turn);
                } else {
                    first_main = Some(turn);
                }
            }
            let first_main = first_main.unwrap();
            let bg_summary = bg_summary.unwrap();
            let background = loop {
                changes.borrow_and_update();
                if let Some(background) = driver.state.frontier(run).await?.proactive_summary
                    && driver.state.history(run, 0, 256).await?.iter().any(|fact| {
                        matches!(fact.fact, Fact::ModelFirstTokenObserved { attempt } if attempt == background)
                    })
                {
                    break background;
                }
                changes.changed().await?;
            };
            first_main.delta("Long output. ".repeat(600)).await;
            first_main.finish_with(FinishReason::Length).await;
            loop {
                changes.borrow_and_update();
                let view = driver.state.frontier(run).await?;
                if view.waits.values().any(|wait| {
                    wait.satisfied.is_none()
                        && wait.cancelled.is_none()
                        && wait.due_at.is_none()
                        && matches!(wait.reason, WaitReason::Model { attempt } if attempt == background)
                }) {
                    break;
                }
                changes.changed().await?;
            }
            bg_summary.truncate_eof().await;
            let fg_summary = turns.recv().await.ok_or("foreground summary missing")?;
            assert!(is_summary(&fg_summary));
            fg_summary.reply_text(SUMMARY);
            let final_main = turns.recv().await.ok_or("final main turn missing")?;
            assert!(!is_summary(&final_main));
            let final_body = final_main.body().to_string();
            assert!(final_body.contains(SUMMARY), "{final_body}");
            final_main.reply_text("Done.");
            Ok::<_, Box<dyn Error + Send + Sync>>(background)
        };
        let engine = Engine::new(driver.state.clone());
        let drive = async {
            let mut changes = driver.state.subscribe()?;
            loop {
                changes.borrow_and_update();
                let exit = engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?;
                if !matches!(exit, DriverExit::Waiting { .. }) {
                    return Ok::<_, Box<dyn Error + Send + Sync>>(exit);
                }
                changes.changed().await?;
            }
        };
        let (background, exit) = tokio::try_join!(orchestrate, Box::pin(drive))?;
        assert!(
            matches!(exit, DriverExit::Terminal { terminal: Terminal::Completed, .. }),
            "{exit:?}"
        );
        let history = driver.state.history(run, 0, 512).await?;
        let wait_id = history
            .iter()
            .find_map(|fact| match fact.fact {
                Fact::WaitRegistered {
                    wait,
                    reason: WaitReason::Model { attempt },
                    due_at: None,
                } if attempt == background => Some(wait),
                _ => None,
            })
            .ok_or("expected proactive summary WaitReason::Model")?;
        let interrupted_rev = history
            .iter()
            .find_map(|fact| match fact.fact {
                Fact::ModelInterrupted { attempt, .. } if attempt == background => {
                    Some(fact.revision)
                }
                _ => None,
            })
            .ok_or("expected interrupted proactive summary")?;
        let satisfied_rev = history
            .iter()
            .find_map(|fact| match fact.fact {
                Fact::WaitSatisfied { wait, .. } if wait == wait_id => Some(fact.revision),
                _ => None,
            })
            .ok_or("expected proactive summary wait to be satisfied")?;
        assert!(interrupted_rev < satisfied_rev, "{interrupted_rev} >= {satisfied_rev}");
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    drop(turns);
    server.shutdown().await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result
            .expect("interrupted background summary fallback timed out")
            .unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continue_from_history_enforces_retry_budget_and_resets_after_success() {
    use axum::{body::Body, response::IntoResponse};
    use maka_agent_engine::{DriverExit, Engine};
    use std::sync::atomic::AtomicUsize;

    async fn run_truncated_scenario(
        retries: u32,
        replies: Vec<(&'static str, Option<&'static str>)>,
    ) -> (Terminal, usize, Vec<i64>) {
        let mut rig = Rig::new().unwrap();
        let stop = CancellationToken::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let replies = Arc::new(replies);
        let listener =
            tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
        let (hits_srv, replies_srv) = (hits.clone(), replies.clone());
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |_request: axum::extract::Request| {
                let (hits, replies) = (hits_srv.clone(), replies_srv.clone());
                async move {
                    let index = hits.fetch_add(1, Ordering::SeqCst);
                    let (content, finish) =
                        replies.get(index).copied().unwrap_or(("truncated", None));
                    let chunk = |delta: Value, finish: Value| {
                        format!(
                            "data: {}

",
                            json!({
                                "id": format!("cfh-{index}"),
                                "object": "chat.completion.chunk",
                                "created": 1,
                                "model": "llama3.2",
                                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
                            })
                        )
                    };
                    let mut body = chunk(
                        json!({"role": "assistant", "content": content}),
                        Value::Null,
                    );
                    if let Some(reason) = finish {
                        body.push_str(&chunk(json!({}), json!(reason)));
                        body.push_str(
                            "data: [DONE]

",
                        );
                    }
                    ([("content-type", "text/event-stream")], Body::from(body)).into_response()
                }
            }),
        );
        let shutdown = stop.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
        });
        let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
            let session = rig.start().await?;
            rig.assemble_model(
                &session,
                Budget {
                    tokens: None,
                    retries,
                    deadline: None,
                },
                false,
            )
            .await?;
            let driver = rig.driver.as_ref().unwrap();
            let run = driver.access.execution().run_id;
            let engine = Engine::new(driver.state.clone());
            let mut changes = driver.state.subscribe()?;
            let terminal = loop {
                changes.borrow_and_update();
                match engine
                    .drive(
                        driver.access.claim().clone(),
                        driver.clone(),
                        CancellationToken::new(),
                    )
                    .await?
                {
                    DriverExit::Terminal { terminal, .. } => break terminal,
                    DriverExit::Waiting {
                        due_at: Some(due), ..
                    } => {
                        let now = at();
                        let wait = Duration::from_millis(due.0.saturating_sub(now.0) as u64 + 5);
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            res = changes.changed() => { res?; }
                        }
                    }
                    DriverExit::Waiting { due_at: None, .. } => {
                        changes.changed().await?;
                    }
                    other => panic!("unexpected driver exit: {other:?}"),
                }
            };
            let history = driver.state.history(run, 0, 256).await?;
            let delays: Vec<i64> = history
                .iter()
                .filter_map(|recorded| match recorded.fact {
                    Fact::RetryCharged { due_at, .. } => Some(due_at.0 - recorded.at.0),
                    _ => None,
                })
                .collect();
            Ok::<_, Box<dyn Error + Send + Sync>>((terminal, hits.load(Ordering::SeqCst), delays))
        }))
        .catch_unwind()
        .await;
        stop.cancel();
        server.await.unwrap().unwrap();
        let cleanup = rig.finish().await;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        match result {
            Ok(result) => result
                .expect("continue-from-history scenario timed out")
                .unwrap(),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    // Consecutive ContinueFromHistory truncations spend the streak budget with 250ms, 500ms backoff and stop.
    let (terminal, hits, delays) = run_truncated_scenario(2, vec![]).await;
    assert_eq!(terminal, Terminal::Failed);
    assert_eq!(hits, 3);
    assert_eq!(delays, vec![250, 500]);

    // A foreground ModelClosed(Success) resets both budget and backoff for subsequent Steps.
    let (terminal, hits, delays) = run_truncated_scenario(
        1,
        vec![
            ("partial-1", None),
            ("continued", Some("length")),
            ("partial-2", None),
            ("Done.", Some("stop")),
        ],
    )
    .await;
    assert_eq!(terminal, Terminal::Completed);
    assert_eq!(hits, 4);
    assert_eq!(delays, vec![250, 250]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_checkpoint_survives_stop_and_is_used_by_the_next_message() {
    use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
    use std::sync::atomic::AtomicUsize;

    let mut rig = Rig::new().unwrap();
    let posts = Arc::new(AtomicUsize::new(0));
    let listener =
        tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
    let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
    let server = model_recovery::serve(listener, posts.clone(), Some(requests))
        .await
        .unwrap();
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let session = rig.start().await?;
        rig.assemble(&session).await?;
        let driver = rig.driver.as_ref().unwrap();
        let run = driver.access.execution().run_id;
        rig.record_model_reply(Preparation::Initial, None).await?;
        let view = driver.state.frontier(run).await?;
        let mut main = driver.model()?.prepare_step(&view, Preparation::Initial, driver, PrepareStepFor::Publication).await?;
        let encoded = ContentBlob::json(&main.request)?;
        main.contents.push(encoded.clone());
        rig.append(vec![Fact::StepPrepared {
            step: main.request.step,
            request: encoded.reference().clone(),
            adjudications: vec![],
        }], main.contents).await?;

        let summary_text = "Remember the reusable cobalt summary.";
        let (_, summary) = rig.record_model_reply(Preparation::Summary, Some(summary_text)).await?;
        rig.record_model_reply(
            Preparation::CompactionDeferred { main: main.request.step, summary },
            None,
        ).await?;
        assert!(driver.state.frontier(run).await?.baseline.is_none());
        rig.append(vec![Fact::StopRequested { diagnostic: "user_requested_stop".into(), requester: maka_agent_facts::durable::StopRequester::User }], vec![]).await?;
        let exit = Engine::new(driver.state.clone())
            .drive(driver.access.claim().clone(), driver.clone(), CancellationToken::new())
            .await?;
        assert!(matches!(exit, DriverExit::Terminal { terminal: Terminal::Cancelled, .. }), "{exit:?}");

        let owner = driver.owner.clone();
        owner.durable.rebuild(run).await?;
        let history = owner.durable.history(run, 0, 64).await?;
        assert!(matches!(history.last_chunk::<2>(), Some([checkpoint, ended])
            if matches!(checkpoint.fact, Fact::ContextCompacted { .. })
                && matches!(ended.fact, Fact::RunTerminated { terminal: Terminal::Cancelled, .. })));

        let cells = rig.cells.as_ref().unwrap();
        cells.coordinator.shutdown().await?;
        driver.workers.close();
        driver.workers.wait().await;
        assert!(cells.original_cleanup_confirmed().await?);
        rig.work_effects.as_ref().unwrap().settle().await?;
        rig.lease.take().unwrap().finish();
        rig.cells.take();
        rig.work_effects.take();

        let binding = &main.request.accounting.binding;
        let client = rig.client.as_ref().unwrap();
        let sent = model_recovery::call(client, "agent", "send", json!({
            "sessionId": session,
            "message": "The new message after Stop.",
            "delivery": "queue",
            "backend": {"kind":"model","connectionId":binding.connection_id,"modelId":binding.model},
        })).await?;
        assert!(matches!(sent["kind"].as_str(), Some("started" | "queued")), "{sent}");
        model_recovery::completed_message(client, &session, &sent["messageId"]).await?;
        let body = received.try_recv()?.to_string();
        assert!(body.contains(summary_text) && body.contains("The new message after Stop."), "{body}");
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    })).catch_unwind().await;
    server.shutdown().await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result.expect("compaction handoff timed out").unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

struct SupersededCompactionFixture {
    session: String,
    run: RunId,
    s1_started: UnixMillis,
    s1_duration_ms: u64,
    baseline_1: ContentBlob,
    baseline_2: ContentBlob,
    main_attempt: ModelAttemptId,
}

async fn setup_superseded_compaction_run(rig: &mut Rig) -> TestResult<SupersededCompactionFixture> {
    use maka_agent_engine::ports::Preparation;
    use maka_agent_facts::{
        context::{CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint},
        durable::AttemptRecovery,
        history_snapshot::RequestSource,
        tool_output::{AcceptedToolResult, DurableToolProjection},
    };

    let session = rig.start().await?;
    rig.assemble(&session).await?;
    let driver = rig.driver.as_ref().unwrap();
    let run = driver.access.execution().run_id;
    rig.record_model_reply(Preparation::Initial, None).await?;
    let view = driver.state.frontier(run).await?;
    let mut pre_main = driver
        .model()?
        .prepare_step(
            &view,
            Preparation::Initial,
            driver,
            PrepareStepFor::Publication,
        )
        .await?;
    let pre_main_body = ContentBlob::json(&pre_main.request)?;
    pre_main.contents.push(pre_main_body.clone());
    rig.append(
        vec![Fact::StepPrepared {
            step: pre_main.request.step,
            request: pre_main_body.reference().clone(),
            adjudications: vec![],
        }],
        pre_main.contents,
    )
    .await?;

    // Foreground Summary S1 with a deterministic 420ms execution span.
    let s1_duration_ms: u64 = 420;
    let (s1_request, s1_attempt, s1_started) =
        rig.record_model_request(Preparation::Summary).await?;
    let s1_closed_at = UnixMillis(s1_started.0 + s1_duration_ms as i64);
    let s1_text = "First foreground cobalt summary.";
    let view = driver.state.frontier(run).await?;
    driver
        .state
        .append(
            driver.access.claim(),
            (&view).into(),
            vec![
                Change::new(
                    Fact::ModelClosed {
                        attempt: s1_attempt,
                        outcome: maka_agent_facts::accounting::Outcome::Success,
                        diagnostic: None,
                        usage: Default::default(),
                        protocol: json!({
                            "finishReason": "stop",
                            "summary": { "kind": "text", "summary": { "text": s1_text } },
                        }),
                    },
                    s1_closed_at,
                ),
                Change::new(
                    Fact::ModelCleanupObserved {
                        attempt: s1_attempt,
                        cleanup: OperationCleanup::Confirmed,
                    },
                    s1_closed_at,
                ),
            ],
            vec![],
        )
        .await?;

    let s1_capture: RequestSource = serde_json::from_slice(
        &driver
            .state
            .content(run, s1_request.source_capture.clone())
            .await?,
    )?;
    let baseline_1 = ContentBlob::json(&CompactedContext {
        summary_origin: None,
        source_capture: s1_request.source_capture.clone(),
        checkpoint: ContextCheckpoint {
            mode: CheckpointMode::PreTurn,
            covered_through: s1_capture.current.through_sequence,
            source_digest: s1_request.source_digest.clone(),
            previous_checkpoint_id: None,
            summary: CheckpointContent::Text(s1_text.into()),
            summary_step_id: s1_request.step,
        },
        native: None,
    })?;
    let cp1_change = Change::new(
        Fact::ContextCompacted {
            baseline: baseline_1.reference().clone(),
        },
        UnixMillis(s1_closed_at.0 + 10),
    );
    let cp1_id = cp1_change.id;
    let view = driver.state.frontier(run).await?;
    driver
        .state
        .append(
            driver.access.claim(),
            (&view).into(),
            vec![cp1_change],
            vec![baseline_1.clone()],
        )
        .await?;

    // Produce a completed tool exchange after S1 so S2 has logical messages to summarize,
    // then continue into a Main step that retains compaction_recovery = Some(s1_attempt).
    let (m1_request, m1_attempt, _) = rig.record_model_request(Preparation::Initial).await?;
    assert_eq!(m1_request.compaction_recovery, Some(s1_attempt));
    let (tool, _) = rig
        .tool(m1_attempt, "exec", "post-s1-call", json!({ "code": "1" }))
        .await?;
    rig.finish_model_request(m1_attempt, None).await?;
    let returned = ContentBlob::json(&ToolReturn {
        schema_version: SCHEMA_VERSION,
        artifacts: vec![],
        body: ReturnedToolResult {
            output: ToolOutput::Text("Post-S1 tool output.".into()),
            projection: DurableToolProjection::Text {
                text: "Post-S1 tool output.".into(),
            },
            is_error: false,
            loaded_tools: Default::default(),
            display_budget_chars: None,
        },
    })?;
    let accepted = ContentBlob::json(&AcceptedToolResult::Local {
        result: returned.reference().clone(),
    })?;
    rig.append(
        vec![
            Fact::LocalToolReturned {
                tool: tool.clone(),
                settlement: ToolSettlement::Returned,
                result: returned.reference().clone(),
                is_error: false,
                cell_observation: None,
            },
            Fact::ToolResultAccepted {
                tool,
                result: accepted.reference().clone(),
                outcome: AcceptedResult::Succeeded,
            },
        ],
        vec![returned, accepted],
    )
    .await?;

    let (main_request, main_attempt, _) = rig
        .record_model_request(Preparation::ToolContinuation {
            attempt: m1_attempt,
        })
        .await?;
    assert_eq!(main_request.compaction_recovery, Some(s1_attempt));

    // A later proactive Summary S2 in the same Run supersedes S1 while Main keeps
    // its original compaction_recovery lineage marker pointing at S1.
    let view = driver.state.frontier(run).await?;
    let mut s2_prepared = driver
        .model()?
        .prepare_step(
            &view,
            Preparation::Summary,
            driver,
            PrepareStepFor::Publication,
        )
        .await?;
    let s2_body = ContentBlob::json(&s2_prepared.request)?;
    s2_prepared.contents.push(s2_body.clone());
    let s2_attempt = ModelAttemptId::new();
    let s2_text = "Second proactive amber summary.";
    rig.append(
        vec![
            Fact::ProactiveSummaryPrepared {
                step: s2_prepared.request.step,
                request: s2_body.reference().clone(),
                attempt: s2_attempt,
            },
            Fact::ModelAttemptAdmitted {
                attempt: s2_attempt,
                upstream: json!({ "fixture": "proactive-second" }),
            },
            Fact::ModelInterrupted {
                attempt: main_attempt,
                diagnostic: "context_length_exceeded".into(),
            },
            Fact::AttemptRecoveryRecorded {
                attempt: main_attempt,
                recovery: AttemptRecovery::ContextOverflow {
                    observed_output: false,
                },
            },
        ],
        s2_prepared.contents,
    )
    .await?;
    rig.finish_model_request(s2_attempt, Some(s2_text)).await?;

    let s2_capture: RequestSource = serde_json::from_slice(
        &driver
            .state
            .content(run, s2_prepared.request.source_capture.clone())
            .await?,
    )?;
    let baseline_2 = ContentBlob::json(&CompactedContext {
        summary_origin: None,
        source_capture: s2_prepared.request.source_capture.clone(),
        checkpoint: ContextCheckpoint {
            mode: CheckpointMode::PreTurn,
            covered_through: s2_capture.current.through_sequence,
            source_digest: s2_prepared.request.source_digest.clone(),
            previous_checkpoint_id: Some(cp1_id.to_string()),
            summary: CheckpointContent::Text(s2_text.into()),
            summary_step_id: s2_prepared.request.step,
        },
        native: None,
    })?;
    rig.append(
        vec![Fact::ContextCompacted {
            baseline: baseline_2.reference().clone(),
        }],
        vec![baseline_2.clone()],
    )
    .await?;

    Ok(SupersededCompactionFixture {
        session,
        run,
        s1_started,
        s1_duration_ms,
        baseline_1,
        baseline_2,
        main_attempt,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn superseded_compaction_recovery_is_not_readopted_on_run_termination() {
    use maka_agent_engine::{DriverExit, Engine};

    let mut rig = Rig::new().unwrap();
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let fx = setup_superseded_compaction_run(&mut rig).await?;
        let driver = rig.driver.as_ref().unwrap();

        rig.append(
            vec![Fact::StopRequested {
                diagnostic: "user_requested_stop".into(),
                requester: maka_agent_facts::durable::StopRequester::User,
            }],
            vec![],
        )
        .await?;
        let exit = Engine::new(driver.state.clone())
            .drive(
                driver.access.claim().clone(),
                driver.clone(),
                CancellationToken::new(),
            )
            .await?;
        assert!(
            matches!(
                exit,
                DriverExit::Terminal {
                    terminal: Terminal::Cancelled,
                    ..
                }
            ),
            "{exit:?}"
        );

        let history = driver.owner.durable.history(fx.run, 0, 128).await?;
        let compacted_count = history
            .iter()
            .filter(|fact| matches!(fact.fact, Fact::ContextCompacted { .. }))
            .count();
        assert_eq!(
            compacted_count, 2,
            "run termination must not re-adopt the superseded S1 checkpoint"
        );
        let frontier = driver.state.frontier(fx.run).await?;
        assert_eq!(
            frontier.baseline.as_ref(),
            Some(fx.baseline_2.reference()),
            "latest baseline must remain S2"
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result
            .expect("superseded compaction test timed out")
            .unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn historical_crossed_compaction_checkpoint_remains_readable_in_live_and_snapshot() {
    use crate::contract::ForkResult;
    use maka_agent_facts::session::ForkPosition;

    let mut rig = Rig::new().unwrap();
    let result = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(30), async {
        let fx = setup_superseded_compaction_run(&mut rig).await?;
        let driver = rig.driver.as_ref().unwrap();

        // Persist the historical shape written by older builds: a third ContextCompacted
        // re-adopting S1 right before RunTerminated, long after S1 closed and S2 adopted.
        let readopt_at = UnixMillis(fx.s1_started.0 + 5_000);
        let view = driver.state.frontier(fx.run).await?;
        driver
            .state
            .append(
                driver.access.claim(),
                (&view).into(),
                vec![
                    Change::new(
                        Fact::ModelClosed {
                            attempt: fx.main_attempt,
                            outcome: maka_agent_facts::accounting::Outcome::Error,
                            diagnostic: Some("context_length_exceeded".into()),
                            usage: Default::default(),
                            protocol: json!({ "finishReason": "error" }),
                        },
                        readopt_at,
                    ),
                    Change::new(
                        Fact::ModelCleanupObserved {
                            attempt: fx.main_attempt,
                            cleanup: OperationCleanup::Confirmed,
                        },
                        readopt_at,
                    ),
                    Change::new(
                        Fact::ContextCompacted {
                            baseline: fx.baseline_1.reference().clone(),
                        },
                        readopt_at,
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Cancelled,
                            diagnostic: Some("user_requested_stop".into()),
                        },
                        readopt_at,
                    ),
                ],
                vec![fx.baseline_1.clone()],
            )
            .await?;

        let check_history = async |session_id: &str| -> TestResult<()> {
            let client = rig.client.as_ref().unwrap();
            let page = model_recovery::call(
                client,
                "agent",
                "history",
                json!({
                    "sessionId": session_id,
                    "position": { "kind": "tail" },
                    "includeThinking": false,
                    "view": "conversation",
                }),
            )
            .await?;
            let chunks = page["chunks"]
                .as_array()
                .ok_or("history response missing chunks")?;
            let compactions: Vec<_> = chunks
                .iter()
                .filter(|chunk| chunk["role"] == "compaction")
                .collect();
            assert_eq!(compactions.len(), 3, "{page}");
            assert_eq!(
                compactions[2]["compaction"]["durationMs"].as_u64(),
                Some(fx.s1_duration_ms),
                "crossed re-adopted compaction must measure S1's actual execution span: {page}"
            );
            Ok(())
        };

        // Live history read must succeed without "compaction timing crossed another adopted checkpoint".
        check_history(&fx.session).await?;

        // Snapshot history read (via fork) must succeed with the same duration.
        let client = rig.client.as_ref().unwrap();
        let fork = model_recovery::call(
            client,
            "agent",
            "fork",
            json!({
                "sessionId": fx.session,
                "expectedRevision": driver.owner.session(&fx.session).await?.revision,
                "position": ForkPosition::End,
                "title": "Fork with historical crossed compaction",
                "labels": [],
            }),
        )
        .await?;
        let ForkResult::Forked { session: forked } = serde_json::from_value(fork.clone())? else {
            return Err(format!("fork rejected: {fork}").into());
        };
        check_history(&forked.id).await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(cleanup.is_empty(), "{cleanup:?}");
    match result {
        Ok(result) => result
            .expect("historical crossed compaction test timed out")
            .unwrap(),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_resumes_with_steering_indexed_at_its_original_delivery() {
    use crate::contract::ForkResult;
    use maka_agent_engine::{DriverExit, Engine, ports::Preparation};
    use maka_agent_facts::{
        context::{CheckpointContent, CheckpointMode, CompactedContext, ContextCheckpoint},
        history::{HistoryRowAddress, RowPosition},
        history_snapshot::RequestSource,
        message::MessageOrigin,
        session::ForkPosition,
    };
    use maka_agent_state::recall::SearchQuery;
    use std::sync::atomic::AtomicUsize;

    let mut rig = Rig::new().unwrap();
    let posts = Arc::new(AtomicUsize::new(0));
    let listener =
        tokio::net::TcpListener::from_std(rig.model_listener.try_clone().unwrap()).unwrap();
    let server = model_recovery::serve(listener, posts.clone(), None)
        .await
        .unwrap();
    let test = async {
        let session = rig.start().await?;
        rig.assemble_model(
            &session,
            Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            false,
        )
        .await?;
        let driver = rig.driver.as_ref().unwrap();
        let execution = driver.access.execution();
        let run = execution.run_id;
        let (_, first_attempt) = rig.record_model_reply(Preparation::Initial, None).await?;
        let steering_text = "Keep the cobalt marker in view.";
        let owner = &driver.owner;
        let notification = owner
            .prepare_notification(
                execution,
                &owner.return_route(execution).await?,
                "compaction-steering-message",
                |_| steering_text.into(),
                MessageOrigin::SessionCompletion {
                    session_id: session.clone(),
                    message_id: "finished-task".into(),
                },
            )
            .await?
            .ok_or("steering notification was not queued")?;
        let view = driver.state.frontier(run).await?;
        let mut pending = driver
            .model()?
            .prepare_step(
                &view,
                Preparation::Steering {
                    attempt: first_attempt,
                },
                driver,
                PrepareStepFor::Publication,
            )
            .await?;
        let body = ContentBlob::json(&pending.request)?;
        pending.contents.push(body.clone());
        let delivery = Change::new(
            Fact::StepPrepared {
                step: pending.request.step,
                request: body.reference().clone(),
                adjudications: vec![],
            },
            at(),
        );
        let anchor = delivery.id;
        driver
            .state
            .append_steering(
                driver.access.claim(),
                (&view).into(),
                vec![delivery],
                pending.contents,
                pending
                    .steering
                    .ok_or("steering was not prepared for delivery")?,
            )
            .await?;

        let recall = owner
            .durable
            .recall(view.spec.owner.clone(), owner.prefix.clone())?;
        let original_position = RowPosition {
            source_sequence: recall
                .capture(session.clone(), None)
                .await?
                .through_sequence,
            item_index: 0,
        };
        let summary_text = "The earlier turn is ready to continue.";
        let (summary, _) = rig
            .record_model_reply(Preparation::Summary, Some(summary_text))
            .await?;
        let capture: RequestSource = serde_json::from_slice(
            &driver
                .state
                .content(run, summary.source_capture.clone())
                .await?,
        )?;
        let baseline = ContentBlob::json(&CompactedContext {
            summary_origin: None,
            source_capture: summary.source_capture,
            checkpoint: ContextCheckpoint {
                mode: CheckpointMode::MidTurn {
                    anchor_event_id: anchor.to_string(),
                },
                covered_through: capture.current.through_sequence,
                source_digest: summary.source_digest,
                previous_checkpoint_id: None,
                summary: CheckpointContent::Text(summary_text.into()),
                summary_step_id: summary.step,
            },
            native: None,
        })?;
        rig.append(
            vec![Fact::ContextCompacted {
                baseline: baseline.reference().clone(),
            }],
            vec![baseline],
        )
        .await?;

        let source = owner
            .durable
            .session_history(owner.run_owner(), session.clone());
        let cut = source.capture().await?;
        let stop = CancellationToken::new();
        let mut external_history = Vec::new();
        crate::service::history::readable_context_into(
            &source,
            &cut,
            None,
            &mut external_history,
            &stop,
        )
        .await?;
        let external_history = String::from_utf8(external_history)?;
        assert!(external_history.contains(steering_text));
        assert!(external_history.contains(summary_text));
        let context = recall
            .context(
                session.clone(),
                notification.message_id.clone(),
                maka_agent_state::recall::ContextWindow {
                    before: 0,
                    after: 32,
                },
                Some(cut),
                None,
                stop,
            )
            .await?;
        assert!(
            context
                .messages
                .iter()
                .any(|msg| msg.role == maka_agent_state::recall::Role::Compaction
                    && msg.body == summary_text)
        );
        let original = model_recovery::call(rig.client.as_ref().unwrap(), "agent", "history", json!({
            "sessionId":session, "position":{"kind":"tail"}, "view":"text", "includeThinking":false
        })).await?;
        assert!(
            original["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["role"] == "compaction"
                    && row["text"]
                        .as_str()
                        .is_some_and(|text| text.contains(summary_text))),
            "{original}"
        );

        let engine = Engine::new(driver.state.clone());
        let mut changes = driver.state.subscribe()?;
        let exit = loop {
            changes.borrow_and_update();
            let exit = engine
                .drive(
                    driver.access.claim().clone(),
                    driver.clone(),
                    CancellationToken::new(),
                )
                .await?;
            if !matches!(exit, DriverExit::Waiting { .. }) {
                break exit;
            }
            changes.changed().await?;
        };
        if !matches!(
            exit,
            DriverExit::Terminal {
                terminal: Terminal::Completed,
                ..
            }
        ) {
            let view = driver.state.frontier(run).await?;
            return Err(format!(
                "compacted run returned {exit:?}; model interruption: {:?}",
                view.current_attempt
                    .and_then(|id| view.attempts.get(&id))
                    .and_then(|attempt| attempt.interrupted.as_deref()),
            )
            .into());
        }
        assert_eq!(
            posts.load(Ordering::SeqCst),
            1,
            "the compacted request must reach the provider"
        );

        let check_recall = async || -> TestResult<()> {
            let batch = recall
                .search(
                    SearchQuery {
                        terms: vec![steering_text.into()],
                        session_id: Some(session.clone()),
                        since: None,
                        until: None,
                        exclude: None,
                        limit: None,
                        transcript_only: false,
                    },
                    0,
                    0,
                    CancellationToken::new(),
                )
                .await?;
            let indexed: Vec<_> = batch
                .hits
                .into_iter()
                .map(|hit| (hit.anchor.message_id, hit.anchor.position))
                .collect();
            assert_eq!(
                indexed,
                vec![(notification.message_id.clone(), original_position)]
            );
            Ok(())
        };
        check_recall().await?;
        recall.rebuild(session.clone()).await?;
        check_recall().await?;

        let client = rig.client.as_ref().unwrap();
        let fork = model_recovery::call(
            client,
            "agent",
            "fork",
            json!({
                "sessionId": session,
                "expectedRevision": owner.session(&session).await?.revision,
                "position": ForkPosition::ThroughSourceTurn {
                    position: HistoryRowAddress::Live {
                        sequence: original_position.source_sequence,
                        fact: anchor,
                        item_index: original_position.item_index,
                    },
                },
                "title": "Fork through delivered steering",
                "labels": [],
            }),
        )
        .await?;
        let ForkResult::Forked { session: fork } = serde_json::from_value(fork.clone())? else {
            return Err(format!("steering fork was rejected: {fork}").into());
        };
        let through = recall
            .capture(fork.id.clone(), None)
            .await?
            .through_sequence;
        let found = model_recovery::call(
            client,
            "agent",
            "search",
            json!({
                "sessionId": fork.id,
                "through": through,
                "query": steering_text,
                "caseSensitive": true,
                "wholeWord": false,
                "includeInternal": false,
            }),
        )
        .await?;
        let matches = found["matches"]
            .as_array()
            .ok_or("fork search returned no match list")?;
        assert_eq!(matches.len(), 1, "{found}");
        assert_eq!(matches[0]["preview"], steering_text);
        let position: HistoryRowAddress = serde_json::from_value(matches[0]["position"].clone())?;
        assert!(
            matches!(
                position,
                HistoryRowAddress::Snapshot { sequence, fact, item_index, .. }
                    if sequence == original_position.source_sequence
                        && fact == anchor
                        && item_index == original_position.item_index
            ),
            "fork search did not return the original steering position: {position:?}"
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    };
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), test))
        .catch_unwind()
        .await;
    server.shutdown().await;
    let cleanup = rig.finish().await;
    assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
    assert!(cleanup.is_empty(), "{cleanup:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_path_reclone_keeps_conversations_usable_and_grouped_without_markers() {
    use futures_util::FutureExt;
    use std::panic::AssertUnwindSafe;

    let mut rig = Rig::new().expect("workspace reclone fixture");
    let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
        let run_git = |cwd: &std::path::Path, args: &[&str]| -> Result<(), String> {
            let output = std::process::Command::new("git")
                .current_dir(cwd)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .map_err(|e| format!("git {args:?}: {e}"))?;
            if !output.status.success() {
                return Err(format!(
                    "git {args:?} failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            Ok(())
        };

        let remote_a = rig.directory.path().join("remote-a");
        std::fs::create_dir_all(&remote_a)?;
        run_git(&remote_a, &["init"])?;
        std::fs::write(remote_a.join("before.txt"), "v1\n")?;
        run_git(&remote_a, &["add", "before.txt"])?;
        run_git(&remote_a, &["commit", "-m", "initial"])?;

        let root_workspace = rig.directory.path().join("workspace");
        let repo_a = root_workspace.join("repo-a");
        let repo_b = root_workspace.join("repo-b");
        std::fs::create_dir_all(&root_workspace)?;
        std::fs::create_dir_all(&repo_b)?;
        run_git(
            &root_workspace,
            &[
                "clone",
                remote_a.to_str().ok_or("invalid remote_a path")?,
                "repo-a",
            ],
        )?;
        let baseline_exclude = std::fs::read_to_string(repo_a.join(".git/info/exclude"))?;

        let _initial = rig.start().await?;
        let client = rig.client.as_ref().ok_or("client missing")?;

        let first = model_recovery::call(
            client,
            "agent",
            "create",
            json!({
                "title": "First conversation",
                "automaticTitle": false,
                "labels": [],
                "workspace": {"kind": "directory", "path": &repo_a},
            }),
        )
        .await?;
        let first_id = first["session"]["id"]
            .as_str()
            .ok_or("first session id missing")?
            .to_owned();
        let project_id = first["session"]["workspace"]["projectId"]
            .as_str()
            .ok_or("projectId missing on cloned git workspace")?
            .to_owned();

        let other = model_recovery::call(
            client,
            "agent",
            "create",
            json!({
                "title": "Other workspace conversation",
                "automaticTitle": false,
                "labels": [],
                "workspace": {"kind": "directory", "path": &repo_b},
            }),
        )
        .await?;
        let other_id = other["session"]["id"]
            .as_str()
            .ok_or("other session id missing")?
            .to_owned();

        let names = |dir: &std::path::Path| -> std::io::Result<Vec<std::ffi::OsString>> {
            let mut entries = std::fs::read_dir(dir)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            entries.sort();
            Ok(entries)
        };
        assert_eq!(
            names(&repo_a)?,
            vec![
                std::ffi::OsString::from(".git"),
                std::ffi::OsString::from("before.txt"),
            ]
        );
        assert_eq!(
            std::fs::read_to_string(repo_a.join(".git/info/exclude"))?,
            baseline_exclude
        );
        assert!(names(&repo_b)?.is_empty());

        run_git(&remote_a, &["rm", "before.txt"])?;
        std::fs::write(remote_a.join("after-reclone.txt"), "v2\n")?;
        run_git(&remote_a, &["add", "after-reclone.txt"])?;
        run_git(&remote_a, &["commit", "-m", "advance remote"])?;

        std::fs::remove_dir_all(&repo_a)?;
        run_git(
            &root_workspace,
            &[
                "clone",
                remote_a.to_str().ok_or("invalid remote_a path")?,
                "repo-a",
            ],
        )?;
        let recloned_exclude = std::fs::read_to_string(repo_a.join(".git/info/exclude"))?;

        let files = model_recovery::call(
            client,
            "agent",
            "listFiles",
            json!({
                "sessionId": &first_id,
                "path": null,
                "after": null,
            }),
        )
        .await?;
        let page: maka_fs_tools::files::FilePage = serde_json::from_value(files)?;
        assert_eq!(
            page.entries,
            vec![maka_fs_tools::files::FileEntry {
                path: maka_fs_tools::path::WorkspacePath::from_bytes(b"after-reclone.txt")?,
                kind: maka_fs_tools::files::FileKind::File,
            }]
        );

        let second = model_recovery::call(
            client,
            "agent",
            "create",
            json!({
                "title": "Second conversation after reclone",
                "automaticTitle": false,
                "labels": [],
                "workspace": {"kind": "directory", "path": &repo_a},
            }),
        )
        .await?;
        let second_id = second["session"]["id"]
            .as_str()
            .ok_or("second session id missing")?
            .to_owned();
        assert_eq!(second["session"]["workspace"]["projectId"], project_id);

        for scope in [
            json!({"kind": "workspace", "sessionId": &first_id}),
            json!({"kind": "project", "projectId": &project_id}),
        ] {
            let scoped = model_recovery::call(
                client,
                "agent",
                "list",
                json!({
                    "filter": "all",
                    "scope": scope,
                    "position": {"kind": "start"},
                }),
            )
            .await?;
            let scoped_ids: Vec<_> = scoped["sessions"]
                .as_array()
                .ok_or("scoped sessions missing")?
                .iter()
                .filter_map(|entry| entry["id"].as_str())
                .collect();
            assert!(scoped_ids.contains(&first_id.as_str()), "{scoped_ids:?}");
            assert!(scoped_ids.contains(&second_id.as_str()), "{scoped_ids:?}");
            assert!(!scoped_ids.contains(&other_id.as_str()), "{scoped_ids:?}");
        }
        assert_eq!(
            names(&repo_a)?,
            vec![
                std::ffi::OsString::from(".git"),
                std::ffi::OsString::from("after-reclone.txt"),
            ]
        );
        assert_eq!(
            std::fs::read_to_string(repo_a.join(".git/info/exclude"))?,
            recloned_exclude
        );
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    }))
    .catch_unwind()
    .await;
    let cleanup = rig.finish().await;
    assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
    assert!(cleanup.is_empty(), "{cleanup:?}");
}

mod replaced_antigravity_cell_recovery {
    use super::*;
    use crate::owner::driver::PreparedTool;
    use crate::owner::driver::tests::model_recovery::call;
    use maka_agent_facts::{
        cells::{CellEvent, CellId, CellInterruption, CellOwner, CellStatus, CellVmBinding},
        executor::{Selection, Settings},
        external_effects::{ExternalEffectDescriptor, ExternalEffectEvent, ExternalEffectKey},
        tool_call::ToolOrigin,
        tools::{ToolExecutor, ToolFuture},
    };

    struct Gate {
        entered: StdMutex<Option<oneshot::Sender<()>>>,
        release: StdMutex<Option<oneshot::Receiver<()>>>,
    }
    impl ToolExecutor for Gate {
        fn names(&self) -> Vec<String> {
            vec!["gate".into()]
        }
        fn invoke(&self, _: String, _: Value, _: CancellationToken) -> ToolFuture {
            let entered = self.entered.lock().unwrap().take().unwrap();
            let release = self.release.lock().unwrap().take().unwrap();
            Box::pin(async move {
                entered
                    .send(())
                    .map_err(|_| ToolError::Failed("gate observer lost".into()))?;
                release
                    .await
                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                Ok(json!("gate released"))
            })
        }
    }

    struct Seed {
        owner: Arc<Owner>,
        session: String,
        run: RunId,
        claim: maka_agent_state::DriverClaim,
        spec: RunSpec,
        task: ExternalTaskId,
        key: ExternalEffectKey,
        cell: CellId,
    }

    async fn setup_replaced_run_with_files(
        rig: &mut Rig,
        with_workspace_tools: bool,
        runtime: &str,
    ) -> Result<Seed, Box<dyn Error + Send + Sync>> {
        setup_run_with_runtimes(rig, with_workspace_tools, runtime, runtime).await
    }

    async fn setup_run_with_runtimes(
        rig: &mut Rig,
        with_workspace_tools: bool,
        runtime: &str,
        enabled: &str,
    ) -> Result<Seed, Box<dyn Error + Send + Sync>> {
        let session = if with_workspace_tools {
            let base = rig.directory.path().to_path_buf();
            let boot =
                model_recovery::bootstrap_with(&base, "http://127.0.0.1:1/v1".into(), |config| {
                    config["external"] = json!({"runtimes": {(enabled): true}});
                    config["permissions"]["requestPermissions"] = json!(false);
                    config["tools"] = json!([{
                        "name": "Write",
                        "description": "Write local file",
                        "target": {"kind": "import", "name": "files"},
                        "method": "write",
                        "nestable": true,
                        "result": "json",
                        "confirmation": "preapproved"
                    }]);
                })
                .await?;
            rig.attach_host(
                model_recovery::root(&base, false).await?,
                boot.deployment,
                boot.gateway,
                true,
                None,
            )
            .await?;
            let client = rig.client.as_ref().ok_or("catalog client missing")?;
            let created = call(
                client,
                "agent",
                "create",
                json!({
                    "title": "cleanup recovery",
                    "labels": [],
                    "workspace": {"kind": "directory", "path": base.join("workspace")}
                }),
            )
            .await?;
            created["session"]["id"]
                .as_str()
                .ok_or("created session id missing")?
                .to_owned()
        } else {
            rig.start_configured(None, |config| {
                config["external"] = json!({"runtimes": {(enabled): true}});
            })
            .await?
        };
        rig.assemble(&session).await?;
        let driver = rig.driver.take().unwrap();
        let owner = rig.captured.lock().unwrap().clone().unwrap();
        let original = driver
            .state
            .frontier(driver.access.execution().run_id)
            .await?;
        let mut spec = original.spec.clone();
        let selection = Selection {
            executor: "external".into(),
            settings: Settings {
                runtime: Some(runtime.into()),
                ..Settings::default()
            },
        };
        let backend_descriptor = ContentBlob::json(&json!({
            "selection": selection,
            "import": "external",
            "member": 0,
            "basis": "replaced-basis-fixture"
        }))?;
        let mut contents = vec![backend_descriptor.clone()];
        for reference in [
            Some(&spec.input),
            Some(&spec.system_prompt),
            (!with_workspace_tools).then_some(&spec.tool_selection),
            spec.compaction_prompt.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            contents.push(ContentBlob::new(
                driver
                    .state
                    .content(original.run, reference.clone())
                    .await?,
            ));
        }
        if with_workspace_tools {
            let live_catalog = owner.tool_catalog.for_run(
                owner.configuration.clone(),
                owner.workers.clone(),
                driver.access.clone(),
            )?;
            let selection_blob = ContentBlob::json(&crate::tools::SelectionSnapshot {
                definitions: live_catalog.definitions().cloned().collect(),
                direct_only: live_catalog.direct_only().names().into_iter().collect(),
                services: owner
                    .tool_basis
                    .iter()
                    .map(crate::tools::SelectedTool::declaration)
                    .collect(),
                internal_bindings: Default::default(),
            })?;
            spec.tool_selection = selection_blob.reference().clone();
            contents.push(selection_blob);
        }
        driver
            .state
            .append(
                driver.access.claim(),
                (&original).into(),
                vec![
                    Change::new(
                        Fact::StopRequested {
                            diagnostic: "template run finished".into(),
                            requester: StopRequester::User,
                        },
                        at(),
                    ),
                    Change::new(
                        Fact::RunTerminated {
                            terminal: Terminal::Cancelled,
                            diagnostic: None,
                        },
                        at(),
                    ),
                ],
                vec![],
            )
            .await?;
        drop(driver);
        if let Some(effects) = rig.work_effects.take() {
            effects.settle().await?;
        }
        if let Some(lease) = rig.lease.take() {
            lease.finish();
        }
        spec.turn_id = Uuid::new_v4().to_string();
        spec.trigger = Trigger::Message {
            message_id: Uuid::new_v4().to_string(),
        };
        spec.backend = BackendSpec::Executor {
            selection,
            descriptor: backend_descriptor.reference().clone(),
        };
        let ordered = owner.runs.ordered(&session).await;
        let admitted = owner
            .durable
            .admit(Admission::new(spec.clone(), at(), contents))
            .await?;
        let run = admitted.facts[0].run;
        let claim = owner.durable.claim(run).await?;
        drop(ordered);
        let task = ExternalTaskId::new();
        let key = ExternalEffectKey {
            task,
            operation: Uuid::new_v4(),
        };
        let cell = CellId::for_external(run, key);
        let task_source = maka_agent_facts::executor::Binding {
            executor_id: "external".to_string().try_into()?,
            package_id: "maka.agent".into(),
            entry_id: "maka.agent".into(),
            activation: "previous-activation".into(),
        };
        let task_descriptor = ContentBlob::json(&maka_agent_facts::executor::TaskDescriptor {
            protocol: maka_agent_facts::executor::NATIVE_TASK_PROTOCOL.into(),
            source: task_source.clone(),
            payload: json!({}),
        })?;
        let effect_descriptor = ContentBlob::json(&ExternalEffectDescriptor {
            schema_version: SCHEMA_VERSION,
            protocol: "fixture".into(),
            execution: ExecutionIdentity {
                session_id: session.clone(),
                turn_id: spec.turn_id.clone(),
                run_id: run,
            },
            key,
            origin: maka_agent_facts::tool_call::ToolOrigin::External {
                task,
                operation: key.operation,
                package_id: task_source.package_id,
                entry_id: task_source.entry_id,
                activation: task_source.activation,
            },
            operation_id: format!("external:{task}:{}", key.operation),
            name: "exec".into(),
            input: json!({}),
            definition: ToolDefinition {
                name: "exec".into(),
                description: "finite VM".into(),
                input_schema: json!({}),
                provider: None,
                freeform: None,
                output_schema: None,
            },
            catalog_digest: maka_agent_engine::digest(&json!({}))?,
            resources: vec![],
        })?;
        let head = owner.durable.frontier(run).await?;
        owner
            .durable
            .append(
                &claim,
                (&head).into(),
                vec![
                    Change::new(
                        Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_descriptor.reference().clone(),
                            live_workspace: true,
                        },
                        at(),
                    ),
                    Change::new(Fact::ExternalTaskAdmitted { task }, at()),
                ],
                vec![task_descriptor],
            )
            .await?;
        let head = owner.durable.frontier(run).await?;
        owner
            .durable
            .append(
                &claim,
                (&head).into(),
                vec![
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared {
                                key,
                                descriptor: effect_descriptor.reference().clone(),
                            },
                        },
                        at(),
                    ),
                    Change::new(
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Admitted {
                                key,
                                approval: None,
                            },
                        },
                        at(),
                    ),
                ],
                vec![effect_descriptor],
            )
            .await?;
        Ok(Seed {
            owner,
            session,
            run,
            claim,
            spec,
            task,
            key,
            cell,
        })
    }

    async fn setup_replaced_run(rig: &mut Rig) -> Result<Seed, Box<dyn Error + Send + Sync>> {
        setup_replaced_run_with_files(rig, false, "antigravity").await
    }

    async fn gone_vm_binding(
        owner: &Owner,
    ) -> Result<maka_code_runtime::VmBinding, Box<dyn Error + Send + Sync>> {
        let store = maka_code_runtime::CellStore::temporary().map_err(|error| error.message)?;
        let context =
            maka_code_runtime::CellContext::new(store, vec![]).map_err(|error| error.message)?;
        let vm = owner
            .code_executor
            .prepare_module(
                "text('done');".into(),
                Arc::new(Gate {
                    entered: StdMutex::new(None),
                    release: StdMutex::new(None),
                }),
                CancellationToken::new(),
                context,
            )
            .await?;
        let binding = vm.binding().clone();
        let (mut vm_changes, _) = owner.code_executor.physical_changes();
        vm_changes.borrow_and_update();
        let _ = vm.execute_bound().await;
        while !matches!(
            owner.code_executor.observe_binding(&binding).await,
            maka_code_runtime::RuntimeVmObservation::Gone(_)
        ) {
            vm_changes.changed().await?;
        }
        Ok(binding)
    }

    fn close_external_parent(
        task: ExternalTaskId,
        key: ExternalEffectKey,
    ) -> Result<(Vec<Change>, ContentBlob), Box<dyn Error + Send + Sync>> {
        let returned = ContentBlob::json(&json!({
            "kind": "failure",
            "settlement": "failed",
            "diagnostic": "Cell observation cancelled"
        }))?;
        let changes = vec![
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::CleanupObserved {
                        key,
                        cleanup: OperationCleanup::Confirmed,
                    },
                },
                at(),
            ),
            Change::new(
                Fact::ExternalEffect {
                    event: ExternalEffectEvent::Returned {
                        key,
                        output: returned.reference().clone(),
                        finish_turn: false,
                    },
                },
                at(),
            ),
            Change::new(
                Fact::ExternalTaskCleanupObserved {
                    task,
                    cleanup: OperationCleanup::Confirmed,
                },
                at(),
            ),
        ];
        Ok((changes, returned))
    }

    async fn drive_via_queue(
        owner: &Arc<Owner>,
        session: &str,
        run: RunId,
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        let mut physical = owner.physical_changes();
        physical.borrow_and_update();
        owner.wake_run(run).await?;
        loop {
            if !owner.runs.state().await.busy(session) {
                return Ok(());
            }
            physical.changed().await?;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopped_codex_retires_only_after_original_cleanup() {
        let mut rig = Rig::new().unwrap();
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_replaced_run_with_files(&mut rig, false, "codex").await?;
            let queued = call(rig.client.as_ref().unwrap(), "agent", "send", json!({
                "sessionId": seed.session, "message": "queued successor", "delivery": "queue",
                "backend": {"kind":"executor", "selection":{"executor":"external","settings":{"runtime":"codex"}}}
            })).await?;
            assert_eq!(queued["kind"], "queued", "{queued}");
            // Recreate the persisted pending request from before the activation changed.
            let queue = seed.owner.durable.queue();
            let pending = queue.read(seed.session.clone()).await?;
            let mut previous = pending.entries[0].request.clone();
            let current_backend = previous.spec.backend.clone();
            let BackendSpec::Executor { descriptor, .. } = &seed.spec.backend else { unreachable!() };
            let old = ContentBlob::new(seed.owner.durable.content(seed.run, descriptor.clone()).await?);
            previous.spec.backend = seed.spec.backend.clone();
            queue.execute(seed.session.clone(), maka_agent_state::queue::QueueCommand {
                id: FactId::new(), at: at(), expected_revision: pending.revision,
                edit: maka_agent_state::queue::QueueEdit::Update { request: Box::new(previous.clone()) },
            }, vec![old]).await?;
            let stop = FactId::new();
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &seed.claim,
                    (&head).into(),
                    vec![
                        Change::new(
                            Fact::Blocked {
                                blocker: BlockerId::new(),
                                reason: BlockerKind::CurrentAuthorityUnavailable {
                                    stage: AuthorityStage::BackendScope,
                                    diagnostic: "invalid execution input: agent_executor_changed"
                                        .into(),
                                },
                            },
                            at(),
                        ),
                        Change {
                            id: stop,
                            at: at(),
                            fact: Fact::StopRequested {
                                requester: StopRequester::User,
                                diagnostic: "user_requested_stop".into(),
                            },
                        },
                        Change::new(Fact::StopAssessed { request: stop }, at()),
                    ],
                    vec![],
                )
                .await?;
            drop(seed.claim);
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let head = seed.owner.durable.frontier(seed.run).await?;
            assert!(head.terminal.is_none(), "original effect is still admitted");
            let claim = seed.owner.durable.claim(seed.run).await?;
            let (changes, blob) = close_external_parent(seed.task, seed.key)?;
            seed.owner
                .durable
                .append(&claim, (&head).into(), changes, vec![blob])
                .await?;
            drop(claim);
            let run = seed.run;
            let session = seed.session;
            let deployment = seed.spec.owner.deployment;
            let gateway = rig.store.as_ref().unwrap().load_application(deployment).await?.unwrap().source().input.instances["client"].key;
            drop(seed.owner);
            let base = rig.directory.path().to_path_buf();
            assert!(rig.finish().await.is_empty());
            let directory = std::mem::replace(&mut rig.directory, TestDirectory::Borrowed(base.clone()));
            rig = Rig::new()?;
            rig.directory = directory;
            rig.attach_host(model_recovery::root(&base, false).await?, deployment, gateway, false, None).await?;
            let client = rig.client.as_ref().unwrap();
            let _ = call(client, "agent", "execution", json!({"sessionId":session,"runId":run})).await?;
            let owner = rig.captured.lock().unwrap().clone().unwrap();
            let mut changes = owner.durable.subscribe()?;
            loop {
                changes.borrow_and_update();
                let head = owner.durable.frontier(run).await?;
                if head.terminal.is_some() {
                    assert_eq!(head.terminal, Some(Terminal::Cancelled));
                    assert!(!head.blocks_followup());
                    break;
                }
                changes.changed().await?;
            }
            let history = owner.durable.history(run, 0, 128).await?;
            assert!(history.iter().any(|item| item.id == stop));
            assert_eq!(history.iter().filter(|item| matches!(item.fact, Fact::RunTerminated { .. })).count(), 1);
            let next = loop {
                changes.borrow_and_update();
                let latest = owner.durable.latest_run(session.clone()).await?.unwrap();
                if latest != run { break latest; }
                changes.changed().await?;
            };
            let next_view = owner.durable.frontier(next).await?;
            assert!(matches!(&next_view.spec.trigger, Trigger::Message { message_id } if queued["messageId"].as_str() == Some(message_id.as_str())));
            assert_eq!(next_view.spec.backend, current_backend);
            assert_eq!(next_view.spec.permission_basis, previous.spec.permission_basis);
            assert_eq!(next_view.spec.workspace, previous.spec.workspace);
            let stopped = call(client, "agent", "stop", json!({"sessionId":session,"runId":run})).await?;
            assert_eq!(stopped["requested"], true);
            owner.wake_run(run).await?;
            assert_eq!(owner.durable.latest_run(session.clone()).await?, Some(next));
            assert_eq!(owner.durable.frontier(next).await?.stop_request, next_view.stop_request);
            assert_eq!(owner.durable.history(run, 0, 128).await?.len(), history.len());
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn changed_external_executor_retires_cleaned_task_without_user_stop() -> TestResult<()> {
        for runtime in ["antigravity", "codex", "claude"] {
            let mut rig = Rig::new()?;
            let result = tokio::time::timeout(Duration::from_secs(60), async {
                let seed = setup_replaced_run_with_files(&mut rig, false, runtime).await?;
                let head = seed.owner.durable.frontier(seed.run).await?;
                assert!(!head.stopped);
                let (changes, content) = close_external_parent(seed.task, seed.key)?;
                seed.owner
                    .durable
                    .append(&seed.claim, (&head).into(), changes, vec![content])
                    .await?;
                drop(seed.claim);
                drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
                let head = seed.owner.durable.frontier(seed.run).await?;
                assert_eq!(head.terminal, Some(Terminal::Cancelled), "{runtime}");
                let history = seed.owner.durable.history(seed.run, 0, 128).await?;
                assert!(
                    history.iter().any(|record| matches!(
                        record.fact,
                        Fact::StopRequested {
                            requester: StopRequester::Internal,
                            ..
                        }
                    )),
                    "{runtime}"
                );
                Ok::<_, Box<dyn Error + Send + Sync>>(())
            })
            .await;
            let cleanup = rig.finish().await;
            result??;
            assert!(cleanup.is_empty(), "{cleanup:?}");
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopped_codex_without_runtime_waits_for_original_effect() -> TestResult<()> {
        stopped_without_authority(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopped_codex_without_workspace_waits_for_original_effect() -> TestResult<()> {
        stopped_without_authority(true).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopped_codex_first_authority_loss_waits_for_unsettled_effect() -> TestResult<()> {
        let mut rig = Rig::new()?;
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_run_with_runtimes(&mut rig, false, "codex", "antigravity").await?;
            let (mut effects, blob) = close_external_parent(seed.task, seed.key)?;
            let cleanup = effects.pop().unwrap();
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &seed.claim,
                    (&head).into(),
                    vec![
                        Change::new(
                            Fact::StopRequested {
                                requester: StopRequester::User,
                                diagnostic: "user_requested_stop".into(),
                            },
                            at(),
                        ),
                        cleanup,
                    ],
                    vec![],
                )
                .await?;
            drop(seed.claim);
            // First portless drive sees no prior CurrentAuthorityUnavailable blocker yet;
            // it must still wait for the unsettled external effect instead of failing.
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let mid = seed.owner.durable.frontier(seed.run).await?;
            assert!(mid.terminal.is_none(), "{:?}", mid.terminal);
            assert!(
                !mid.blockers
                    .values()
                    .any(|b| matches!(b.reason, BlockerKind::ExternalEffectUnknown { .. })),
                "{:?}",
                mid.blockers
            );
            seed.owner
                .durable
                .observe(seed.run, effects, vec![blob])
                .await?;
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            assert_eq!(
                seed.owner.durable.frontier(seed.run).await?.terminal,
                Some(Terminal::Cancelled)
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        let cleanup = rig.finish().await;
        result??;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        Ok(())
    }

    async fn stopped_without_authority(remove_workspace: bool) -> TestResult<()> {
        let mut rig = Rig::new()?;
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_run_with_runtimes(&mut rig, false, "codex", "antigravity").await?;
            if remove_workspace {
                let workspace = rig.directory.path().join("workspace");
                std::fs::rename(&workspace, workspace.with_file_name("moved"))?;
            }
            drop(seed.claim);
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let head = seed.owner.durable.frontier(seed.run).await?;
            let stage = if remove_workspace { AuthorityStage::WorkspaceScope } else { AuthorityStage::BackendScope };
            assert!(head.blockers.values().any(|b| matches!(&b.reason, BlockerKind::CurrentAuthorityUnavailable { stage: blocked, .. } if *blocked == stage)), "{:?}", head.blockers);
            assert!(!head.stopped && head.terminal.is_none());
            let stopped = call(
                rig.client.as_ref().unwrap(),
                "agent",
                "stop",
                json!({"sessionId":seed.session,"runId":seed.run}),
            )
            .await?;
            assert_eq!(stopped["requested"], true);
            let (mut effects, blob) = close_external_parent(seed.task, seed.key)?;
            let cleanup = effects.pop().unwrap();
            seed.owner
                .durable
                .observe(seed.run, vec![cleanup], vec![])
                .await?;
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            assert!(
                seed.owner
                    .durable
                    .frontier(seed.run)
                    .await?
                    .terminal
                    .is_none()
            );
            seed.owner
                .durable
                .observe(seed.run, effects, vec![blob])
                .await?;
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            assert_eq!(
                seed.owner.durable.frontier(seed.run).await?.terminal,
                Some(Terminal::Cancelled)
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        })
        .await;
        let cleanup = rig.finish().await;
        result??;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopped_codex_with_late_cleanup_during_preflight() -> TestResult<()> {
        let mut rig = Rig::new()?;
        let result = tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_replaced_run_with_files(&mut rig, false, "codex").await?;
            let owner = &seed.owner;
            let client = rig.client.as_ref().unwrap();
            let run = seed.run;
            let original = owner.durable.frontier(run).await?;
            owner.durable.append(&seed.claim, (&original).into(), vec![Change::new(Fact::Blocked { blocker: BlockerId::new(), reason: BlockerKind::CurrentAuthorityUnavailable { stage: AuthorityStage::BackendScope, diagnostic: "invalid execution input: agent_executor_changed".into() } },at())],vec![]).await?;
            // Hold the business claim across the gap between the frontier read
            // and capability preflight in drive_local.
            let stale = owner.durable.frontier(run).await?;
            let stopped = call(client, "agent", "stop", json!({"sessionId":seed.session, "runId":run})).await?;
            assert_eq!(stopped["requested"], true);
            let queued = call(client, "agent", "send", json!({"sessionId":seed.session, "message":"queued after stop", "delivery":"queue", "backend":{"kind":"executor", "selection":{"executor":"external","settings":{"runtime":"codex"}}}})).await?;
            assert_eq!(queued["kind"], "queued");
            let (mut changes, blob) = close_external_parent(seed.task, seed.key)?;
            let task_cleanup = changes.pop().unwrap();
            owner.durable.observe(run, vec![task_cleanup], vec![]).await?;
            owner.wake_run(run).await?;
            let pending = owner.durable.frontier(run).await?;
            assert!(pending.has_unsettled_recovery() && pending.terminal.is_none());
            owner.durable.observe(run, changes, vec![blob]).await?;
            let (exit, cleanup) = owner.run_with_capabilities(stale, seed.claim.clone(), CancellationToken::new()).await;
            assert_eq!(cleanup, OperationCleanup::Confirmed);
            assert!(matches!(exit?, maka_agent_engine::DriverExit::Terminal { terminal: Terminal::Cancelled, .. }));
            drop(seed.claim);
            let mut notice = owner.durable.subscribe()?;
            let next = loop {
                notice.borrow_and_update();
                let latest = owner.durable.latest_run(seed.session.clone()).await?.unwrap();
                if latest != run { break latest; }
                notice.changed().await?;
            };
            assert_eq!(owner.durable.frontier(run).await?.terminal,Some(Terminal::Cancelled));
            let next_view = owner.durable.frontier(next).await?;
            assert!(matches!(&next_view.spec.trigger, Trigger::Message {message_id} if Some(message_id.as_str()) == queued["messageId"].as_str()));
            owner.durable.observe(run,vec![Change::new(Fact::ExternalTaskClosed{task:seed.task,outcome:Terminal::Failed,diagnostic:None,final_message:None},at())],vec![]).await?;
            owner.wake_run(run).await?;
            let again = call(client, "agent", "stop", json!({"sessionId":seed.session, "runId":run})).await?;
            assert_eq!(again["requested"], true);
            assert_eq!(owner.durable.latest_run(seed.session.clone()).await?,Some(next));
            assert_eq!(owner.durable.frontier(next).await?.stop_request,next_view.stop_request);
            let history = owner.durable.history(run,0,128).await?;
            assert_eq!(history.iter().filter(|f| matches!(f.fact, Fact::RunTerminated{..})).count(),1);
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }).await;
        let cleanup = rig.finish().await;
        result??;
        assert!(cleanup.is_empty(), "{cleanup:?}");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retires_gone_cell_via_queue_and_keeps_live_vm_blocked() {
        let mut rig = Rig::new().unwrap();
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_replaced_run(&mut rig).await?;
            let binding = gone_vm_binding(&seed.owner).await?;
            let source = ContentBlob::json(&"text('done');")?;
            let vm_descriptor = ContentBlob::json(&binding.descriptor)?;
            let stop_id = FactId::new();
            let cell_blocker = BlockerId::new();
            let claim = seed.claim;
            let (mut close_changes, returned_blob) = close_external_parent(seed.task, seed.key)?;
            let mut changes = vec![
                Change {
                    id: seed.cell.started_fact_id(),
                    at: at(),
                    fact: Fact::Cell {
                        event: CellEvent::Started {
                            cell: seed.cell,
                            owner: CellOwner::External {
                                run: seed.run,
                                key: seed.key,
                            },
                            source: source.reference().clone(),
                        },
                    },
                },
                Change::new(
                    Fact::Cell {
                        event: CellEvent::VmBound {
                            cell: seed.cell,
                            binding: CellVmBinding {
                                runtime: binding.runtime,
                                version: binding.version,
                                descriptor: vm_descriptor.reference().clone(),
                            },
                        },
                    },
                    at(),
                ),
            ];
            changes.append(&mut close_changes);
            changes.extend([
                Change::new(
                    Fact::Blocked {
                        blocker: BlockerId::new(),
                        reason: BlockerKind::CurrentAuthorityUnavailable {
                            stage: AuthorityStage::BackendScope,
                            diagnostic: "invalid execution input: agent_executor_changed".into(),
                        },
                    },
                    at(),
                ),
                Change {
                    id: stop_id,
                    at: at(),
                    fact: Fact::StopRequested {
                        diagnostic: "user_requested_stop".into(),
                        requester: StopRequester::User,
                    },
                },
                Change::new(
                    Fact::Blocked {
                        blocker: cell_blocker,
                        reason: BlockerKind::CodeCellRecoveryUnavailable {
                            cell: seed.cell.to_string(),
                        },
                    },
                    at(),
                ),
                Change::new(Fact::StopAssessed { request: stop_id }, at()),
            ]);
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &claim,
                    (&head).into(),
                    changes,
                    vec![source, vm_descriptor, returned_blob],
                )
                .await?;
            claim.deactivate();
            drop(claim);

            // Cold-start recovery runs via the real production queue entry.
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let final_view = seed.owner.durable.frontier(seed.run).await?;
            assert_eq!(final_view.terminal, Some(Terminal::Cancelled));
            assert!(!final_view.blocks_followup());
            assert!(!final_view.cells.contains_key(&seed.cell));
            assert!(!final_view.blockers.contains_key(&cell_blocker));
            let stored_cell = seed
                .owner
                .durable
                .cells()
                .read(&seed.session, seed.cell)
                .await?
                .ok_or("interrupted cell missing")?;
            assert!(matches!(stored_cell.status, CellStatus::Interrupted { .. }));
            let history = seed.owner.durable.history(seed.run, 0, 128).await?;
            assert!(history.iter().any(|recorded| matches!(
                &recorded.fact,
                Fact::BlockerResolved { blocker, .. } if *blocker == cell_blocker
            )));
            assert!(seed.owner.runs.state().await.retained_cleanup.is_empty());

            // Follow-up message can now be submitted without being blocked by the retired Run.
            let client = rig.client.as_ref().ok_or("catalog client missing")?;
            let sent = call(
                client,
                "agent",
                "send",
                json!({
                    "sessionId": seed.session,
                    "message": "follow up after recovery",
                    "backend": {
                        "kind": "executor",
                        "selection": {
                            "executor": "external",
                            "settings": {"runtime": "antigravity"}
                        }
                    }
                }),
            )
            .await?;
            assert!(
                matches!(sent["kind"].as_str(), Some("started" | "queued")),
                "follow-up send should succeed after retirement: {sent}"
            );
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");

        // Live VM must keep the replaced-executor Run blocked (no premature retirement),
        // and RunCells::original_cleanup_signals must arm its worker signal only once.
        let mut live_rig = Rig::new().unwrap();
        let (release, gate) = oneshot::channel();
        let (entered, started) = oneshot::channel();
        let mut release = Some(release);
        let live_outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_replaced_run(&mut live_rig).await?;
            let store = maka_code_runtime::CellStore::temporary().map_err(|error| error.message)?;
            let context = maka_code_runtime::CellContext::new(
                store,
                vec![maka_code_runtime::ToolMetadata {
                    name: "gate".into(),
                    description: "finite original effect".into(),
                }],
            )
            .map_err(|error| error.message)?;
            let vm = seed
                .owner
                .code_executor
                .prepare_module(
                    "await tools.gate({});".into(),
                    Arc::new(Gate {
                        entered: StdMutex::new(Some(entered)),
                        release: StdMutex::new(Some(gate)),
                    }),
                    CancellationToken::new(),
                    context,
                )
                .await?;
            let binding = vm.binding().clone();
            let source = ContentBlob::json(&"await tools.gate({});")?;
            let vm_descriptor = ContentBlob::json(&binding.descriptor)?;
            let claim = seed.claim;
            let (mut close_changes, returned_blob) = close_external_parent(seed.task, seed.key)?;
            let mut changes = vec![
                Change {
                    id: seed.cell.started_fact_id(),
                    at: at(),
                    fact: Fact::Cell {
                        event: CellEvent::Started {
                            cell: seed.cell,
                            owner: CellOwner::External {
                                run: seed.run,
                                key: seed.key,
                            },
                            source: source.reference().clone(),
                        },
                    },
                },
                Change::new(
                    Fact::Cell {
                        event: CellEvent::VmBound {
                            cell: seed.cell,
                            binding: CellVmBinding {
                                runtime: binding.runtime,
                                version: binding.version,
                                descriptor: vm_descriptor.reference().clone(),
                            },
                        },
                    },
                    at(),
                ),
            ];
            changes.append(&mut close_changes);
            changes.push(Change::new(
                Fact::StopRequested {
                    diagnostic: "user_requested_stop".into(),
                    requester: StopRequester::User,
                },
                at(),
            ));
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &claim,
                    (&head).into(),
                    changes,
                    vec![source, vm_descriptor, returned_blob],
                )
                .await?;
            claim.deactivate();
            drop(claim);

            let vm_task = tokio::spawn(vm.execute_bound());
            started.await?;
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let after = seed.owner.durable.frontier(seed.run).await?;
            assert!(after.terminal.is_none());
            assert!(matches!(
                after.cells[&seed.cell].status,
                CellStatus::Running
            ));
            assert!(after.blockers.values().any(|blocker| matches!(
                &blocker.reason,
                BlockerKind::CodeCellRecoveryUnavailable { cell } if cell == &seed.cell.to_string()
            )));

            let _ = release.take().unwrap().send(());
            let _ = vm_task.await?;
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        if let Some(release) = release {
            let _ = release.send(());
        }
        let live_cleanup = live_rig.finish().await;
        assert!(matches!(&live_outcome, Ok(Ok(Ok(())))), "{live_outcome:?}");
        assert!(live_cleanup.is_empty(), "{live_cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn does_not_cancel_stopped_run_when_local_child_is_unobservable() {
        let mut rig = Rig::new().unwrap();
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_replaced_run(&mut rig).await?;
            let binding = gone_vm_binding(&seed.owner).await?;
            let source = ContentBlob::json(&"await tools.todo_read({});")?;
            let vm_descriptor = ContentBlob::json(&binding.descriptor)?;
            let child_op = Uuid::new_v4();
            let child_input = ContentBlob::json(&json!({}))?;
            let stop_id = FactId::new();
            let claim = seed.claim;
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &claim,
                    (&head).into(),
                    vec![
                        Change {
                            id: seed.cell.started_fact_id(),
                            at: at(),
                            fact: Fact::Cell {
                                event: CellEvent::Started {
                                    cell: seed.cell,
                                    owner: CellOwner::External {
                                        run: seed.run,
                                        key: seed.key,
                                    },
                                    source: source.reference().clone(),
                                },
                            },
                        },
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::VmBound {
                                    cell: seed.cell,
                                    binding: CellVmBinding {
                                        runtime: binding.runtime,
                                        version: binding.version,
                                        descriptor: vm_descriptor.reference().clone(),
                                    },
                                },
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildPrepared {
                                    cell: seed.cell,
                                    operation: child_op,
                                    name: "todo_read".into(),
                                    semantics: ToolSemantics::Parallel,
                                    input: child_input.reference().clone(),
                                    resources: vec![],
                                },
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildAdmitted {
                                    cell: seed.cell,
                                    operation: child_op,
                                },
                            },
                            at(),
                        ),
                    ],
                    vec![source, vm_descriptor, child_input],
                )
                .await?;
            let (mut close_changes, returned_blob) = close_external_parent(seed.task, seed.key)?;
            close_changes.push(Change {
                id: stop_id,
                at: at(),
                fact: Fact::StopRequested {
                    diagnostic: "user_requested_stop".into(),
                    requester: StopRequester::User,
                },
            });
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(&claim, (&head).into(), close_changes, vec![returned_blob])
                .await?;
            claim.deactivate();
            drop(claim);

            // Production queue must keep the Run blocked with CodeCellRecoveryUnavailable
            // instead of letting fail_after_driver_error cancel it past the unsettled child.
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let after = seed.owner.durable.frontier(seed.run).await?;
            assert!(
                after.terminal.is_none(),
                "unobservable local child must block retirement instead of cancelling: {:?}",
                after.terminal
            );
            assert!(after.has_unsettled_recovery());
            let stored_cell = seed
                .owner
                .durable
                .cells()
                .read(&seed.session, seed.cell)
                .await?
                .ok_or("cell missing")?;
            assert!(matches!(stored_cell.status, CellStatus::Running));
            assert!(!stored_cell.children[&child_op].known());
            assert!(after.blockers.values().any(|blocker| {
                blocker.resolved_by.is_none()
                    && matches!(
                        &blocker.reason,
                        BlockerKind::CodeCellRecoveryUnavailable { cell }
                            if cell == &seed.cell.to_string()
                    )
            }));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recovers_unconfirmed_child_cleanup_on_interrupted_cell() {
        let mut rig = Rig::new().unwrap();
        let outcome = AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(60), async {
            let seed = setup_replaced_run_with_files(&mut rig, true, "antigravity").await?;
            let child_op = Uuid::new_v4();
            let child_args = json!({"path": "recovered.txt", "content": "confirmed via journal"});
            let child_input = ContentBlob::json(&child_args)?;
            let source = ContentBlob::json(&"await tools.Write(...);")?;
            let claim = seed.claim;
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &claim,
                    (&head).into(),
                    vec![
                        Change {
                            id: seed.cell.started_fact_id(),
                            at: at(),
                            fact: Fact::Cell {
                                event: CellEvent::Started {
                                    cell: seed.cell,
                                    owner: CellOwner::External {
                                        run: seed.run,
                                        key: seed.key,
                                    },
                                    source: source.reference().clone(),
                                },
                            },
                        },
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildPrepared {
                                    cell: seed.cell,
                                    operation: child_op,
                                    name: "Write".into(),
                                    semantics: ToolSemantics::ExclusiveStep,
                                    input: child_input.reference().clone(),
                                    resources: vec![],
                                },
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildAdmitted {
                                    cell: seed.cell,
                                    operation: child_op,
                                },
                            },
                            at(),
                        ),
                    ],
                    vec![source, child_input],
                )
                .await?;

            // Run a real Write mutation so the Files service journal holds a real CallerIntent
            // and Recorded { Returned, Confirmed } receipt for this Cell child.
            let scope = seed
                .owner
                .current_work_scope(
                    &seed.session,
                    &seed
                        .owner
                        .mutable_session(&seed.session)
                        .await?
                        .configuration,
                )
                .await?;
            let (lease, effects) = scope.accept(CancellationToken::new());
            let access =
                seed.owner
                    .run_access(Arc::new(seed.spec.clone()), claim.clone(), &lease)?;
            let view = seed.owner.durable.frontier(seed.run).await?;
            let (basis, selection) = seed
                .owner
                .restored_data(&view)
                .await
                .map_err(|failure| failure.cause)?;
            let mcp = basis
                .mcp_catalog
                .as_ref()
                .ok_or("missing current MCP catalog")?;
            let catalog = seed.owner.run_catalog(access.clone(), mcp, &selection)?;
            let prepared = PreparedTool::prepare(
                &seed.owner,
                &access,
                &catalog,
                "Write".into(),
                child_args,
                ToolCallContext {
                    execution: access.execution().clone(),
                    operation_id: format!("cell:{}:{child_op}", seed.cell),
                    call: ToolCallIdentity {
                        tool_call_id: child_op.to_string(),
                        origin: ToolOrigin::CodeCell {
                            cell: seed.cell,
                            owner: CellOwner::External {
                                run: seed.run,
                                key: seed.key,
                            },
                            parent_operation_id: format!(
                                "external:{}:{}",
                                seed.task, seed.key.operation
                            ),
                            parent_tool_call_id: seed.key.operation.to_string(),
                        },
                    },
                    custody: Some(access.custody().clone()),
                },
                CancellationToken::new(),
                ToolSemantics::ExclusiveStep,
            )
            .await?;
            let PreparedTool { effect, .. } = prepared;
            let (_custody, future) = effect.begin(1, CancellationToken::new())?.execute();
            let executed = future.await?;
            let prepared_return = crate::owner::driver_cells::prepare_child_return(
                executed,
                access.execution(),
                seed.cell,
                child_op,
            )?;
            let confirmed_obs = prepared_return
                .observed
                .ok_or("missing Write operation observation")?;
            let mut unconfirmed_obs = confirmed_obs.clone();
            let Receipt::Recorded { cleanup, .. } = &mut unconfirmed_obs.receipt else {
                return Err("expected Recorded receipt for Write".into());
            };
            *cleanup = OperationCleanup::Unconfirmed;
            let mut blobs = vec![prepared_return.blob.clone()];
            if let Some(material) = prepared_return.material {
                blobs.push(material);
            }
            drop(catalog);
            drop(access);
            effects.settle().await?;
            lease.finish();

            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &claim,
                    (&head).into(),
                    vec![
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildBound {
                                    cell: seed.cell,
                                    operation: child_op,
                                    reference: unconfirmed_obs.reference.clone(),
                                },
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildObserved {
                                    cell: seed.cell,
                                    operation: child_op,
                                    reply: unconfirmed_obs,
                                },
                            },
                            at(),
                        ),
                        Change::new(
                            Fact::Cell {
                                event: CellEvent::ChildResultRecorded {
                                    cell: seed.cell,
                                    operation: child_op,
                                    result: prepared_return.blob.reference().clone(),
                                    is_error: prepared_return.is_error,
                                },
                            },
                            at(),
                        ),
                    ],
                    blobs,
                )
                .await?;
            let with_child = seed
                .owner
                .durable
                .cells()
                .read(&seed.session, seed.cell)
                .await?
                .ok_or("cell missing before interruption")?;
            let interruption = ContentBlob::json(&CellInterruption {
                cell: seed.cell,
                diagnostic: "Original VM already exited".into(),
                children: with_child.children,
                prior_output: None,
            })?;
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(
                    &claim,
                    (&head).into(),
                    vec![Change::new(
                        Fact::Cell {
                            event: CellEvent::Interrupted {
                                cell: seed.cell,
                                report: interruption.reference().clone(),
                            },
                        },
                        at(),
                    )],
                    vec![interruption],
                )
                .await?;
            let (mut close_changes, returned_blob) = close_external_parent(seed.task, seed.key)?;
            close_changes.push(Change::new(
                Fact::StopRequested {
                    diagnostic: "user_requested_stop".into(),
                    requester: StopRequester::User,
                },
                at(),
            ));
            let head = seed.owner.durable.frontier(seed.run).await?;
            seed.owner
                .durable
                .append(&claim, (&head).into(), close_changes, vec![returned_blob])
                .await?;

            // Precondition: Cell is already Interrupted and child is known(),
            // yet cleanup is Unconfirmed so has_unsettled_effects() is still true.
            let before_cell = seed
                .owner
                .durable
                .cells()
                .read(&seed.session, seed.cell)
                .await?
                .ok_or("cell missing before recovery")?;
            assert!(matches!(before_cell.status, CellStatus::Interrupted { .. }));
            assert!(before_cell.children[&child_op].known());
            assert!(before_cell.has_unsettled_effects());

            // Phase 1: Leave the Files journal in its legal intermediate state
            // (outcome recorded, cleanup ACK not yet committed). Normal Stop must keep
            // the Run non-terminal and blocked rather than cancelling past unconfirmed cleanup.
            let op_id = confirmed_obs.reference.operation.to_string();
            let runtime_db = rig.directory.path().join("root").join("runtime-rust.sqlite");
            {
                let conn = rusqlite::Connection::open(&runtime_db)?;
                let updated = conn.execute(
                    r#"UPDATE application_operations SET cleanup_json = '{"kind":"unconfirmed"}' WHERE operation = ?1"#,
                    [&op_id],
                )?;
                assert_eq!(updated, 1);
            }
            // The live scheduler can recover the Run as soon as this claim is released.
            claim.deactivate();
            drop(claim);
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let while_unconfirmed = seed.owner.durable.frontier(seed.run).await?;
            assert!(
                while_unconfirmed.terminal.is_none(),
                "unconfirmed child cleanup must block retirement under normal Stop: {:?}",
                while_unconfirmed.terminal
            );
            assert!(while_unconfirmed.blockers.values().any(|blocker| {
                blocker.resolved_by.is_none()
                    && matches!(
                        &blocker.reason,
                        BlockerKind::CodeCellRecoveryUnavailable { cell }
                            if cell == &seed.cell.to_string()
                    )
            }));

            // Phase 2: Once the original Files operation commits its Confirmed cleanup ACK,
            // recovery reads it via has_unsettled_effects(), resolves the blocker, and retires the Run.
            {
                let conn = rusqlite::Connection::open(&runtime_db)?;
                let updated = conn.execute(
                    r#"UPDATE application_operations SET cleanup_json = '{"kind":"confirmed"}' WHERE operation = ?1"#,
                    [&op_id],
                )?;
                assert_eq!(updated, 1);
            }
            drive_via_queue(&seed.owner, &seed.session, seed.run).await?;
            let after = seed.owner.durable.frontier(seed.run).await?;
            assert_eq!(after.terminal, Some(Terminal::Cancelled));
            let after_cell = seed
                .owner
                .durable
                .cells()
                .read(&seed.session, seed.cell)
                .await?
                .ok_or("cell missing after recovery")?;
            assert!(!after_cell.has_unsettled_effects());
            assert!(matches!(
                after_cell.children[&child_op]
                    .reply
                    .as_ref()
                    .map(|reply| &reply.receipt),
                Some(Receipt::Recorded {
                    cleanup: OperationCleanup::Confirmed,
                    ..
                })
            ));
            Ok::<_, Box<dyn Error + Send + Sync>>(())
        }))
        .catch_unwind()
        .await;
        let cleanup = rig.finish().await;
        assert!(matches!(&outcome, Ok(Ok(Ok(())))), "{outcome:?}");
        assert!(cleanup.is_empty(), "{cleanup:?}");
    }
}

mod preset_test_gate {
    use super::*;
    use maka_host_runtime::application::{Context, HandlerResult};
    type Pause = (String, oneshot::Sender<oneshot::Sender<()>>);
    // Pause after domain preparation, before Host commits the statement and receipt.
    #[derive(Default)]
    pub(super) struct Gate(StdMutex<Option<Pause>>);
    impl Gate {
        pub(super) fn arm(&self, method: &str) -> oneshot::Receiver<oneshot::Sender<()>> {
            let (send, receive) = oneshot::channel();
            assert!(
                self.0
                    .lock()
                    .unwrap()
                    .replace((method.into(), send))
                    .is_none()
            );
            receive
        }
    }
    pub(super) struct HandlerGate {
        pub inner: Arc<dyn Handler>,
        pub gate: Arc<Gate>,
    }
    impl Handler for HandlerGate {
        fn call(
            &self,
            method: String,
            input: Value,
            context: Context,
        ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
            let inner = self.inner.clone();
            let gate = self.gate.clone();
            Box::pin(async move {
                let result = inner.call(method.clone(), input, context).await;
                let paused = {
                    let mut pending = gate.0.lock().unwrap();
                    if pending
                        .as_ref()
                        .is_some_and(|(target, _)| target == &method)
                    {
                        pending.take()
                    } else {
                        None
                    }
                };
                if let Some((_, ready)) = paused {
                    let (release, wait) = oneshot::channel();
                    if ready.send(release).is_ok() {
                        let _ = wait.await;
                    }
                }
                result
            })
        }
    }
}
