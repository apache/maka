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

//! Original runtime custody, not another execution or recovery ledger.
use super::*;
use futures_util::{
    FutureExt, StreamExt,
    stream::{BoxStream, FuturesUnordered, SelectAll},
};
use maka_event_log::root_store::{RetainedWorkSettlement, SessionWorkLease, WorkEffects};

pub(super) enum OriginalScope {
    Driver {
        driver: Option<Arc<driver::NativeDriver>>,
        cells: Option<Arc<driver_cells::RunCells>>,
        effects: WorkEffects,
        state: maka_agent_state::Store,
        pending: Option<Box<maka_agent_engine::PendingPublication>>,
    },
    Preparation(Option<Box<driver_model::DriverModel>>),
}
struct RetainedMaterial {
    original: Arc<OriginalScope>,
    settlement: RetainedWorkSettlement,
}
pub(super) struct RetainedScope {
    material: std::sync::Mutex<Option<RetainedMaterial>>,
    close_requested: CancellationToken,
    close_checked: CancellationToken,
    observer_exited: std::sync::atomic::AtomicBool,
    observer: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

struct ObserverExitGuard {
    retained: Arc<RetainedScope>,
    owner: Arc<Owner>,
}

impl Drop for ObserverExitGuard {
    fn drop(&mut self) {
        if self
            .retained
            .material
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            self.retained
                .observer_exited
                .store(true, std::sync::atomic::Ordering::Release);
            self.owner.physical_availability_changed();
        }
    }
}

impl RetainedScope {
    pub(super) fn observer_exited(&self) -> bool {
        self.observer_exited
            .load(std::sync::atomic::Ordering::Acquire)
    }
    async fn release(self: &Arc<Self>, owner: &Arc<Owner>, session: &str) {
        let mut runs = owner.runs.state().await;
        if let Some(material) = self.material.lock().unwrap().take() {
            drop(material.original);
            material.settlement.confirm_cleanup();
        }
        if let Some(scopes) = runs.retained_cleanup.get_mut(session) {
            scopes.retain(|candidate| !Arc::ptr_eq(candidate, self));
            if scopes.is_empty() {
                runs.retained_cleanup.remove(session);
            }
        }
        drop(runs);
        owner.physical_availability_changed();
    }
}
impl OriginalScope {
    async fn join_workers(&self) -> Result<(), RunError> {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => driver.join_original_workers().await,
            Self::Driver {
                driver: None,
                cells: Some(cells),
                ..
            } => {
                cells.join_original_workers().await;
                Ok(())
            }
            Self::Preparation(Some(model)) => model.original_worker_join().await,
            _ => Ok(()),
        }
    }

    fn model_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => match &driver.backend {
                driver::NativeBackend::Model { model, .. } => {
                    Some(model.original_cleanup.changes())
                }
                _ => None,
            },
            Self::Preparation(Some(model)) => Some(model.original_cleanup.changes()),
            _ => None,
        }
    }
    async fn signals(&self) -> Vec<BoxFuture<'static, ()>> {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => driver.original_cleanup_signals().await,
            Self::Driver {
                driver: None,
                cells: Some(cells),
                ..
            } => cells.original_cleanup_signals(),
            _ => Vec::new(),
        }
    }
    fn is_unrecoverable(&self) -> bool {
        match self {
            Self::Driver {
                driver: Some(driver),
                ..
            } => driver.is_cleanup_unrecoverable(),
            Self::Driver {
                driver: None,
                cells: None,
                pending: None,
                ..
            } => true,
            Self::Preparation(Some(model)) => model.is_cleanup_unrecoverable(),
            Self::Preparation(None) => true,
            _ => false,
        }
    }
    async fn confirmed(&self) -> Result<bool, RunError> {
        match self {
            Self::Driver {
                driver,
                cells,
                effects,
                state,
                pending,
            } => {
                if let Some(pending) = pending {
                    pending.reconcile(state).await?;
                }
                let closed = match (driver, cells) {
                    (Some(driver), _) => driver.original_cleanup_confirmed().await?,
                    (None, Some(cells)) => {
                        cells.coordinator.cancel();
                        cells.close_original_workers();
                        cells.coordinator.is_idle()
                            && !cells.has_original_workers()
                            && cells.original_cleanup_confirmed().await?
                    }
                    (None, None) => pending.is_some(),
                };
                Ok(closed && !effects.has_pending())
            }
            Self::Preparation(Some(model)) => model.original_cleanup_confirmed().await,
            // The original owner was lost before providing a resource observer.
            Self::Preparation(None) => Ok(false),
        }
    }
}
impl Owner {
    pub(super) async fn try_confirm_retained_scopes(self: &Arc<Self>) {
        let scopes = {
            let runs = self.runs.state().await;
            runs.retained_cleanup
                .values()
                .flat_map(|scopes| scopes.iter().cloned())
                .collect::<Vec<_>>()
        };
        for scope in &scopes {
            scope.close_requested.cancel();
        }
        for scope in scopes {
            let observer = scope.observer.lock().unwrap().take();
            if let Some(mut observer) = observer {
                tokio::select! {
                    result = &mut observer => if let Err(error) = result {
                        tracing::error!(%error, "Original cleanup observer failed to join normally");
                    },
                    () = scope.close_checked.cancelled() => {
                        *scope.observer.lock().unwrap() = Some(observer);
                    }
                }
            }
            let material = scope.material.lock().unwrap();
            let Some(material) = material.as_ref() else {
                continue;
            };
            let (kind, run) = match material.original.as_ref() {
                OriginalScope::Driver {
                    driver: Some(driver),
                    ..
                } => ("driver", Some(driver.access.execution().run_id)),
                OriginalScope::Driver { .. } => ("driver_missing", None),
                OriginalScope::Preparation(Some(model)) => {
                    ("preparation", Some(model.execution.run_id))
                }
                OriginalScope::Preparation(None) => ("preparation_missing", None),
            };
            tracing::warn!(scope_kind = kind, run_id = ?run, "Original retained Scope has no positive Root cleanup fence");
        }
    }

    pub(super) async fn retain_original_preparation(
        self: &Arc<Self>,
        session: String,
        lease: SessionWorkLease,
        model: Option<driver_model::DriverModel>,
    ) {
        self.retain_original_scope(
            session,
            lease,
            OriginalScope::Preparation(model.map(Box::new)),
        )
        .await;
    }
    pub(super) async fn retain_original_scope(
        self: &Arc<Self>,
        session: String,
        lease: SessionWorkLease,
        original: OriginalScope,
    ) {
        if let OriginalScope::Driver { effects, .. } = &original {
            let _historical_failure = effects.seal();
        }
        let original = Arc::new(original);
        let settlement = lease.retain_original_material(original.clone());
        let scope = Arc::new(RetainedScope {
            material: std::sync::Mutex::new(Some(RetainedMaterial {
                original,
                settlement,
            })),
            close_requested: CancellationToken::new(),
            close_checked: CancellationToken::new(),
            observer_exited: std::sync::atomic::AtomicBool::new(false),
            observer: std::sync::Mutex::new(None),
        });
        let mut runs = self.runs.state().await;
        runs.retained_cleanup
            .entry(session.clone())
            .or_default()
            .push(scope.clone());
        scope.start_observer(self.clone(), session);
        drop(runs);
        self.physical_availability_changed();
    }
}
impl RetainedScope {
    fn start_observer(self: &Arc<Self>, owner: Arc<Owner>, session: String) {
        let mut observer_slot = self.observer.lock().unwrap();
        if observer_slot.is_some() {
            return;
        }
        if self.material.lock().unwrap().is_none() {
            return;
        }
        let retained = self.clone();
        let observer = tokio::spawn(async move {
            let _exit_guard = ObserverExitGuard {
                retained: retained.clone(),
                owner: owner.clone(),
            };
            let mut notices = match owner.store.subscribe_session(&session) {
                Ok(notices) => Some(notices),
                Err(error) => {
                    tracing::error!(%error, "original SQL cleanup observation unavailable");
                    None
                }
            };
            let mut physical = FuturesUnordered::<BoxFuture<'static, ()>>::new();
            let mut cells = SelectAll::<BoxStream<'static, ()>>::new();
            let mut model_changes;
            {
                let original = match retained.material.lock().unwrap().as_ref() {
                    Some(material) => material.original.clone(),
                    None => return,
                };
                model_changes = original.model_changes();
                match original.as_ref() {
                    OriginalScope::Driver {
                        driver,
                        cells: preflight_cells,
                        ..
                    } => {
                        if let Some(runtime) = driver
                            .as_ref()
                            .and_then(|driver| driver.run_cells())
                            .or(preflight_cells.as_ref())
                        {
                            let (js, python, coordinator) = runtime.physical_changes();
                            for receiver in [js, python, coordinator] {
                                cells.push(
                                    futures_util::stream::unfold(
                                        receiver,
                                        |mut receiver| async move {
                                            receiver.changed().await.ok()?;
                                            Some(((), receiver))
                                        },
                                    )
                                    .boxed(),
                                );
                            }
                        }
                        physical.push(
                            async move {
                                if let OriginalScope::Driver { effects, .. } = original.as_ref() {
                                    let _historical_failure = effects.settle().await;
                                }
                            }
                            .boxed(),
                        );
                    }
                    OriginalScope::Preparation(Some(model)) => {
                        let workers = model.workers.clone();
                        physical.push(
                            async move {
                                workers.wait().await;
                            }
                            .boxed(),
                        );
                    }
                    OriginalScope::Preparation(None) => {}
                }
            }
            loop {
                if let Some(changes) = model_changes.as_mut() {
                    changes.borrow_and_update();
                }
                if let Some(notices) = notices.as_mut() {
                    notices.borrow_and_update();
                }
                let original = {
                    let material = retained.material.lock().unwrap();
                    match material.as_ref() {
                        Some(material) => material.original.clone(),
                        None => return,
                    }
                };
                let close_round = retained.close_requested.is_cancelled()
                    && !retained.close_checked.is_cancelled();
                let probe = std::panic::AssertUnwindSafe(async {
                    if close_round {
                        // Only owned joins are drained. Effect signals remain wakeups,
                        // so an unconfirmed external fence cannot block shutdown.
                        original.join_workers().await?;
                    }
                    physical.extend(original.signals().await);
                    // Drain ready hints so every remaining source has installed its wake.
                    futures_util::future::poll_fn(|cx| {
                        while let std::task::Poll::Ready(Some(())) = physical.poll_next_unpin(cx) {}
                        std::task::Poll::Ready(())
                    })
                    .await;
                    let confirmed = original.confirmed().await;
                    // A probe may itself retain a newly pending original reader.
                    if !matches!(&confirmed, Ok(true)) {
                        physical.extend(original.signals().await);
                    }
                    confirmed
                })
                .catch_unwind()
                .await;
                let (panicked, confirmed) = match probe {
                    Ok(confirmed) => (false, confirmed),
                    Err(_) => (
                        true,
                        Err(RunError::Internal("original cleanup probe panicked".into())),
                    ),
                };
                let unrecoverable = panicked || original.is_unrecoverable();
                drop(original);
                if matches!(&confirmed, Ok(true)) {
                    physical.clear();
                    cells.clear();
                    retained.release(&owner, &session).await;
                    return;
                }
                match confirmed {
                    Ok(true) => unreachable!("confirmed scope handled"),
                    Ok(false) => {}
                    Err(error) => tracing::error!(%error, "original cleanup remains unconfirmed"),
                }
                if unrecoverable {
                    retained
                        .observer_exited
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                if close_round {
                    // Report the failed close probe without losing late original ACKs.
                    retained.close_checked.cancel();
                }
                if unrecoverable {
                    return;
                }
                tokio::select! {
                    biased;
                    () = retained.close_requested.cancelled(), if !retained.close_checked.is_cancelled() => {},
                    changed = async { model_changes.as_mut().expect("original model receiver branch enabled").changed().await }, if model_changes.is_some() => if changed.is_err() { model_changes = None; },
                    changed = async { notices.as_mut().expect("SQL receiver branch enabled").changed().await }, if notices.is_some() => if changed.is_err() { notices = None; },
                    _ = physical.next(), if !physical.is_empty() => {},
                    _ = cells.next(), if !cells.is_empty() => {},
                    else => return,
                }
            }
        });
        *observer_slot = Some(observer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_engine::cleanup::Evidence;
    use maka_agent_facts::provider::Credential;
    use maka_agent_facts::{
        cells::CellStatus,
        configuration::{CatalogMutationResult, ModelSelection},
        durable::{
            BackendSpec, Budget, RunId, RunOrigin, RunSpec, SCHEMA_VERSION, Trigger, UnixMillis,
        },
        execution::{CodeLanguage, CollaborationMode, ModelBinding},
        language::Language,
        tool_call::ToolCallIdentity,
        tool_output::{ToolOutput, ToolSuccess},
        tools::{
            PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError,
            ToolHandler, ToolPreparer,
        },
    };
    use maka_agent_state::{Admission, ContentBlob, DriverDomain, Store};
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
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        operation::{OperationOutcome, OperationResult, Receipt},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use maka_tools::{ToolCatalog, ToolNesting, ToolRegistration, ToolSemantics};
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, sync::Mutex, time::Duration};
    use tokio::sync::{Notify, oneshot};

    #[derive(Clone, Copy)]
    enum BackendKind {
        Model,
        Executor,
    }

    struct StuckTool {
        entered: Arc<Notify>,
        release: Mutex<Option<oneshot::Receiver<Result<ToolSuccess, ToolError>>>>,
    }

    impl ToolPreparer for StuckTool {
        fn names(&self) -> Vec<String> {
            vec!["StuckExternal".into()]
        }
        fn prepare(
            &self,
            _name: String,
            _input: Value,
            _context: ToolCallContext,
            _cancellation: CancellationToken,
        ) -> PreparationFuture {
            let entered = self.entered.clone();
            let release = self.release.lock().unwrap().take();
            Box::pin(async move {
                Ok(PreparedEffect::new(move |_cancel| {
                    Box::pin(async move {
                        entered.notify_waiters();
                        match release.expect("stuck tool receiver").await {
                            Ok(result) => result,
                            Err(_) => Err(ToolError::Failed("stuck tool sender dropped".into())),
                        }
                    })
                }))
            })
        }
    }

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

    struct Fixture {
        _dir: tempfile::TempDir,
        workspace: std::path::PathBuf,
        host: Arc<Host>,
        owner: Arc<Owner>,
        services: NativeServices,
        connection_id: String,
    }

    async fn open_fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace dir");

        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let config = Arc::new(
            ConfigurationStore::for_root(root_owner.clone())
                .await
                .expect("open config"),
        );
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
                        "slug": "cleanup-test",
                        "name": "Cleanup Test",
                        "provider": provider,
                        "configuration": {"baseUrl": "http://127.0.0.1:9/v1"},
                        "enabled": true,
                        "enabledModelIds": ["fixture-default"],
                        "modelOverrides": {
                            "fixture-default": {
                                "contextWindow": 32768,
                                "codeMode": true,
                                "codeModeLanguage": "javascript",
                                "apiProtocol": "openai-chat-completions"
                            }
                        }
                    }
                }))
                .expect("connection request"),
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
                            "slug": "cleanup-test",
                            "configuration": {"baseUrl": "http://127.0.0.1:9/v1"}
                        },
                        "configuration": {"baseUrl": "http://127.0.0.1:9/v1"}
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": {"apiKey": "test-key"}
                    }
                }))
                .expect("login request"),
            )
            .await
            .expect("prepare oauth login")
        else {
            panic!("expected ready login");
        };
        assert!(login.claim().await.expect("claim login"));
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
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        let connection_id = connection.connection_id;
        drop(config);

        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let store = Arc::new(
            RootStore::open(root_owner, &migrations)
                .await
                .expect("open store"),
        );
        let data = store.data_writer().expect("data writer");
        let state = Store::new(
            data.clone(),
            DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");

        let (owner_tx, owner_rx) = oneshot::channel();
        let owner_tx = Arc::new(Mutex::new(Some(owner_tx)));
        let (svc_tx, svc_rx) = oneshot::channel();
        let svc_tx = Arc::new(Mutex::new(Some(svc_tx)));

        let catalog = Arc::new(maka_providers::catalog::Catalog::new(
            maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
        ));
        let helper = std::env::current_exe().expect("current exe");
        let mut native = NativeRegistry::default();
        native
            .insert(
                maka_agent_api::IMPLEMENTATION.into(),
                Arc::new(move |context, configuration| {
                    let catalog = catalog.clone();
                    let state = state.clone();
                    let helper = helper.clone();
                    let owner_tx = owner_tx.clone();
                    Box::pin(async move {
                        match Owner::open(
                            context,
                            configuration,
                            catalog,
                            state,
                            helper,
                            crate::Resources::default(),
                        )
                        .await
                        {
                            Ok(owner) => {
                                if let Some(tx) = owner_tx.lock().unwrap().take() {
                                    let _ = tx.send(owner.clone());
                                }
                                let service = Arc::new(crate::service::Agent(owner));
                                NativeActivation {
                                    exports: Ok(BTreeMap::from([(
                                        crate::EXPORT.into(),
                                        maka_plugin_core::runtime::Published {
                                            contract: crate::contract(),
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
                    let svc_tx = svc_tx.clone();
                    Box::pin(async move {
                        if let Some(tx) = svc_tx.lock().unwrap().take() {
                            let _ = tx.send(ctx.services());
                        }
                        NativeActivation {
                            exports: Ok(BTreeMap::new()),
                            owner: Arc::new(()),
                        }
                    })
                }),
            )
            .expect("insert gateway");

        let gateway_key = Uuid::from_u128(0xC1EA_0001);
        let configuration = HostConfiguration::PublicHost {
            endpoints: serde_json::from_value(json!({
                "agent": {
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": ["create"],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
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
                            "key": Uuid::from_u128(0xC1EA_0002),
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "permissions": {
                                        "access": "read_only",
                                        "requestPermissions": false
                                    },
                                    "tools": [],
                                    "external": {
                                        "runtimes": {
                                            "claude": true
                                        }
                                    }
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

        let owner = owner_rx.await.expect("owner");
        let services = svc_rx.await.expect("services");
        Fixture {
            _dir: dir,
            workspace,
            host,
            owner,
            services,
            connection_id,
        }
    }

    async fn create_session(fixture: &Fixture) -> String {
        let req = fixture
            .services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("request");
        let reply = req
            .mutate(
                "agent",
                0,
                "create".into(),
                json!({
                    "title": "cell-cleanup-race",
                    "automaticTitle": false,
                    "labels": [],
                    "tools": null,
                    "workspace": {
                        "kind": "directory",
                        "path": fixture.workspace.to_string_lossy()
                    },
                    "backend": {
                        "kind": "model",
                        "connectionId": fixture.connection_id,
                        "modelId": "fixture-default",
                        "thinkingLevel": null
                    }
                }),
                Uuid::new_v4(),
                json!({}),
                Attachments::default(),
            )
            .expect("begin create")
            .await
            .expect("create reply");
        req.finish().await.expect("finish create");
        let Receipt::Recorded {
            outcome:
                OperationOutcome::Returned {
                    result: OperationResult::Success { value },
                },
            ..
        } = reply.receipt
        else {
            panic!("expected created session receipt: {reply:?}");
        };
        assert_eq!(value["kind"], "created");
        value["session"]["id"].as_str().expect("session id").into()
    }

    struct DriverFixture {
        session_id: String,
        driver: Arc<driver::NativeDriver>,
        cells: Arc<driver_cells::RunCells>,
        external_effects: Option<driver_external_effects::NativeExternalEffects>,
        lease: SessionWorkLease,
        effects: WorkEffects,
        state: Store,
        access: Arc<access::RunAccess>,
        cancellation: CancellationToken,
    }

    async fn build_driver(
        fixture: &Fixture,
        kind: BackendKind,
        catalog: ToolCatalog,
    ) -> DriverFixture {
        let session_id = create_session(fixture).await;
        let current = fixture
            .owner
            .mutable_session(&session_id)
            .await
            .expect("mutable session");
        let dummy = ContentBlob::json(&maka_agent_facts::input::RunInput::ContextCompact {
            request_fingerprint: "fp-cleanup-test".into(),
        })
        .expect("dummy blob");
        let dummy_ref = dummy.reference().clone();
        let run_id = RunId::new();
        let backend_spec = match kind {
            BackendKind::Model => BackendSpec::Model {
                binding: ModelBinding {
                    connection_id: fixture.connection_id.clone(),
                    connection_slug: "cleanup-test".into(),
                    model: "fixture-default".into(),
                },
                descriptor: dummy_ref.clone(),
            },
            BackendKind::Executor => BackendSpec::Executor {
                selection: maka_agent_api::executor::Selection {
                    executor: "external".into(),
                    settings: maka_agent_facts::executor::Settings {
                        runtime: Some("claude".into()),
                        ..Default::default()
                    },
                },
                descriptor: dummy_ref.clone(),
            },
        };
        let spec = RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session_id.clone(),
            owner: fixture.owner.run_owner(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::ContextCompact,
            workspace: current.configuration.workspace.path.clone(),
            permission_basis: maka_sandbox::workspace::PermissionBasis {
                boundary_revision: current.configuration.boundary_revision,
                binding: current.configuration.binding,
            },
            permission_ceiling: maka_sandbox::Permissions {
                sandbox: maka_sandbox::Sandbox::Disabled,
                approval: maka_sandbox::Approval::Never,
            },
            network_approval_ceiling: None,
            filesystem_approval_ceiling: None,
            backend: backend_spec,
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
            input: dummy_ref,
            budget: Budget {
                tokens: None,
                retries: 0,
                deadline: None,
            },
            budget_basis: None,
        };
        fixture
            .owner
            .durable
            .admit(Admission::with_identity(
                run_id,
                spec.clone(),
                UnixMillis(now() as i64),
                vec![dummy],
            ))
            .await
            .expect("admit run");
        let claim = fixture
            .owner
            .durable
            .claim(run_id)
            .await
            .expect("claim run");
        let scope = fixture
            .owner
            .current_work_scope(&session_id, &current.configuration)
            .await
            .expect("work scope");
        let cancellation = fixture.owner.stop.child_token();
        let (lease, effects) = scope.accept(cancellation.clone());
        let access = fixture
            .owner
            .run_access(Arc::new(spec), claim.clone(), &lease)
            .expect("run access");
        let writer = fixture
            .owner
            .store
            .data_writer_for_work(access.custody().as_ref(), &session_id)
            .expect("data writer");
        let state = fixture
            .owner
            .durable
            .with_data_writer(writer)
            .expect("scoped state");

        let workers = TaskTracker::new();
        let cleanup = Evidence::default();
        let cells = driver_cells::RunCells::new(
            fixture.owner.clone(),
            access.clone(),
            fixture
                .owner
                .code_executor
                .clone()
                .with_language(CodeLanguage::JavaScript),
            cleanup.clone(),
        )
        .expect("run cells");

        let (backend, external_effects) = match kind {
            BackendKind::Model => {
                let source = crate::model::Source::select(
                    fixture.owner.configuration.clone(),
                    fixture.owner.catalog.clone(),
                    fixture.owner.credentials.clone(),
                    ModelSelection {
                        connection_id: fixture.connection_id.clone(),
                        model_id: "fixture-default".into(),
                        service_tier: None,
                    },
                    None,
                    session_id.clone(),
                    fixture.owner.revision.clone(),
                )
                .await
                .expect("select model source");
                let (preview_tx, _) = tokio::sync::watch::channel(None);
                let model = driver_model::DriverModel {
                    memory: None,
                    state: state.clone(),
                    history: state.session_history(fixture.owner.run_owner(), session_id.clone()),
                    log: Arc::new(lease.store()),
                    source: Arc::new(source),
                    executor: fixture.owner.credentials.executor.clone(),
                    resources: fixture.owner.services.model_preparation_resources(),
                    execution: access.execution().clone(),
                    cancellation: cancellation.clone(),
                    activation_stop: fixture.owner.stop.clone(),
                    cleanup: cleanup.clone(),
                    workers: workers.clone(),
                    original_cleanup: Default::default(),
                    conversation: Default::default(),
                    replay_cache: Default::default(),
                    handoffs: fixture.owner.prompt_handoffs.clone(),
                    preview: preview_tx,
                };
                (
                    driver::NativeBackend::Model {
                        model,
                        cells: Some(cells.clone()),
                    },
                    None,
                )
            }
            BackendKind::Executor => {
                let backend = fixture
                    .owner
                    .executors
                    .select(maka_agent_api::executor::Selection {
                        executor: "external".into(),
                        settings: maka_agent_facts::executor::Settings {
                            runtime: Some("claude".into()),
                            ..Default::default()
                        },
                    })
                    .expect("select external backend");
                let ext = driver_external_effects::NativeExternalEffects::new(
                    fixture.owner.clone(),
                    access.clone(),
                    claim.clone(),
                    cleanup.clone(),
                    workers.clone(),
                    Some(cells.clone()),
                )
                .expect("external effects");
                let inputs = driver_executor_inputs::NativeInputs::new(
                    fixture.owner.clone(),
                    access.clone(),
                    claim,
                )
                .expect("external inputs");
                let state_root = fixture
                    .owner
                    .store
                    .owned_root()
                    .expect("owned root")
                    .canonical_path()
                    .to_path_buf();
                let executor = Arc::new(driver_executor::DriverExecutor {
                    state: state.clone(),
                    backend,
                    access: access.clone(),
                    inputs: Arc::new(inputs),
                    instructions: None,
                    cancellation: cancellation.clone(),
                    root_observation: cancellation.child_token(),
                    cleanup: cleanup.clone(),
                    workers: workers.clone(),
                    retained: Arc::default(),
                    state_root,
                    prepared_private: Default::default(),
                    candidate_capture: Default::default(),
                    publication: Default::default(),
                });
                (driver::NativeBackend::Executor(executor), Some(ext))
            }
        };

        let mcp = Arc::new(crate::mcp::Catalog {
            revision: None,
            client_mcp: None,
            plugin_overlay: false,
            _parent: None,
            _layer_owner: None,
            tools: fixture.owner.tools.clone(),
            definitions: Arc::default(),
            bindings: Arc::default(),
            live_bindings: Vec::new(),
            live_servers: Arc::default(),
        });
        let driver = Arc::new(driver::NativeDriver::new(
            fixture.owner.clone(),
            state.clone(),
            access.clone(),
            catalog,
            mcp,
            backend,
            cancellation.clone(),
            cleanup,
            workers,
        ));
        if let Some(ext) = external_effects.clone() {
            driver
                .attach_external_effects(ext)
                .expect("attach external effects");
        }

        DriverFixture {
            session_id,
            driver,
            cells,
            external_effects,
            lease,
            effects,
            state,
            access,
            cancellation,
        }
    }

    async fn start_js_cell(
        drv: &DriverFixture,
        kind: BackendKind,
        code: &str,
        catalog: ToolCatalog,
    ) {
        let input = json!({
            "code": code,
            "yield_time_ms": 50
        });
        let at = UnixMillis(now() as i64);
        let effect = match kind {
            BackendKind::Model => {
                let step = maka_agent_facts::durable::StepId::new();
                let attempt = maka_agent_facts::durable::ModelAttemptId::new();
                let call_id = "exec-1".to_owned();
                let surface =
                    ContentBlob::json(&maka_agent_facts::composition::CompositionSurface {
                        system_prompt: None,
                        tools: Vec::new(),
                        sources: Vec::new(),
                    })
                    .expect("surface");
                let dummy = ContentBlob::json(&json!({})).expect("dummy");
                let request = maka_agent_facts::durable::RequestSpec {
                    schema_version: SCHEMA_VERSION,
                    step,
                    composition: maka_agent_facts::composition::RequestComposition {
                        surface: surface.reference().clone(),
                        dynamic_context: Vec::new(),
                        tool_catalog_digest: dummy.reference().digest.clone(),
                        provider_options: None,
                        max_output_tokens: None,
                    },
                    summary_repair_of: None,
                    compaction_recovery: None,
                    source_capture: dummy.reference().clone(),
                    source_digest: dummy.reference().digest.clone(),
                    effective_source_digest: dummy.reference().digest.clone(),
                    provenance: dummy.reference().clone(),
                    tool_contracts: None,
                    projection: None,
                    adjudications: Vec::new(),
                    steering: Vec::new(),
                    request: dummy.reference().clone(),
                    protocol: "maka.native-model-input".into(),
                    protocol_version: 2,
                    recovery_contract: dummy.reference().clone(),
                    request_contents: Vec::new(),
                    accounting: maka_agent_facts::accounting::ModelEvidence {
                        binding: ModelBinding {
                            connection_id: "c1".into(),
                            connection_slug: "cleanup-test".into(),
                            model: "fixture-default".into(),
                        },
                        model_id: "fixture-default".into(),
                        purpose: maka_agent_facts::context::ModelPurpose::Main,
                        quote: None,
                    },
                };
                let request_blob = ContentBlob::json(&request).expect("request blob");
                let changes = vec![
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::StepPrepared {
                            step,
                            request: request_blob.reference().clone(),
                            adjudications: Vec::new(),
                        },
                        at,
                    ),
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ModelAttemptPrepared { attempt, step },
                        at,
                    ),
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ModelAttemptAdmitted {
                            attempt,
                            upstream: json!({}),
                        },
                        at,
                    ),
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ModelObserved {
                            attempt,
                            index: 0,
                            part: maka_agent_facts::model::ModelPart::ToolCall {
                                call: maka_agent_facts::model::ModelToolCall {
                                    id: call_id.clone(),
                                    name: "exec".into(),
                                    input: maka_agent_facts::model::ToolInput::Json(input.clone()),
                                    provider_options: None,
                                    provider_executed: false,
                                },
                            },
                            continuation: None,
                        },
                        at,
                    ),
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ToolDecided {
                            tool: maka_agent_facts::durable::ToolKey {
                                attempt,
                                call: call_id.clone(),
                            },
                            decision: maka_agent_facts::durable::ToolDecision::Approved {
                                input: dummy.reference().clone(),
                                resources: Vec::new(),
                                approval: None,
                                display: maka_agent_facts::durable::ToolDisplay {
                                    title: None,
                                    presentation: None,
                                },
                                semantics: ToolSemantics::Parallel,
                            },
                        },
                        at,
                    ),
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ToolAdmitted {
                            tool: maka_agent_facts::durable::ToolKey {
                                attempt,
                                call: call_id.clone(),
                            },
                        },
                        at,
                    ),
                ];
                let head = maka_agent_state::Head::from(
                    &drv.state
                        .frontier(drv.access.execution().run_id)
                        .await
                        .expect("model head"),
                );
                drv.state
                    .append(
                        drv.access.claim(),
                        head,
                        changes,
                        vec![surface, dummy, request_blob],
                    )
                    .await
                    .expect("append model exec parent facts");
                let context = ToolCallContext {
                    execution: drv.access.execution().clone(),
                    operation_id: format!("{attempt}:{call_id}"),
                    call: ToolCallIdentity::provider(
                        maka_agent_facts::durable::AgentStepLink {
                            run: drv.access.execution().run_id,
                            step,
                            attempt,
                        },
                        call_id,
                    ),
                    custody: Some(drv.access.custody().clone()),
                };
                drv.cells
                    .prepare(
                        context,
                        "exec",
                        &input,
                        catalog,
                        drv.cancellation.clone(),
                        CancellationToken::new(),
                    )
                    .await
                    .expect("prepare model cell")
                    .0
            }
            BackendKind::Executor => {
                let task = maka_agent_facts::durable::ExternalTaskId::new();
                let operation = Uuid::new_v4();
                let key = maka_agent_facts::external_effects::ExternalEffectKey { task, operation };
                let task_blob = ContentBlob::json(&maka_agent_facts::executor::TaskDescriptor {
                    protocol: maka_agent_facts::executor::NATIVE_TASK_PROTOCOL.into(),
                    source: maka_agent_facts::executor::Binding {
                        executor_id: maka_agent_facts::executor::ExecutorId::try_from(
                            "external".to_owned(),
                        )
                        .expect("executor id"),
                        package_id: "test.agent".into(),
                        entry_id: "test.agent".into(),
                        activation: "cleanup-test".into(),
                    },
                    payload: json!({}),
                })
                .expect("task descriptor");
                let external_changes = vec![
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ExternalTaskPrepared {
                            task,
                            descriptor: task_blob.reference().clone(),
                            live_workspace: false,
                        },
                        at,
                    ),
                    maka_agent_state::Change::new(
                        maka_agent_facts::durable::Fact::ExternalTaskAdmitted { task },
                        at,
                    ),
                ];
                let head = maka_agent_state::Head::from(
                    &drv.state
                        .frontier(drv.access.execution().run_id)
                        .await
                        .expect("external head"),
                );
                drv.state
                    .append(drv.access.claim(), head, external_changes, vec![task_blob])
                    .await
                    .expect("append external task facts");
                let context = ToolCallContext {
                    execution: drv.access.execution().clone(),
                    operation_id: format!("external:{task}:{operation}"),
                    call: ToolCallIdentity {
                        origin: maka_agent_facts::tool_call::ToolOrigin::External {
                            task,
                            operation,
                            package_id: "test.agent".into(),
                            entry_id: "test.agent".into(),
                            activation: "cleanup-test".into(),
                        },
                        tool_call_id: operation.to_string(),
                    },
                    custody: Some(drv.access.custody().clone()),
                };
                let definition = ToolDefinition {
                    provider: None,
                    name: "exec".into(),
                    description: "Run JS cell".into(),
                    input_schema: json!({"type": "object"}),
                    freeform: None,
                    output_schema: None,
                };
                drv.external_effects
                    .as_ref()
                    .expect("external effects attached")
                    .prepare_descriptor(
                        &context,
                        key,
                        &catalog,
                        definition,
                        input.clone(),
                        &drv.cancellation,
                    )
                    .await
                    .expect("prepare external effect descriptor");
                let head = maka_agent_state::Head::from(
                    &drv.state
                        .frontier(drv.access.execution().run_id)
                        .await
                        .expect("external admitted head"),
                );
                drv.state
                    .append(
                        drv.access.claim(),
                        head,
                        vec![maka_agent_state::Change::new(
                            maka_agent_facts::durable::Fact::ExternalEffect {
                                event: maka_agent_facts::external_effects::ExternalEffectEvent::Admitted {
                                    key,
                                    approval: None,
                                },
                            },
                            at,
                        )],
                        vec![],
                    )
                    .await
                    .expect("admit external effect");
                drv.cells
                    .prepare_external(context, "exec", &input, catalog, drv.cancellation.clone())
                    .await
                    .expect("prepare external cell")
            }
        };
        let running = effect
            .begin(1, drv.cancellation.clone())
            .expect("begin cell exec");
        let (_custody, future) = running.execute();
        let _ = future.await.expect("cell started and yielded running");
        // Wait until VmBound is durably recorded so the V8 isolate is live.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let frontier = drv
                .state
                .frontier(drv.access.execution().run_id)
                .await
                .expect("frontier");
            if frontier
                .cells
                .values()
                .any(|cell| matches!(cell.status, CellStatus::Running) && cell.vm.is_some())
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "JS cell did not bind V8 VM in time; cells={:?}",
                frontier.cells
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn assert_retained_active_js_cell_closes_cleanly(kind: BackendKind) {
        let fixture = open_fixture().await;
        let catalog = ToolCatalog::new(vec![]).expect("empty catalog");
        let drv = build_driver(&fixture, kind, catalog.clone()).await;
        start_js_cell(
            &drv,
            kind,
            "await new Promise(resolve => setTimeout(resolve, 60000));",
            catalog,
        )
        .await;
        assert!(!drv.cells.coordinator.is_idle());

        let DriverFixture {
            session_id,
            driver,
            cells,
            lease,
            effects,
            state,
            ..
        } = drv;
        fixture
            .owner
            .retain_original_scope(
                session_id,
                lease,
                OriginalScope::Driver {
                    driver: Some(driver),
                    cells: None,
                    effects,
                    state,
                    pending: None,
                },
            )
            .await;

        tokio::time::timeout(Duration::from_secs(15), fixture.host.shutdown())
            .await
            .expect("host shutdown must converge promptly")
            .expect("host shutdown must confirm active JS cell cleanup cleanly");
        assert!(cells.coordinator.is_idle());
        assert!(fixture.owner.runs.state().await.retained_cleanup.is_empty());
    }

    async fn assert_stuck_nested_tool_never_blocks_close_and_recovers(kind: BackendKind) {
        let fixture = open_fixture().await;
        let entered = Arc::new(Notify::new());
        let (release_tx, release_rx) = oneshot::channel();
        let stuck = Arc::new(StuckTool {
            entered: entered.clone(),
            release: Mutex::new(Some(release_rx)),
        });
        let catalog = ToolCatalog::new(vec![ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: "StuckExternal".into(),
                description: "Stuck external nested tool".into(),
                input_schema: json!({"type": "object", "properties": {}}),
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(stuck),
        }])
        .expect("stuck catalog");

        let drv = build_driver(&fixture, kind, catalog.clone()).await;
        let entered_wait = entered.notified();
        start_js_cell(&drv, kind, "await tools.StuckExternal({});", catalog).await;
        tokio::time::timeout(Duration::from_secs(10), entered_wait)
            .await
            .expect("stuck nested tool must enter");

        let DriverFixture {
            session_id,
            driver,
            cells,
            lease,
            effects,
            state,
            ..
        } = drv;
        fixture
            .owner
            .retain_original_scope(
                session_id,
                lease,
                OriginalScope::Driver {
                    driver: Some(driver),
                    cells: None,
                    effects,
                    state,
                    pending: None,
                },
            )
            .await;

        // Close must NOT hang on the stuck external nested tool (driver_cleanup.rs:372-373).
        let close_result = tokio::time::timeout(Duration::from_secs(3), fixture.owner.close())
            .await
            .expect("Owner::close must not block on a stuck nested external tool");
        assert_eq!(
            close_result.as_ref().map_err(String::as_str),
            Err("agent_cleanup_unconfirmed")
        );
        assert!(!cells.coordinator.is_idle());
        assert!(cells.has_original_workers());

        let mut recovery = fixture
            .owner
            .cleanup_recovery()
            .expect("retained active scope must offer cleanup recovery");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut recovery)
                .await
                .is_err(),
            "cleanup recovery must wait while stuck nested tool is still active"
        );

        // Once the external nested tool finishes, RetainedScope must wake via signals and confirm.
        release_tx
            .send(Ok(ToolSuccess::from(ToolOutput::Text("late-ok".into()))))
            .expect("release stuck nested tool");
        tokio::time::timeout(Duration::from_secs(10), recovery)
            .await
            .expect("cleanup recovery must wake promptly after late tool completion")
            .expect("late completion must confirm cleanup");
        assert!(cells.coordinator.is_idle());
        assert!(!cells.has_original_workers());
        assert!(fixture.owner.runs.state().await.retained_cleanup.is_empty());

        fixture
            .host
            .shutdown()
            .await
            .expect("host shutdown after late recovery");
    }

    #[tokio::test]
    async fn model_driver_active_js_cell_retained_scope_closes_cleanly() {
        assert_retained_active_js_cell_closes_cleanly(BackendKind::Model).await;
    }

    #[tokio::test]
    async fn executor_driver_active_js_cell_retained_scope_closes_cleanly() {
        assert_retained_active_js_cell_closes_cleanly(BackendKind::Executor).await;
    }

    #[tokio::test]
    async fn model_driver_stuck_nested_cell_tool_does_not_block_close_and_recovers() {
        assert_stuck_nested_tool_never_blocks_close_and_recovers(BackendKind::Model).await;
    }

    #[tokio::test]
    async fn executor_driver_stuck_nested_cell_tool_does_not_block_close_and_recovers() {
        assert_stuck_nested_tool_never_blocks_close_and_recovers(BackendKind::Executor).await;
    }

    #[tokio::test]
    async fn driver_finish_drains_active_js_cell_cleanly_for_model_and_executor() {
        for kind in [BackendKind::Model, BackendKind::Executor] {
            let fixture = open_fixture().await;
            let catalog = ToolCatalog::new(vec![]).expect("empty catalog");
            let drv = build_driver(&fixture, kind, catalog.clone()).await;
            start_js_cell(
                &drv,
                kind,
                "await new Promise(resolve => setTimeout(resolve, 60000));",
                catalog,
            )
            .await;
            assert!(!drv.cells.coordinator.is_idle());
            tokio::time::timeout(Duration::from_secs(10), drv.driver.finish())
                .await
                .expect("driver.finish must converge promptly")
                .expect(
                    "driver.finish must drain active JS cell cleanly without CleanupUnconfirmed",
                );
            assert!(drv.cells.coordinator.is_idle());
            drv.lease.finish();
            fixture.host.shutdown().await.expect("clean host shutdown");
        }
    }

    #[tokio::test]
    async fn driver_finish_does_not_block_on_stuck_shared_worker_when_code_mode_enabled() {
        for kind in [BackendKind::Model, BackendKind::Executor] {
            let fixture = open_fixture().await;
            let catalog = ToolCatalog::new(vec![]).expect("empty catalog");
            let drv = build_driver(&fixture, kind, catalog).await;
            let (release_tx, release_rx) = oneshot::channel::<()>();
            drv.driver.workers.spawn(async move {
                let _ = release_rx.await;
            });

            // CodeMode is enabled (cells is Some), yet driver.finish() must NOT wait on
            // the shared driver.workers tracker when a non-Cell worker is stuck.
            let finish = tokio::time::timeout(Duration::from_secs(2), drv.driver.finish())
                .await
                .expect("driver.finish must not block on stuck shared driver.workers");
            assert!(
                matches!(finish, Err(RunError::CleanupUnconfirmed)),
                "expected CleanupUnconfirmed while shared worker is stuck, got: {finish:?}"
            );

            // Releasing the shared worker lets finish() confirm cleanly.
            let _ = release_tx.send(());
            drv.driver.workers.close();
            drv.driver.workers.wait().await;
            tokio::time::timeout(Duration::from_secs(5), drv.driver.finish())
                .await
                .expect("driver.finish must converge after shared worker exits")
                .expect("driver.finish must confirm once shared worker exits");
            drv.lease.finish();
            fixture.host.shutdown().await.expect("clean host shutdown");
        }
    }

    #[tokio::test]
    async fn host_shutdown_bounded_on_truly_stuck_nested_cell_tool() {
        let fixture = open_fixture().await;
        let entered = Arc::new(Notify::new());
        let (release_tx, release_rx) = oneshot::channel();
        let stuck = Arc::new(StuckTool {
            entered: entered.clone(),
            release: Mutex::new(Some(release_rx)),
        });
        let catalog = ToolCatalog::new(vec![ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: "StuckExternal".into(),
                description: "Stuck external nested tool".into(),
                input_schema: json!({"type": "object", "properties": {}}),
                freeform: None,
                output_schema: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::Parallel,
            handler: ToolHandler::Prepared(stuck),
        }])
        .expect("stuck catalog");

        let drv = build_driver(&fixture, BackendKind::Executor, catalog.clone()).await;
        let entered_wait = entered.notified();
        start_js_cell(
            &drv,
            BackendKind::Executor,
            "await tools.StuckExternal({});",
            catalog,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(10), entered_wait)
            .await
            .expect("stuck nested tool must enter");

        let DriverFixture {
            session_id,
            driver,
            lease,
            effects,
            state,
            ..
        } = drv;
        fixture
            .owner
            .retain_original_scope(
                session_id,
                lease,
                OriginalScope::Driver {
                    driver: Some(driver),
                    cells: None,
                    effects,
                    state,
                    pending: None,
                },
            )
            .await;

        let shutdown = tokio::time::timeout(Duration::from_secs(3), fixture.host.shutdown())
            .await
            .expect("host.shutdown must bound shutdown recovery grace on truly stuck tool");
        let error = shutdown.expect_err("truly stuck nested tool must report unconfirmed cleanup");
        assert!(
            error.contains("agent_cleanup_unconfirmed"),
            "unexpected shutdown error: {error}"
        );

        let _ = release_tx.send(Ok(ToolSuccess::from(ToolOutput::Text("released".into()))));
    }
}
