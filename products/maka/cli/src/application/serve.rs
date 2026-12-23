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

//! Explicit persisted deployment served by the public Host owner.
use clap::Args;
use maka_host_runtime::{
    HostError,
    application::{
        NativeRegistry,
        host::{Configuration, Host, LifecycleMode, Options},
        transport::HostEndpoint,
    },
};
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Args)]
pub(crate) struct Serve {
    /// Existing State Root containing the committed Host deployment.
    #[arg(long)]
    root: PathBuf,
    #[arg(long)]
    deployment: uuid::Uuid,
    /// Public endpoint selections and their explicit method grants in JSON.
    #[arg(long, value_name = "FILE")]
    endpoints: PathBuf,
}
pub(super) fn native(
    catalog: Arc<maka_product_native::catalog::Catalog>,
    state: maka_agent_state::Store,
    helper: PathBuf,
    router: Option<Arc<dyn maka_host_runtime::application::RootRouter>>,
    rooms: Arc<maka_cli::room_protocol::GuestRooms>,
    model_shares: Option<Arc<maka_cli::model_share::ModelShareService>>,
) -> Result<NativeRegistry, HostError> {
    let mut native = NativeRegistry::default();
    if let Some(router) = router {
        native.set_root_router(router);
    }
    let share_router = model_shares
        .as_ref()
        .map(|s| s.clone() as Arc<dyn maka_host_runtime::application::RootRouter>);
    let share_network =
        model_shares.map(|s| s as Arc<dyn maka_settings_native::model_shares::ModelShareNetwork>);
    maka_product_native::provide_with_model_shares(
        &mut native,
        catalog,
        state,
        helper,
        maka_agent_native::Resources {
            rooms: Some(rooms),
            model_share_router: share_router,
            ..Default::default()
        },
        share_network,
    )?;
    Ok(native)
}
pub(super) async fn run(args: Serve) -> Result<(), HostError> {
    let owner = tokio::task::spawn_blocking(move || {
        maka_event_log::root::RootOwner::open(
            &args.root,
            &maka_event_log::root::RootNamespaces::for_current_account()?,
        )
    })
    .await??;
    let routing = crate::serve::BackgroundRouting::load(owner.canonical_path()).await;
    let router = Arc::new(crate::serve::root_routes::DirectoryRouter::default());
    let logs = maka_host_runtime::logs::Source::from_owner(&owner)?;
    eprintln!("Host diagnostics: {}", logs.path().display());
    crate::logging::capture(logs.open_capture()?)?;
    let endpoints: BTreeMap<String, HostEndpoint> = super::read_json(&args.endpoints)?;
    let store = Arc::new(
        maka_transport::open_store(Arc::new(owner), &maka_product_native::root_migrations())
            .await?,
    );
    let catalog = async {
        let configuration = maka_config::ConfigurationStore::for_root(store.owned_root()?).await?;
        Ok::<_, HostError>(maka_product_native::catalog::RuntimeCatalog::open(configuration).await?)
    }
    .await;
    let mut catalog = match catalog {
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
    model_shares.set_directory_router(router.clone());
    let opened = async {
        let data = store.data_writer()?;
        let state =
            maka_agent_state::Store::new(data.clone(), maka_agent_state::DriverDomain::new(data)?)?;
        Ok::<_, HostError>(
            Host::open_with_options(
                store.clone(),
                args.deployment,
                native(
                    catalog.catalog(),
                    state,
                    std::env::current_exe()?,
                    Some(router.clone()),
                    rooms.clone(),
                    Some(model_shares.clone()),
                )?,
                Some(maka_host_js::factory(Default::default())),
                Configuration::PublicHost {
                    endpoints,
                    product_methods: Default::default(),
                },
                Options {
                    lifecycle_mode: LifecycleMode::Service,
                    request_permission: Some(maka_computer_use::system_permission::request),
                    ..Default::default()
                },
            )
            .await?,
        )
    }
    .await;
    let host = match opened {
        Ok(host) => {
            rooms.set_host(&host);
            model_shares.set_host(&host);
            let mut product = super::ProductHost::admitted(host, store, catalog);
            product.rooms = Some(rooms);
            product.model_shares = Some(model_shares);
            product.direct_listener = Some(direct_listener);
            product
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
            return Err(error);
        }
    };
    serve(host, routing, router, logs).await
}
async fn serve(
    mut product: super::ProductHost,
    routing: crate::serve::BackgroundRouting,
    router: Arc<crate::serve::root_routes::DirectoryRouter>,
    logs: maka_host_runtime::logs::Source,
) -> Result<(), HostError> {
    let result = async {
    let host = &product.host;
    let endpoint = crate::endpoint::LocalEndpoint::bind()?;
    let cancellation = CancellationToken::new();
    let _signals = crate::signals::watch(cancellation.clone())?;
    let registration = host.publish_registration(&endpoint.path, None)?;
    println!(
        "{}",
        json!({"kind":"ready","rootId":host.root_id(),"hostEpoch":host.epoch(),"socketPath":endpoint.path})
    );
    let result = crate::serve::listen(endpoint, None, &product, cancellation, routing, router, Some(logs)).await;
    result.and(registration.remove().map_err(Into::into))
    }.await;
    let cleanup = product.shutdown().await;
    result.and(cleanup)
}
