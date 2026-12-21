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
//! A public Host opens the same persisted product source across process restarts.
mod decisions;
mod publication;
pub(super) mod update;
use super::{HostError, Input, launch, load_product};
use maka_event_log::{
    EventLog,
    applications::{LoadedDeployment, PreparedApplication, launch::Launch},
    root::RootOwner,
    root_store::RootStore,
};
use maka_host_runtime::application::host::{Host, Options};
pub(crate) use publication::{LivePublication, prepare_live_publication};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

use maka_host_runtime::application::host::Configuration as Selection;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preparation {
    expected_revision: u64,
    input: Input,
    packages: Vec<BTreeMap<String, String>>,
}

/// Bind an explicitly committed generic Host without reauthoring its source.
pub(crate) async fn select_committed_host(
    store: &RootStore,
    request: &maka_host_runtime::application::host::startup::Request,
) -> Result<(), HostError> {
    if let Some(record) = store.application_launch().await? {
        let _: Selection = serde_json::from_value(record.configuration)?;
        if record.deployment != request.deployment {
            return Err("saved public Host selects another application deployment".into());
        }
        // Existing publication/grants remain authoritative, even when this UI
        // selects a narrower subset. The peer handshake validates that subset.
        return Ok(());
    }
    let source = store
        .read_application_metadata(request.deployment)
        .await?
        .ok_or("commit the selected Host deployment before opening its UI")?;
    if !source.source.remote_exports.is_empty() {
        return Err("selected deployment is not a local Host source".into());
    }
    store
        .select_committed_application_launch(
            source.source.reference,
            serde_json::to_value(Selection::PublicHost {
                endpoints: request.endpoints.clone(),
                product_methods: Default::default(),
            })?,
        )
        .await?;
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OpenHostTimings {
    pub open_store: std::time::Duration,
    pub catalog: std::time::Duration,
    pub prepare: std::time::Duration,
    pub host_open: std::time::Duration,
}

/// Product resources retain their Root until public I/O has been cancelled
/// and joined, even when generic Host shutdown has already drained its store.
pub(crate) struct ProductHost {
    pub rooms: Option<Arc<maka_cli::room_protocol::GuestRooms>>,
    pub model_shares: Option<Arc<maka_cli::model_share::ModelShareService>>,
    pub direct_listener: Option<Arc<maka_cli::direct_listener::DirectAlpnListener>>,
    pub host: Arc<Host>,
    pub store: Arc<RootStore>,
    pub startup_timings: OpenHostTimings,
    catalog: maka_product_native::catalog::RuntimeCatalog,
    _configuration_owner: Option<Arc<RootOwner>>,
}
impl ProductHost {
    pub(crate) fn admitted(
        host: Arc<Host>,
        store: Arc<RootStore>,
        mut catalog: maka_product_native::catalog::RuntimeCatalog,
    ) -> Self {
        catalog.start(host.wait_for_drain());
        Self {
            host,
            store,
            rooms: None,
            model_shares: None,
            direct_listener: None,
            startup_timings: OpenHostTimings::default(),
            catalog,
            _configuration_owner: None,
        }
    }
    pub(crate) fn log_startup(
        &self,
        mode: &'static str,
        root_open: std::time::Duration,
        publish_registration: std::time::Duration,
        total: std::time::Duration,
    ) {
        self.host.log_startup(
            mode,
            root_open,
            self.startup_timings.open_store,
            self.startup_timings.catalog,
            self.startup_timings.prepare,
            self.startup_timings.host_open,
            publish_registration,
            total,
        );
    }
    pub(crate) async fn stop_execution(&mut self) -> Result<(), HostError> {
        if let Some(model_shares) = self.model_shares.take() {
            model_shares.shutdown().await;
        }
        if let Some(direct_listener) = self.direct_listener.take() {
            direct_listener.shutdown().await;
        }
        if let Err(error) = self.catalog.shutdown().await {
            // Still drain the Host, but do not publish transferable stop evidence
            // when a process owned by the wider product failed cleanup.
            let host = self.host.shutdown().await;
            host?;
            return Err(error.into());
        }
        self.host.stop_execution().await?;
        Ok(())
    }
    pub(crate) async fn shutdown(&mut self) -> Result<(), HostError> {
        if let Some(model_shares) = self.model_shares.take() {
            model_shares.shutdown().await;
        }
        if let Some(direct_listener) = self.direct_listener.take() {
            direct_listener.shutdown().await;
        }
        let catalog = self.catalog.shutdown().await.map_err(HostError::from);
        let host = self.host.shutdown().await.map_err(HostError::from);
        catalog.and(host)
    }

    pub(crate) fn provider_catalog(&self) -> Arc<maka_product_native::catalog::Catalog> {
        self.catalog.catalog()
    }
}

/// launchd starts Dock apps with a soft limit of 256 descriptors, which an idle
/// Host nearly fills; a store that then fails to open a file stops the Host.
#[cfg(unix)]
fn raise_open_file_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid rlimit for the duration of the call.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        eprintln!(
            "open file limit unchanged: {}",
            std::io::Error::last_os_error()
        );
        return;
    }
    let wanted = limit.rlim_max;
    #[cfg(target_os = "macos")]
    let wanted = {
        let mut maximum: libc::c_int = 0;
        let mut size = std::mem::size_of_val(&maximum);
        // SAFETY: the named sysctl writes one c_int into `maximum`; no new value is supplied.
        if unsafe {
            libc::sysctlbyname(
                c"kern.maxfilesperproc".as_ptr(),
                (&raw mut maximum).cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            eprintln!(
                "open file limit unchanged: cannot read kern.maxfilesperproc: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        wanted.min(maximum as libc::rlim_t)
    };
    if wanted <= limit.rlim_cur {
        return;
    }
    limit.rlim_cur = wanted;
    // SAFETY: `limit` is a valid rlimit; its hard limit is unchanged.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        eprintln!(
            "open file limit unchanged: cannot raise to {wanted}: {}",
            std::io::Error::last_os_error()
        );
    }
}

pub(crate) async fn open_host(
    owner: RootOwner,
    options: Options,
    catalog_transport: Option<Arc<dyn maka_agent_ports::model::Transport>>,
    router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
) -> Result<ProductHost, HostError> {
    #[cfg(unix)]
    raise_open_file_limit();
    let open_store_started = tokio::time::Instant::now();
    let store = Arc::new(
        maka_transport::open_store(Arc::new(owner), &maka_product_native::root_migrations())
            .await?,
    );
    let open_store_elapsed = open_store_started.elapsed();
    let catalog_fut = async {
        let started = tokio::time::Instant::now();
        let opened = async {
            let configuration =
                maka_config::ConfigurationStore::for_root(store.owned_root()?).await?;
            let catalog = match catalog_transport {
                Some(transport) => {
                    maka_product_native::catalog::RuntimeCatalog::with_transport(
                        configuration,
                        transport,
                    )
                    .await?
                }
                None => maka_product_native::catalog::RuntimeCatalog::open(configuration).await?,
            };
            Ok::<_, HostError>(catalog)
        }
        .await;
        (opened, started.elapsed())
    };
    let prepare_fut = async {
        let started = tokio::time::Instant::now();
        let prepared = prepare(&store).await;
        (prepared, started.elapsed())
    };
    let ((catalog_res, catalog_elapsed), (prepare_res, prepare_elapsed)) =
        tokio::join!(catalog_fut, prepare_fut);
    let mut catalog = match catalog_res {
        Ok(catalog) => catalog,
        Err(error) => {
            store.drain().await;
            return Err(error);
        }
    };
    let direct_listener = maka_cli::direct_listener::DirectAlpnListener::new();
    let rooms = Arc::new(maka_cli::room_protocol::GuestRooms::new(
        store.data_writer()?,
        store.owned_root()?.canonical_path().into(),
    ));
    rooms.set_direct_listener(&direct_listener);
    let share_config =
        Arc::new(maka_config::ConfigurationStore::for_root(store.owned_root()?).await?);
    let model_shares = maka_cli::model_share::ModelShareService::new(
        share_config,
        store.owned_root()?.canonical_path().into(),
        rooms.grants(),
    );
    model_shares.set_direct_listener(&direct_listener);
    if let Some(ref directory_router) = router {
        model_shares.set_directory_router(directory_router.clone());
    }
    let host_open_started = tokio::time::Instant::now();
    let result = async {
        let (loaded, selection) = prepare_res?;
        let data = store.data_writer()?;
        let state =
            maka_agent_state::Store::new(data.clone(), maka_agent_state::DriverDomain::new(data)?)?;
        Ok::<_, HostError>(
            Host::open_loaded_with_options(
                store.clone(),
                loaded,
                crate::application::serve::native(
                    catalog.catalog(),
                    state,
                    std::env::current_exe()?,
                    router,
                    rooms.clone(),
                    Some(model_shares.clone()),
                )?,
                Some(maka_host_js::factory(Default::default())),
                selection,
                Options {
                    request_permission: Some(maka_computer_use::system_permission::request),
                    ..options
                },
            )
            .await?,
        )
    }
    .await;
    let host_open_elapsed = host_open_started.elapsed();
    match result {
        Ok(host) => {
            rooms.set_host(&host);
            model_shares.set_host(&host);
            let mut product = ProductHost::admitted(host, store, catalog);
            product.rooms = Some(rooms);
            product.model_shares = Some(model_shares);
            product.direct_listener = Some(direct_listener);
            product.startup_timings = OpenHostTimings {
                open_store: open_store_elapsed,
                catalog: catalog_elapsed,
                prepare: prepare_elapsed,
                host_open: host_open_elapsed,
            };
            Ok(product)
        }
        Err(error) => {
            model_shares.shutdown().await;
            direct_listener.shutdown().await;
            drop(model_shares);
            drop(direct_listener);
            drop(rooms);
            let cleanup = catalog.shutdown().await;
            store.drain().await;
            cleanup.map_err(HostError::from)?;
            Err(error)
        }
    }
}
/// Open an already prepared product source under an explicit execution grant.
/// Unlike normal interactive startup this never updates or reauthors its scope.
pub(crate) async fn open_activation_host(
    store: Arc<RootStore>,
    loaded: LoadedDeployment,
    selection: Selection,
    configuration_owner: Arc<RootOwner>,
    mut resources: maka_agent_native::Resources,
) -> Result<ProductHost, maka_host_runtime::application::host::StartupFailure> {
    #[cfg(unix)]
    raise_open_file_limit();
    let mut catalog = None;
    let mut cleanup = Ok(());
    let result: Result<_, HostError> = async {
        let catalog_store = maka_config::ConfigurationStore::for_root(configuration_owner.clone())
            .await
            .inspect_err(|error| {
                if matches!(
                    error,
                    maka_config::ConfigError::Store(
                        maka_event_log::StoreError::StartupCleanupFailed { .. }
                    )
                ) {
                    cleanup = Err(error.to_string());
                }
            })?;
        catalog = Some(
            maka_product_native::catalog::RuntimeCatalog::open(catalog_store)
                .await
                .map_err(|failure| {
                    cleanup = failure.cleanup;
                    HostError::from(failure.cause)
                })?,
        );
        resources.configuration_root = Some(configuration_owner.clone());
        let data = store.data_writer()?;
        let state =
            maka_agent_state::Store::new(data.clone(), maka_agent_state::DriverDomain::new(data)?)?;
        let mut native = maka_host_runtime::application::NativeRegistry::default();
        maka_product_native::provide_with_resources(
            &mut native,
            catalog.as_ref().expect("catalog opened").catalog(),
            state,
            std::env::current_exe()?,
            resources,
        )?;
        Host::open_loaded_with_cleanup(
            store.clone(),
            loaded,
            native,
            Some(maka_host_js::factory(Default::default())),
            selection,
            Options::default(),
        )
        .await
        .map_err(|failure| {
            cleanup = failure.cleanup;
            HostError::from(failure.cause)
        })
    }
    .await;
    match result {
        Ok(host) => {
            let mut product =
                ProductHost::admitted(host, store, catalog.take().expect("catalog opened"));
            product._configuration_owner = Some(configuration_owner);
            Ok(product)
        }
        Err(error) => {
            if let Some(mut catalog) = catalog
                && let Err(error) = catalog.shutdown().await
            {
                cleanup = Err(error);
            }
            Err(maka_host_runtime::application::host::StartupFailure {
                cause: error.to_string(),
                cleanup,
            })
        }
    }
}

async fn prepare(store: &RootStore) -> Result<(LoadedDeployment, Selection), HostError> {
    // A fresh Host is already authored from the current bundle.
    let Some(record) = store.application_launch().await? else {
        return initialize(store).await;
    };
    // Recover a frozen operation before considering the executing bundle. The
    // updater uses prepare_saved too, so applying a replacement cannot recurse.
    let (loaded, _) = resume(store, record).await?;
    let root = store.owned_root()?.canonical_path().to_owned();
    let outcome = update::synchronize_loaded_deployment(store, true, Some(&loaded))
        .await
        .map_err(|error| {
        HostError::from(format!(
            "Automatic bundled application update failed: {error}. Resolve the reported error and retry starting the Host; application update-defaults --root {} previews the update.",
            root.display()
        ))
    })?;
    let loaded = if outcome.applied {
        store
            .load_application(loaded.source().reference.deployment)
            .await?
            .ok_or("public Host source missing")?
    } else {
        loaded
    };
    let selection = publication::synchronize(store, &loaded).await?;
    Ok((loaded, selection))
}

// Explicit update recovery must finish only its frozen target, without starting
// another update from a potentially newer bundle.
pub(crate) async fn prepare_saved(
    store: &RootStore,
) -> Result<(LoadedDeployment, Selection), HostError> {
    match store.application_launch().await? {
        Some(record) => resume(store, record).await,
        None => initialize(store).await,
    }
}

async fn resume(
    store: &RootStore,
    record: Launch,
) -> Result<(LoadedDeployment, Selection), HostError> {
    // A terminal launcher cannot accidentally reinterpret this Root as its Host.
    let mut selection: Selection = serde_json::from_value(record.configuration.clone())?;
    if let Some(pending) = record.pending {
        let preparation: Preparation = serde_json::from_slice(&pending)?;
        let packages = launch::decode_packages(preparation.packages)?;
        let frozen = PreparedApplication::new(preparation.input.clone(), vec![], packages.clone())?;
        if preparation.expected_revision == 0 {
            if let Some(current) = store.load_application(record.deployment).await? {
                publication::refresh_from_plan(&mut selection, current.plan())?;
            } else {
                publication::refresh_from_plan(&mut selection, frozen.plan())?;
            }
            launch::ensure(store, record.deployment, &preparation.input, &[], &packages).await?;
        } else {
            let mut reference = store
                .read_application_metadata(record.deployment)
                .await?
                .ok_or("public Host source missing")?
                .source
                .reference;
            reference.revision = preparation.expected_revision;
            let previous = store
                .load_application_at(&reference)
                .await?
                .ok_or("prepared Host update source missing")?;
            let next = launch_update(&previous, &frozen, &record.configuration)?.0;
            launch::ensure_replacement(store, &reference, &selection, frozen).await?;
            selection = next;
        }
        store
            .complete_application_launch(record.deployment, serde_json::to_value(&selection)?)
            .await?;
    }
    let loaded = store
        .load_application(record.deployment)
        .await?
        .ok_or("public Host source missing")?;
    Ok((loaded, selection))
}
async fn initialize(store: &RootStore) -> Result<(LoadedDeployment, Selection), HostError> {
    let (packages, source) = tokio::task::spawn_blocking(load_product).await??;
    let release = super::bundle_fingerprint()?;
    let home = crate::serve::home_directory()?;
    let (sources, baseline) = super::baseline::generate(
        super::baseline::Environment {
            workspace: home.clone().unwrap_or_else(|| {
                store
                    .owned_root()
                    .map(|r| r.canonical_path().into())
                    .unwrap_or_default()
            }),
            home,
            helper: super::baseline::helper()?,
            locale: "auto".into(),
        },
        Uuid::new_v4(),
        BTreeMap::new(),
        &packages,
        &source,
        &release,
    )
    .await?;
    let prepared = PreparedApplication::new(
        sources.host.clone(),
        vec![],
        packages.into_values().chain([baseline]).collect(),
    )?;
    let deployment = sources.deployment;
    let selection = initial_selection(sources.endpoints, prepared.plan())?;
    let loaded = store
        .initialize_application_launch(deployment, prepared, serde_json::to_value(&selection)?)
        .await?;
    Ok((loaded, selection))
}

pub(super) fn initial_selection(
    endpoints: BTreeMap<String, maka_host_runtime::application::transport::HostEndpoint>,
    plan: &maka_plugin_core::plan::Plan,
) -> Result<Selection, HostError> {
    // These product endpoints publish every method of their selected service.
    // Explicit generic Host selections leave this ownership set empty.
    let product_methods = publication::PRODUCT_METHOD_ENDPOINTS
        .iter()
        .copied()
        .filter(|name| endpoints.contains_key(*name))
        .map(str::to_owned)
        .collect();
    let selection = Selection::PublicHost {
        endpoints,
        product_methods,
    };
    let changes = launch_changes(plan, &serde_json::to_value(&selection)?)?;
    if !changes.is_empty() {
        return Err(format!(
            "bundled product publication diverges from service contracts: {}",
            changes.join("; ")
        )
        .into());
    }
    Ok(selection)
}

pub(super) fn launch_changes(
    plan: &maka_plugin_core::plan::Plan,
    configuration: &Value,
) -> Result<Vec<String>, HostError> {
    let mut selection = serde_json::from_value(configuration.clone())?;
    publication::refresh_from_plan(&mut selection, plan)
}

fn launch_update(
    previous: &LoadedDeployment,
    target: &PreparedApplication,
    configuration: &Value,
) -> Result<(Selection, Vec<String>), HostError> {
    let mut selection = serde_json::from_value(configuration.clone())?;
    let mut changes = decisions::publication(&mut selection, previous.plan(), target.plan())?;
    changes.extend(publication::rebase(&mut selection, previous, target)?);
    changes.extend(publication::refresh_from_plan(
        &mut selection,
        target.plan(),
    )?);
    Ok((selection, changes))
}

fn launch_update_unchanged(
    loaded: &LoadedDeployment,
    configuration: &Value,
) -> Result<(Selection, Vec<String>), HostError> {
    let mut selection = serde_json::from_value(configuration.clone())?;
    let mut changes = decisions::publication(&mut selection, loaded.plan(), loaded.plan())?;
    changes.extend(publication::refresh_from_plan(
        &mut selection,
        loaded.plan(),
    )?);
    Ok((selection, changes))
}

pub(super) async fn preview_update(store: &EventLog) -> Result<super::update::Outcome, HostError> {
    update::preview(store).await
}

pub(super) async fn apply_update(store: &RootStore) -> Result<super::update::Outcome, HostError> {
    update::synchronize(store, true).await
}
