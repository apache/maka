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

//! Shared black-box Host + MockAiServer boundary fixture for settings tool suites.

use maka_agent_facts::{
    configuration::{
        CatalogMutationResult,
        policy::{ChatDefaults, RuntimePolicyMutationResult, RuntimePolicySnapshot},
        quick_tools::QuickToolsPreferences,
    },
    execution::SandboxMode,
    provider::Credential,
};
use maka_agent_state::Store as AgentStore;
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
    Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices, Subscription,
    host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
};
use maka_mock_ai::{
    ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry, NormalizedRequest,
    NormalizedRole, TurnPlan, Usage,
};
use maka_packages::Package;
use maka_plugin_core::{
    contract::{Availability, Cardinality, Export, Import},
    operation::{OperationOutcome, OperationResult, Receipt},
    package::{Declaration, EntryDeclaration, Implementation},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) type Policy = RuntimePolicySnapshot;

pub(crate) const MODEL: &str = "settings-fixture";
pub(in crate::owner) const AGENT_KEY: Uuid = Uuid::from_u128(0xB071);
const GATEWAY_KEY: Uuid = Uuid::from_u128(0x6A71);

pub(crate) fn returned_result(
    reply: &maka_plugin_core::operation::OperationReply,
) -> Result<Value, String> {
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

pub(crate) fn tool_call(id: String, name: &str, input: Value) -> Option<TurnPlan> {
    Some(
        TurnPlan::new()
            .push_tool_call(id, name, input)
            .with_usage(Usage::new(25, 8))
            .finish(FinishReason::ToolCalls),
    )
}

pub(crate) fn reply(text: &str) -> Option<TurnPlan> {
    Some(
        TurnPlan::new()
            .push_text(text)
            .with_usage(Usage::new(20, 8))
            .finish(FinishReason::Stop),
    )
}

pub(crate) fn last_user(request: &NormalizedRequest) -> &str {
    request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == NormalizedRole::User)
        .map_or("", |message| message.text.as_str())
}

pub(crate) fn last_baka_user(request: &NormalizedRequest) -> &str {
    request
        .messages
        .iter()
        .rev()
        .find(|message| {
            message.role == NormalizedRole::User
                && !message
                    .text
                    .lines()
                    .next()
                    .is_some_and(|line| line.ends_with(r#"{"kind":"work_facts_delta"}]"#))
        })
        .map_or("", |message| message.text.as_str())
}

pub(crate) fn assert_choice_receipt(text: &str, choice_id: &str, sequence: u64) {
    let (_, choices) = text.split_once("\nchoices=").expect("choice receipt");
    assert_eq!(
        serde_json::from_str::<Value>(choices).unwrap(),
        json!([{"choiceId": choice_id, "sequence": sequence}])
    );
}

pub(crate) fn strip_user_message_id_header(text: &str) -> &str {
    text.strip_prefix("[userMessageId: ")
        .and_then(|rest| rest.split_once("]\n"))
        .map_or(text, |(_, body)| body)
}

pub(crate) fn last_tool(request: &NormalizedRequest) -> Option<&str> {
    request
        .messages
        .last()
        .filter(|message| message.role == NormalizedRole::Tool)
        .map(|message| message.text.as_str())
}

pub(crate) fn tools_after_last_user(request: &NormalizedRequest) -> usize {
    request
        .messages
        .iter()
        .rev()
        .take_while(|message| message.role != NormalizedRole::User)
        .filter(|message| message.role == NormalizedRole::Tool)
        .count()
}

#[derive(Default)]
pub(crate) struct Script {
    pub(crate) calls: AtomicUsize,
    pub(crate) outputs: AsyncMutex<Vec<String>>,
    started: AsyncMutex<Option<oneshot::Sender<()>>>,
    release: AsyncMutex<Option<oneshot::Receiver<()>>>,
    pub(crate) target: AsyncMutex<Option<String>>,
}

impl Script {
    pub(crate) fn new() -> (Arc<Self>, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (started_tx, started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let script = Self {
            started: AsyncMutex::new(Some(started_tx)),
            release: AsyncMutex::new(Some(release_rx)),
            ..Default::default()
        };
        (Arc::new(script), started_rx, release_tx)
    }

    pub(crate) async fn pause(&self) {
        if let Some(started) = self.started.lock().await.take() {
            let _ = started.send(());
        }
        if let Some(release) = self.release.lock().await.take() {
            let _ = release.await;
        }
    }

    pub(crate) async fn count(&self, needle: &str) -> usize {
        self.outputs
            .lock()
            .await
            .iter()
            .filter(|output| output.contains(needle))
            .count()
    }

    pub(crate) async fn wait_for(&self, needle: &str) {
        while self.count(needle).await == 0 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub(crate) async fn all(&self) -> Vec<String> {
        self.outputs.lock().await.clone()
    }
}

pub(crate) async fn mock_ai<F, Fut>(script: Arc<Script>, plan: F) -> MockAiServer
where
    F: Fn(Arc<Script>, NormalizedRequest, usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<TurnPlan>> + Send + 'static,
{
    MockAiBuilder::new()
        .control(ControlPlaneConfig {
            models: vec![ModelEntry::simple(MODEL)],
            ..Default::default()
        })
        .handler_async(move |request, _| {
            let n = script.calls.fetch_add(1, Ordering::SeqCst);
            let output = last_tool(&request).map(str::to_owned);
            let script = script.clone();
            let planned = plan(script.clone(), request, n);
            async move {
                if let Some(output) = output {
                    script.outputs.lock().await.push(output);
                }
                planned.await
            }
        })
        .start()
        .await
        .expect("start mock ai")
}

fn package(id: &str, entry: EntryDeclaration) -> Package {
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "displayName": id,
        "description": "test",
        "application": Declaration {
            host: Some(entry),
            hosts: BTreeMap::new(),
            ui: None,
            composition: None,
        },
    });
    Package::new(BTreeMap::from([(
        "maka.extension.json".into(),
        serde_json::to_vec(&manifest).expect("manifest json"),
    )]))
    .expect("test package")
}

fn service_tool(name: &str, method: &str) -> Value {
    serde_json::to_value(maka_agent_api::contract::ServiceTool {
        nestable: false,
        input: Default::default(),
        presentation: None,
        title: None,
        result: maka_agent_api::contract::ToolResult::Json,
        confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
        name: name.into(),
        description: name.into(),
        target: maka_plugin_core::contract::ServiceTarget::Export {
            name: crate::EXPORT.into(),
        },
        method: method.into(),
    })
    .expect("service tool")
}

pub(crate) struct ExtraService {
    pub(crate) import_name: String,
    pub(crate) contract: maka_plugin_core::contract::Contract,
    pub(crate) handler: Arc<dyn maka_host_runtime::application::Handler>,
    pub(crate) tools: Vec<Value>,
}

pub(crate) struct Boundary {
    pub(crate) services: NativeServices,
    pub(super) host: Arc<Host>,
    pub(crate) root: Arc<RootOwner>,
    pub(crate) owner: Arc<super::Owner>,
    revision: u64,
    access: String,
    baka: bool,
    recall: bool,
    pub(crate) config: Arc<ConfigurationStore>,
    pub(crate) connection_id: String,
    pub(crate) deployment: Uuid,
    pub(crate) ws_path: String,
    mock: MockAiServer,
    _temp: tempfile::TempDir,
}

impl ExtraService {
    fn is_skill_library(&self) -> bool {
        self.contract == maka_skills_api::contract()
    }

    pub(super) fn skill_declarations() -> Self {
        use maka_host_runtime::application::{Context, Handler, HandlerResult};
        struct Skills;
        impl Handler for Skills {
            fn call(
                &self,
                method: String,
                _: Value,
                _: Context,
            ) -> futures_util::future::BoxFuture<'static, HandlerResult> {
                panic!("unexpected Skills call: {method}")
            }
        }
        Self {
            import_name: "skills".into(),
            contract: maka_skills_api::contract(),
            handler: Arc::new(Skills),
            tools: [("Skill", "load"), ("SkillSearch", "search")]
                .map(|(name, method)| {
                    json!({
                        "name": name, "description": name, "method": method, "input": "skill",
                        "target": {"kind": "import", "name": "skills"}, "result": "json",
                        "confirmation": "preapproved", "nestable": true
                    })
                })
                .into(),
        }
    }
}

impl Boundary {
    pub(crate) async fn open(mock: MockAiServer, baka: bool) -> Self {
        Self::open_with(mock, baka, "danger_full_access", None).await
    }

    pub(super) async fn shutdown(self) {
        self.host.shutdown().await.expect("shutdown test host");
        self.mock.shutdown().await;
    }

    pub(super) async fn shutdown_result(self) -> Result<(), String> {
        let result = self.host.shutdown().await;
        self.mock.shutdown().await;
        result
    }

    pub(crate) async fn open_with_recall(mock: MockAiServer) -> Self {
        Self::open_full(mock, false, "danger_full_access", None, None, false, true).await
    }

    pub(crate) async fn open_with_room_network(
        mock: MockAiServer,
        rooms: Arc<dyn crate::owner::joined_rooms::RoomNetwork>,
    ) -> Self {
        Self::open_full_with_decisions(
            mock,
            false,
            "danger_full_access",
            None,
            None,
            false,
            false,
            None,
            None,
            Some(rooms),
        )
        .await
    }

    pub(crate) async fn open_with(
        mock: MockAiServer,
        baka: bool,
        access: &str,
        sandbox: Option<SandboxMode>,
    ) -> Self {
        Self::open_full(mock, baka, access, sandbox, None, false, false).await
    }

    pub(crate) async fn open_with_external(mock: MockAiServer, external: Option<Value>) -> Self {
        Self::open_full(
            mock,
            false,
            "danger_full_access",
            None,
            external,
            false,
            false,
        )
        .await
    }

    pub(crate) async fn open_with_extra_service(
        mock: MockAiServer,
        extra_service: ExtraService,
    ) -> Self {
        let skills = extra_service.is_skill_library();
        Self::open_full_with_options(
            mock,
            skills,
            "danger_full_access",
            None,
            None,
            skills,
            false,
            None,
            None,
            None,
            Some(extra_service),
        )
        .await
    }

    pub(crate) async fn open_baka_with_extra_service(
        mock: MockAiServer,
        extra_service: ExtraService,
    ) -> Self {
        Self::open_full_with_options(
            mock,
            true,
            "danger_full_access",
            None,
            None,
            false,
            false,
            None,
            None,
            None,
            Some(extra_service),
        )
        .await
    }

    pub(crate) async fn open_baka_with_external(
        mock: MockAiServer,
        external: Option<Value>,
    ) -> Self {
        Self::open_full(
            mock,
            true,
            "danger_full_access",
            None,
            external,
            false,
            false,
        )
        .await
    }

    pub(crate) async fn open_baka_with_external_and_router(
        mock: MockAiServer,
        external: Option<Value>,
        root_router: Arc<dyn maka_host_runtime::application::RootRouter>,
    ) -> Self {
        Self::open_full_with_options_and_router(
            mock,
            true,
            "danger_full_access",
            None,
            external,
            false,
            false,
            None,
            None,
            None,
            None,
            Some(root_router),
        )
        .await
    }

    pub(crate) async fn open_with_scheduled_tasks(mock: MockAiServer) -> Self {
        Self::open_full(mock, false, "danger_full_access", None, None, true, false).await
    }

    pub(crate) async fn open_baka_with_decisions(
        mock: MockAiServer,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
    ) -> Self {
        Self::open_baka_with_decisions_and_observation(mock, decisions, None).await
    }

    pub(crate) async fn open_baka_with_decisions_and_observation(
        mock: MockAiServer,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
        model_observation: Option<crate::model::Observation>,
    ) -> Self {
        Self::open_full_with_decisions(
            mock,
            true,
            "danger_full_access",
            None,
            None,
            false,
            false,
            decisions,
            model_observation,
            None,
        )
        .await
    }

    pub(crate) async fn open_baka_with_decisions_and_scheduled_tasks(
        mock: MockAiServer,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
    ) -> Self {
        Self::open_full_with_decisions(
            mock,
            true,
            "danger_full_access",
            None,
            None,
            true,
            false,
            decisions,
            None,
            None,
        )
        .await
    }

    pub(super) async fn open_full(
        mock: MockAiServer,
        baka: bool,
        access: &str,
        sandbox: Option<SandboxMode>,
        external: Option<Value>,
        scheduled_tasks: bool,
        recall: bool,
    ) -> Self {
        Self::open_full_with_decisions(
            mock,
            baka,
            access,
            sandbox,
            external,
            scheduled_tasks,
            recall,
            None,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_full_with_decisions(
        mock: MockAiServer,
        baka: bool,
        access: &str,
        sandbox: Option<SandboxMode>,
        external: Option<Value>,
        scheduled_tasks: bool,
        recall: bool,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
        model_observation: Option<crate::model::Observation>,
        rooms: Option<Arc<dyn crate::owner::joined_rooms::RoomNetwork>>,
    ) -> Self {
        Self::open_full_with_options(
            mock,
            baka,
            access,
            sandbox,
            external,
            scheduled_tasks,
            recall,
            decisions,
            model_observation,
            rooms,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open_full_with_options(
        mock: MockAiServer,
        baka: bool,
        access: &str,
        sandbox: Option<SandboxMode>,
        external: Option<Value>,
        scheduled_tasks: bool,
        recall: bool,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
        model_observation: Option<crate::model::Observation>,
        rooms: Option<Arc<dyn crate::owner::joined_rooms::RoomNetwork>>,
        extra_service: Option<ExtraService>,
    ) -> Self {
        Self::open_full_with_options_and_router(
            mock,
            baka,
            access,
            sandbox,
            external,
            scheduled_tasks,
            recall,
            decisions,
            model_observation,
            rooms,
            extra_service,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_full_with_options_and_router(
        mock: MockAiServer,
        baka: bool,
        access: &str,
        sandbox: Option<SandboxMode>,
        external: Option<Value>,
        scheduled_tasks: bool,
        recall: bool,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
        model_observation: Option<crate::model::Observation>,
        rooms: Option<Arc<dyn crate::owner::joined_rooms::RoomNetwork>>,
        extra_service: Option<ExtraService>,
        root_router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    ) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let ws_dir = temp.path().join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace dir");
        let root = Arc::new(
            RootOwner::create(
                &temp.path().join("root"),
                &RootNamespaces {
                    ownership: temp.path().join("ownership"),
                    control: temp.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let config = Arc::new(
            ConfigurationStore::for_root(root.clone())
                .await
                .expect("open config"),
        );
        if let Some(mode) = sandbox {
            assert!(matches!(
                config
                    .set_chat_defaults(0, ChatDefaults { sandbox_mode: mode })
                    .await
                    .expect("set chat defaults"),
                RuntimePolicyMutationResult::Committed { .. }
            ));
        }

        let provider = json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": "openai-compatible"
        });
        let code_mode = extra_service
            .as_ref()
            .is_some_and(ExtraService::is_skill_library);
        let mut model_override = json!({"contextWindow": 128000, "codeMode": code_mode});
        if code_mode {
            model_override["vision"] = json!(false);
        }
        let base = mock.base_url();
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": 0,
                    "connection": {
                        "slug": "settings-boundary-fixture",
                        "name": "Settings Boundary Fixture",
                        "provider": provider,
                        "configuration": { "baseUrl": base },
                        "enabled": true,
                        "enabledModelIds": [MODEL],
                        "modelOverrides": {
                            MODEL: model_override
                        }
                    }
                }))
                .expect("connection input"),
            )
            .await
            .expect("create connection")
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
                            "slug": "settings-boundary-fixture",
                            "configuration": { "baseUrl": base }
                        },
                        "configuration": { "baseUrl": base }
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": { "apiKey": "settings-test-key" }
                    }
                }))
                .expect("login input"),
            )
            .await
            .expect("prepare credential")
        else {
            panic!("expected ready login");
        };
        assert!(login.claim().await.expect("claim login"));
        assert!(matches!(
            login
                .complete(
                    Credential {
                        secret: "settings-test-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        let catalog_revision = config.catalog().await.expect("catalog").revision;
        assert!(matches!(
            config
                .set_default_target(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": catalog_revision,
                        "target": {
                            "connectionId": connection.connection_id,
                            "modelId": MODEL
                        }
                    }))
                    .expect("default target"),
                )
                .await
                .expect("set default target"),
            CatalogMutationResult::Committed { .. }
        ));

        let deployment = Uuid::new_v4();
        let (store, state) = Self::open_state(root.clone()).await;
        let (host, services, owner) = Self::activate_with_router(
            store,
            state,
            deployment,
            0,
            access,
            baka,
            external,
            scheduled_tasks,
            recall,
            decisions,
            model_observation,
            rooms,
            extra_service,
            root_router,
        )
        .await;
        Self {
            services,
            host,
            root,
            owner,
            revision: 1,
            access: access.into(),
            baka,
            recall,
            config,
            connection_id: connection.connection_id,
            deployment,
            ws_path: ws_dir.to_string_lossy().into_owned(),
            mock,
            _temp: temp,
        }
    }

    async fn open_state(root: Arc<RootOwner>) -> (Arc<RootStore>, AgentStore) {
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = Arc::new(
            RootStore::open(root, &migrations)
                .await
                .expect("open root store"),
        );
        let data = store.data_writer().expect("data writer");
        let state = AgentStore::new(
            data.clone(),
            maka_agent_state::DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");
        (store, state)
    }

    #[allow(clippy::too_many_arguments)]
    async fn activate(
        store: Arc<RootStore>,
        state: AgentStore,
        deployment: Uuid,
        expected_revision: u64,
        access: &str,
        baka: bool,
        external: Option<Value>,
        scheduled_tasks: bool,
        recall: bool,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
        model_observation: Option<crate::model::Observation>,
        rooms: Option<Arc<dyn crate::owner::joined_rooms::RoomNetwork>>,
        extra_service: Option<ExtraService>,
    ) -> (Arc<Host>, NativeServices, Arc<super::Owner>) {
        Self::activate_with_router(
            store,
            state,
            deployment,
            expected_revision,
            access,
            baka,
            external,
            scheduled_tasks,
            recall,
            decisions,
            model_observation,
            rooms,
            extra_service,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn activate_with_router(
        store: Arc<RootStore>,
        state: AgentStore,
        deployment: Uuid,
        expected_revision: u64,
        access: &str,
        baka: bool,
        external: Option<Value>,
        scheduled_tasks: bool,
        recall: bool,
        decisions: Option<Arc<dyn maka_host_runtime::application::Handler>>,
        model_observation: Option<crate::model::Observation>,
        rooms: Option<Arc<dyn crate::owner::joined_rooms::RoomNetwork>>,
        extra_service: Option<ExtraService>,
        root_router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    ) -> (Arc<Host>, NativeServices, Arc<super::Owner>) {
        let (tx, rx) = oneshot::channel::<NativeServices>();
        let tx = Arc::new(AsyncMutex::new(Some(tx)));
        let (owner_tx, owner_rx) = oneshot::channel::<Arc<super::Owner>>();
        let owner_tx = Arc::new(AsyncMutex::new(Some(owner_tx)));
        let mut native = NativeRegistry::default();
        if let Some(router) = root_router {
            native.set_root_router(router);
        }
        let catalog = Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
        ));
        let helper = std::env::current_exe().expect("current exe");
        let agent_state = state;
        native
            .insert(
                crate::IMPLEMENTATION.into(),
                Arc::new(move |context, configuration| {
                    let catalog = catalog.clone();
                    let state = agent_state.clone();
                    let helper = helper.clone();
                    let owner_tx = owner_tx.clone();
                    let rooms = rooms.clone();
                    Box::pin(async move {
                        match super::Owner::open(
                            context,
                            configuration,
                            catalog,
                            state,
                            helper,
                            crate::Resources {
                                model_observation,
                                rooms,
                                ..crate::Resources::default()
                            },
                        )
                        .await
                        {
                            Ok(owner) => {
                                if let Some(tx) = owner_tx.lock().await.take() {
                                    let _ = tx.send(owner.clone());
                                }
                                let service = Arc::new(crate::service::Agent(owner));
                                NativeActivation {
                                    exports: Ok(BTreeMap::from([(
                                        crate::EXPORT.into(),
                                        maka_plugin_core::runtime::Published {
                                            contract: crate::AGENT_CONTRACT.clone(),
                                            value: service.clone()
                                                as Arc<dyn maka_host_runtime::application::Handler>,
                                        },
                                    )])),
                                    owner: service,
                                }
                            }
                            Err(error) => error.activation(),
                        }
                    })
                }),
            )
            .expect("insert agent");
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

        use maka_agent_api::tool_provider;
        use maka_workspace_api::{files, processes, terminal};
        let mut imports = BTreeMap::new();
        let mut bindings = json!({});
        let mut instances = json!({});
        let mut packages = Vec::new();
        if scheduled_tasks {
            maka_files_native::provide(&mut native).unwrap();
            let files = package(
                "test.files",
                EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: files::IMPLEMENTATION.into(),
                    },
                    configuration: json!({"type":"object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        files::EXPORT.into(),
                        Export {
                            contract: files::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                },
            );
            imports.insert(
                "files".into(),
                Import {
                    contract: files::contract(),
                    cardinality: Cardinality::One,
                },
            );
            bindings["files"] =
                json!([{"kind":"instance","path":["files"],"export":files::EXPORT}]);
            instances["files"] = json!({
                "key":Uuid::new_v4(),"usePackage":"host",
                "package":{"source":"pinned","package":files.application_ref()}
            });
            packages.push(files);
            maka_processes_native::provide(&mut native).unwrap();
            let processes = package(
                "test.processes",
                EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: processes::IMPLEMENTATION.into(),
                    },
                    configuration: processes::configuration_schema().into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([
                        (
                            processes::EXPORT.into(),
                            Export {
                                contract: processes::contract(),
                                availability: Availability::Required,
                            },
                        ),
                        (
                            terminal::EXPORT.into(),
                            Export {
                                contract: terminal::contract(),
                                availability: Availability::Required,
                            },
                        ),
                    ]),
                },
            );
            imports.insert(
                "processes".into(),
                Import {
                    contract: processes::contract(),
                    cardinality: Cardinality::One,
                },
            );
            bindings["processes"] =
                json!([{"kind":"instance","path":["processes"],"export":"processes"}]);
            instances["processes"] = json!({"key":Uuid::new_v4(),"package":{"source":"pinned","package":processes.application_ref()},"usePackage":"host","configuration":{"values":{
                "helper":std::env::current_exe().unwrap(),"filesystem":maka_sandbox::filesystem::Policy::uniform(maka_sandbox::filesystem::Access::Write),"network":maka_sandbox::Network::Allowed
            }}});
            packages.push(processes);
            native
                .insert(
                    "test.automation".into(),
                    Arc::new(|_, _| {
                        Box::pin(async {
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    "tools".into(),
                                    maka_plugin_core::runtime::Published {
                                        contract: tool_provider::contract(),
                                        value: super::tool_providers::tests::provider(),
                                    },
                                )])),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .unwrap();
            let manifest = json!({
                "schemaVersion":1,"id":"test.automation","displayName":"Watch","description":"Watch",
                "application":Declaration{host:Some(EntryDeclaration{
                    implementation:Implementation::Native{implementation:"test.automation".into()},
                    configuration:json!({"type":"object"}).into(),imports:BTreeMap::new(),
                    exports:BTreeMap::from([("tools".into(),Export{contract:tool_provider::contract(),availability:Availability::Required})]),
                }),hosts:BTreeMap::new(),ui:None,composition:None},
                "roomSpaces":[{"id":"watch","displayName":"Watch","hostEntry":"host.js","uiEntry":"ui.js"}]
            });
            let provider=Package::new(BTreeMap::from([
                (maka_packages::MANIFEST_FILE.into(),serde_json::to_vec(&manifest).unwrap()),
                ("ui.js".into(),b"export default {};".to_vec()),
                ("host.js".into(),br#"let last=null;
                  export default {__makaHostCall(op,input) {
                    if(op==="observe") return {spaceId:"watch",seat:{seatId:input.seatId},view:last};
                    if(op==="act"){
                      last=[input.seatId,input.action];
                      const events=Array.from({length:65},(_,i)=>({kind:"move",payload:{seq:i+1}}));
                      return {reply:{ok:true},events:{[input.seatId]:events}};
                    }
                    return {};
                  }};"#.to_vec())
            ])).unwrap();
            imports.insert(
                tool_provider::IMPORT.into(),
                Import {
                    contract: tool_provider::contract(),
                    cardinality: Cardinality::Dynamic { max: 1 },
                },
            );
            bindings[tool_provider::IMPORT] =
                json!([{"kind":"instance","path":["watch"],"export":"tools"}]);
            instances["watch"] = json!({"key":Uuid::new_v4(),"package":{"source":"pinned","package":provider.application_ref()},"usePackage":"host"});
            packages.push(provider);
        }
        if let Some(handler) = decisions {
            let contract = maka_workspace_api::decisions_api::evaluate_contract();
            let export_contract = contract.clone();
            native
                .insert(
                    "test.decisions_api".into(),
                    Arc::new(move |_, _| {
                        let handler = handler.clone();
                        let export_contract = export_contract.clone();
                        Box::pin(async move {
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    maka_workspace_api::decisions_api::EXPORT.into(),
                                    maka_plugin_core::runtime::Published {
                                        contract: export_contract,
                                        value: handler,
                                    },
                                )])),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert test decisions_api");
            let dec_pkg = package(
                "test.decisions_api",
                EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.decisions_api".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        maka_workspace_api::decisions_api::EXPORT.into(),
                        Export {
                            contract: contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                },
            );
            imports.insert(
                "decisions_api".into(),
                Import {
                    contract,
                    cardinality: Cardinality::Optional,
                },
            );
            bindings["decisions_api"] = json!([{
                "kind": "instance",
                "path": ["decisions_api"],
                "export": maka_workspace_api::decisions_api::EXPORT
            }]);
            instances["decisions_api"] = json!({
                "key": Uuid::new_v4(),
                "usePackage": "host",
                "package": { "source": "pinned", "package": dec_pkg.application_ref() }
            });
            packages.push(dec_pkg);
        }
        let tool_discovery = extra_service
            .as_ref()
            .is_some_and(ExtraService::is_skill_library);
        let extra_tools = if let Some(extra) = extra_service {
            let impl_name = format!("test.{}", extra.import_name);
            let export_name = extra.import_name.clone();
            let export_contract = extra.contract.clone();
            let handler = extra.handler;
            native
                .insert(
                    impl_name.clone(),
                    Arc::new(move |_, _| {
                        let handler = handler.clone();
                        let export_name = export_name.clone();
                        let export_contract = export_contract.clone();
                        Box::pin(async move {
                            NativeActivation {
                                exports: Ok(BTreeMap::from([(
                                    export_name,
                                    maka_plugin_core::runtime::Published {
                                        contract: export_contract,
                                        value: handler,
                                    },
                                )])),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert extra service");
            let pkg = package(
                &impl_name,
                EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: impl_name.clone(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        extra.import_name.clone(),
                        Export {
                            contract: extra.contract.clone(),
                            availability: Availability::Required,
                        },
                    )]),
                },
            );
            imports.insert(
                extra.import_name.clone(),
                Import {
                    contract: extra.contract,
                    cardinality: Cardinality::One,
                },
            );
            bindings[&extra.import_name] = json!([{
                "kind": "instance",
                "path": [&extra.import_name],
                "export": &extra.import_name
            }]);
            instances[&extra.import_name] = json!({
                "key": Uuid::new_v4(),
                "usePackage": "host",
                "package": { "source": "pinned", "package": pkg.application_ref() }
            });
            packages.push(pkg);
            extra.tools
        } else {
            Vec::new()
        };
        let agent_pkg = package(
            "test.agent",
            EntryDeclaration {
                implementation: Implementation::Native {
                    implementation: crate::IMPLEMENTATION.into(),
                },
                configuration: crate::configuration_schema().into(),
                imports,
                exports: BTreeMap::from([(
                    crate::EXPORT.into(),
                    Export {
                        contract: crate::contract(),
                        availability: Availability::Required,
                    },
                )]),
            },
        );
        let gateway_pkg = package(
            "test.gateway",
            EntryDeclaration {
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
            },
        );
        let mut values = json!({
            "permissions": {
                "access": access,
                "requestPermissions": true
            },
            "tools": [
                service_tool("SessionCreate", "sessionCreate"),
                service_tool("SessionSend", "sessionSend")
            ]
        });
        if baka {
            values["baka"] = json!(true);
            values["tools"].as_array_mut().unwrap().extend([
                service_tool("ManageMemory", "manageMemory"),
                service_tool("SessionRead", "sessionRead"),
            ]);
        }
        if scheduled_tasks {
            values["scheduledTasks"] = json!(true);
            values["toolDiscovery"] = json!(tool_discovery);
            values["goals"] = json!(true);
            values["todo"] = json!(true);
            let tools = values["tools"].as_array_mut().unwrap();
            tools[0]["nestable"] = json!(true);
            if tool_discovery {
                let mut mcp_tool = service_tool("mcp__fixture__list", "sessionList");
                mcp_tool["nestable"] = json!(true);
                tools.extend([mcp_tool, service_tool("AskUserQuestion", "sessionList")]);
            }
            for (name, method) in [
                ("RoomSpaceAct", "roomSpaceAct"),
                ("RoomSpaceObserve", "roomSpaceObserve"),
                ("ListChildren", "sessionList"),
                ("PostToRoom", "sessionSend"),
                ("AgentRole", "agentRole"),
                ("SessionManage", "sessionManage"),
                ("SessionRespond", "respond"),
                ("RawSend", "send"),
                ("SessionStop", "sessionStop"),
                ("NeedsApproval", "sessionRead"),
            ] {
                let mut tool = service_tool(name, method);
                tool["nestable"] = json!(true);
                if name == "NeedsApproval" {
                    tool["confirmation"] = json!("required");
                }
                tools.push(tool);
            }
            let process_input = ("ProcessInput", "processes", "writeStdin", "json", "json");
            for (name, service, method, input, result) in [
                ("Shell", "processes", "execute", "shell", "json"),
                (
                    "BackgroundTaskHealth",
                    "processes",
                    "health",
                    "json",
                    "json",
                ),
                ("ProcessStop", "processes", "stop", "json", "json"),
                ("Read", "files", "read", "json", "image"),
                ("SaveFile", "files", "write", "json", "json"),
            ]
            .into_iter()
            .chain(tool_discovery.then_some(process_input))
            {
                tools.push(json!({
                    "name":name, "description":name, "target":{"kind":"import","name":service},
                    "method":method, "input":input, "confirmation":"preapproved", "result":result, "nestable":true
                }));
            }
        }
        if recall {
            values["recall"] = json!(true);
        }
        if !extra_tools.is_empty() {
            values["tools"].as_array_mut().unwrap().extend(extra_tools);
        }
        if let Some(external) = external {
            values["external"] = external;
        }
        instances["agent"] = json!({
            "key": AGENT_KEY, "package":{"source":"pinned","package":agent_pkg.application_ref()},
            "usePackage":"host","configuration":{"values":values},"bindings":bindings
        });
        instances["gateway"] = json!({
            "key": GATEWAY_KEY,"package":{"source":"pinned","package":gateway_pkg.application_ref()},
            "usePackage":"host","bindings":{"agent":[{"kind":"instance","path":["agent"],"export":crate::EXPORT}]}
        });
        packages.extend([agent_pkg, gateway_pkg]);
        let source = store
            .commit_application(
                deployment,
                expected_revision,
                serde_json::from_value(json!({"instances":instances})).expect("application spec"),
                vec![],
                packages,
            )
            .await
            .expect("commit application");
        let configuration = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [GATEWAY_KEY],
                    "import": "agent",
                    "grant": {
                        "methods": [
                            "create", "fork", "sessionCreate", "roomManage", "testScheduleScript", "testExternalAcpAgent", "openBaka", "send", "stop", "work", "observe",
                            "queue", "editQueue", "pendingInteractions",
                            "interaction", "respond", "execution", "continueRun",
                            "predictNextMessage", "changeMemory", "compact",
                            "quickToolsConnect", "quickToolsSync", "quickToolsApplyResult"
                        ],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        if expected_revision == 0 {
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");
        }
        let host = Host::open_with_options(
            store,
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
        (
            host,
            rx.await.expect("gateway services"),
            owner_rx.await.expect("agent owner"),
        )
    }

    pub(crate) async fn reactivate_external(&mut self, external: Option<Value>) {
        self.reactivate_external_with_seed(external, async |_, _, _| {})
            .await;
    }

    pub(crate) async fn reactivate_baka(&mut self, baka: bool) {
        self.baka = baka;
        self.reactivate_external(None).await;
    }

    pub(crate) async fn reactivate_external_with_root_seed<T>(
        &mut self,
        external: Option<Value>,
        seed: impl AsyncFnOnce(&Arc<RootStore>) -> T,
    ) -> T {
        self.host.shutdown().await.expect("shutdown prior host");
        let (store, state) = Self::open_state(self.root.clone()).await;
        let seeded = seed(&store).await;
        let (host, services, owner) = Self::activate(
            store,
            state,
            self.deployment,
            self.revision,
            &self.access,
            self.baka,
            external,
            false,
            self.recall,
            None,
            None,
            None,
            None,
        )
        .await;
        self.revision += 1;
        self.host = host;
        self.services = services;
        self.owner = owner;
        seeded
    }

    pub(crate) async fn reactivate_with_extra_service(&mut self, extra_service: ExtraService) {
        self.host.shutdown().await.expect("shutdown prior host");
        let (store, state) = Self::open_state(self.root.clone()).await;
        let (host, services, owner) = Self::activate(
            store,
            state,
            self.deployment,
            self.revision,
            &self.access,
            self.baka,
            None,
            false,
            self.recall,
            None,
            None,
            None,
            Some(extra_service),
        )
        .await;
        self.revision += 1;
        self.host = host;
        self.services = services;
        self.owner = owner;
    }

    pub(super) async fn reactivate_external_with_seed<T>(
        &mut self,
        external: Option<Value>,
        seed: impl AsyncFnOnce(&AgentStore, Uuid, &str) -> T,
    ) -> T {
        self.host.shutdown().await.expect("shutdown prior host");
        let (store, state) = Self::open_state(self.root.clone()).await;
        // A live queue can advance a newly admitted Run before the fixture claims it.
        let seeded = seed(&state, self.deployment, &self.ws_path).await;
        let (host, services, owner) = Self::activate(
            store,
            state,
            self.deployment,
            self.revision,
            &self.access,
            self.baka,
            external,
            false,
            self.recall,
            None,
            None,
            None,
            None,
        )
        .await;
        self.revision += 1;
        self.host = host;
        self.services = services;
        self.owner = owner;
        seeded
    }

    pub(crate) async fn reactivate_scheduled_with_seed<T>(
        &mut self,
        seed: impl AsyncFnOnce(&AgentStore, &Arc<RootStore>, Uuid, &str) -> T,
    ) -> T {
        self.host.shutdown().await.expect("shutdown prior host");
        let (store, state) = Self::open_state(self.root.clone()).await;
        let seeded = seed(&state, &store, self.deployment, &self.ws_path).await;
        let (host, services, owner) = Self::activate(
            store,
            state,
            self.deployment,
            self.revision,
            &self.access,
            self.baka,
            None,
            true,
            self.recall,
            None,
            None,
            None,
            None,
        )
        .await;
        self.revision += 1;
        self.host = host;
        self.services = services;
        self.owner = owner;
        seeded
    }

    pub(crate) fn request(&self) -> NativeRequest {
        self.services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("user request")
    }

    pub(crate) async fn is_idle(&self, allow_observations: bool) -> bool {
        self.host
            .is_idle(allow_observations)
            .await
            .expect("host idle state")
    }

    pub(crate) async fn query(&self, method: &str, input: Value) -> Value {
        self.request()
            .call("agent", 0, method.into(), input, Attachments::new())
            .expect("call")
            .await
            .expect("query response")
    }

    pub(crate) async fn mutate(&self, method: &str, input: Value) -> Value {
        let reply = self
            .request()
            .mutate(
                "agent",
                0,
                method.into(),
                input,
                Uuid::new_v4(),
                json!({}),
                Attachments::new(),
            )
            .expect("mutate")
            .await
            .expect("mutate response");
        returned_result(&reply).expect("mutate result")
    }

    pub(crate) async fn policy(&self) -> Policy {
        self.config.runtime_policy().await.expect("runtime policy")
    }

    pub(crate) async fn create_session_with_tools(&self, title: &str, tools: &[&str]) -> String {
        let created = self
            .mutate(
                "create",
                json!({
                    "title": title,
                    "automaticTitle": false,
                    "labels": [],
                    "tools": tools,
                    "workspace": { "kind": "directory", "path": self.ws_path },
                    "backend": self.backend()
                }),
            )
            .await;
        assert_eq!(created["kind"], "created", "{created}");
        created["session"]["id"]
            .as_str()
            .expect("session id")
            .to_owned()
    }

    pub(crate) fn backend(&self) -> Value {
        json!({
            "kind": "model",
            "connectionId": self.connection_id,
            "modelId": MODEL,
            "thinkingLevel": null
        })
    }

    pub(crate) async fn send(&self, session: &str, message: Value) -> Value {
        let mut input = json!({ "sessionId": session });
        match message {
            Value::String(_) => input["message"] = message,
            Value::Object(fields) => input.as_object_mut().expect("send input").extend(fields),
            other => panic!("unsupported send message: {other}"),
        }
        let sent = self.mutate("send", input).await;
        assert_eq!(sent["kind"], "queued", "{sent}");
        sent
    }

    pub(super) async fn pending_request(&self, session: &str, kind: &str) -> String {
        loop {
            let pending = self
                .query("pendingInteractions", json!({ "sessionId": session }))
                .await;
            if let Some(entry) = pending["entries"]
                .as_array()
                .expect("pending interactions")
                .first()
            {
                assert_eq!(entry["kind"], kind, "{entry}");
                return entry["requestId"].as_str().expect("request id").to_owned();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(crate) async fn approval(&self, session: &str) -> (String, String) {
        let request_id = self.pending_request(session, "service_approval").await;
        let record = self
            .query(
                "interaction",
                json!({ "sessionId": session, "requestId": request_id }),
            )
            .await;
        let method = record["request"]["method"]
            .as_str()
            .expect("approval method");
        (request_id, method.to_owned())
    }

    pub(crate) async fn respond(&self, session: &str, request_id: &str, decision: &str) {
        let recorded = self
            .mutate(
                "respond",
                json!({
                    "sessionId": session,
                    "requestId": request_id,
                    "answer": { "kind": "service_approval", "decision": decision }
                }),
            )
            .await;
        assert_eq!(recorded["kind"], "recorded", "{recorded}");
    }

    pub(crate) async fn decide(&self, session: &str, decision: &str) -> String {
        let (request_id, method) = self.approval(session).await;
        self.respond(session, &request_id, decision).await;
        method
    }

    pub(crate) async fn wait_done(&self, session: &str, sent: &Value) {
        let target = json!({ "kind": "message", "messageId": sent["messageId"] });
        loop {
            let work = self
                .query("work", json!({ "sessionId": session, "target": target }))
                .await;
            if work["kind"] == "delivered" {
                let state = work["execution"]["state"]["kind"].as_str().unwrap_or("");
                if state == "completed" {
                    return;
                }
                assert!(
                    matches!(state, "admitted" | "running" | "waiting"),
                    "unexpected run state: {work}"
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(crate) async fn wait_idle(&self, session: &str) {
        loop {
            let observed = self.query("observe", json!({ "sessionId": session })).await;
            let queue = self.query("queue", json!({ "sessionId": session })).await;
            let queued = queue["entries"]
                .as_array()
                .is_some_and(|entries| !entries.is_empty());
            if observed["run"].is_null() && !queued {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub(crate) async fn connect_desktop(
        &self,
        client_id: &str,
        revision: u64,
        settings: &QuickToolsPreferences,
    ) -> (NativeRequest, Subscription) {
        let req = self.request();
        let mut stream = req
            .subscribe(
                "agent",
                0,
                "quickToolsConnect".into(),
                json!({
                    "clientId": client_id,
                    "platform": "macos",
                    "revision": revision,
                    "settings": settings,
                    "commands": [{
                        "key": "clipboard-history-ui/tool/clipboard",
                        "title": "Clipboard history",
                        "keywords": ["cb", "clipboard"]
                    }]
                }),
                Attachments::new(),
            )
            .expect("subscribe")
            .await
            .expect("quickToolsConnect stream");
        let first = stream.recv().await.expect("connected event");
        assert_eq!(first["kind"], "connected", "{first}");
        (req, stream)
    }

    pub(crate) async fn service_approval_record(&self, session: &str) -> (String, Value) {
        let (request_id, _) = self.approval(session).await;
        let record = self
            .query(
                "interaction",
                json!({ "sessionId": session, "requestId": request_id }),
            )
            .await;
        (request_id, record)
    }
}
