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

mod mirror_sync;
pub(super) mod remote_access;
pub(super) mod root_routes;

use clap::Args;
use maka_event_log::root::{ROOT_MARKER, RootNamespaces, RootOwner};
use maka_host_runtime::{
    HostError,
    application::host::{LifecycleMode, Options, websocket::WebSocketListener},
};
use maka_remote_pairing::RelayEndpoint;
use maka_remote_transport::{Relay, host::HostPeerTransport};
use serde_json::json;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

#[derive(Args)]
pub(super) struct Serve {
    #[command(flatten)]
    root: super::args::OptionalRoot,
    #[arg(long)]
    websocket: Option<SocketAddr>,
    /// Self-hosted relay URL (repeatable). Relay modifiers require a single URL.
    #[arg(long)]
    relay: Vec<String>,
    #[arg(long, requires = "relay")]
    relay_quic_port: Option<u16>,
    #[arg(long, requires = "relay", conflicts_with = "relay_ca_der")]
    relay_cert_sha256: Option<String>,
    #[arg(long, requires = "relay")]
    relay_ca_der: Option<PathBuf>,
    #[arg(long, requires = "relay", conflicts_with = "relay_auth_token_env")]
    relay_auth_token: Option<String>,
    #[arg(long, requires = "relay")]
    relay_auth_token_env: Option<String>,
    /// Disable direct IP transports.
    #[arg(long, requires = "relay")]
    relay_only: bool,
}

pub(super) struct Remote {
    relays: Vec<Relay>,
    relay_only: bool,
    pairing_output: std::fs::File,
}

impl Serve {
    pub async fn run(self) -> Result<(), HostError> {
        #[cfg(windows)]
        crate::windows::own_process_tree()?;
        let remote = if self.relay.is_empty() {
            None
        } else {
            if self.relay.len() > 1
                && (self.relay_quic_port.is_some()
                    || self.relay_cert_sha256.is_some()
                    || self.relay_ca_der.is_some()
                    || self.relay_auth_token.is_some()
                    || self.relay_auth_token_env.is_some())
            {
                return Err(
                    "relay TLS, QUIC port and Bearer options require exactly one --relay".into(),
                );
            }
            let ca = match self.relay_ca_der {
                Some(path) => Some(remote_access::read_ca(path).await?),
                None => None,
            };
            let token = crate::relay::bearer(self.relay_auth_token, self.relay_auth_token_env)?;
            let public_routes: Vec<_> = self
                .relay
                .into_iter()
                .map(|url| RelayEndpoint {
                    url,
                    quic_port: self.relay_quic_port,
                    cert_sha256: self.relay_cert_sha256.clone(),
                })
                .collect();
            let relays = public_routes
                .iter()
                .map(|route| Relay::new(route, ca.clone(), token.clone()))
                .collect::<Result<_, _>>()?;
            Some(Remote {
                relays,
                relay_only: self.relay_only,
                pairing_output: crate::logging::operator_stderr()?,
            })
        };
        let root = self.root.resolve().await?;
        run(&root, self.websocket, None, remote).await
    }
}

pub(super) async fn run(
    path: &Path,
    websocket: Option<std::net::SocketAddr>,
    expected_root: Option<&str>,
    remote: Option<Remote>,
) -> Result<(), maka_host_runtime::HostError> {
    let startup_started = tokio::time::Instant::now();
    let cancellation = CancellationToken::new();
    let _signals = super::signals::watch(cancellation.clone())?;
    let root_open_started = tokio::time::Instant::now();
    let owner = open_owner(path, expected_root).await?;
    let root_open_elapsed = root_open_started.elapsed();
    let capture_stderr = expected_root.is_none();
    let (owner, log_source) = tokio::task::spawn_blocking(move || -> Result<_, HostError> {
        let logs = maka_host_runtime::logs::Source::from_owner(&owner)?;
        if capture_stderr {
            eprintln!("Host diagnostics: {}", logs.path().display());
            crate::logging::capture(logs.open_capture()?)?;
        }
        Ok((owner, logs))
    })
    .await??;
    run_owned_timed(
        owner,
        websocket,
        expected_root,
        remote,
        cancellation,
        startup_started,
        root_open_elapsed,
        Some(log_source),
    )
    .await
}

pub(crate) async fn open_existing_owner(path: &Path) -> Result<RootOwner, HostError> {
    let path = path.to_owned();
    let namespaces = tokio::task::spawn_blocking(RootNamespaces::for_current_account).await??;
    tokio::task::spawn_blocking(move || -> Result<RootOwner, HostError> {
        if !path.join(ROOT_MARKER).exists() {
            return Err(format!(
                "State Root is not initialized at {}; run `maka host setup` first",
                path.display()
            )
            .into());
        }
        Ok(RootOwner::open(&path, &namespaces)?)
    })
    .await?
}

pub(super) async fn open_owner(
    path: &Path,
    expected_root: Option<&str>,
) -> Result<RootOwner, HostError> {
    let namespaces = tokio::task::spawn_blocking(RootNamespaces::for_current_account).await??;
    let already_installed = expected_root.is_some();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let owner = loop {
        let path = path.to_owned();
        let namespaces = namespaces.clone();
        let attempt = tokio::task::spawn_blocking(move || {
            if already_installed || path.join(ROOT_MARKER).exists() {
                RootOwner::open(&path, &namespaces)
            } else {
                let _launch = crate::deployment::acquire_launch_lock(&path, &namespaces)?;
                if path.join(ROOT_MARKER).exists() {
                    RootOwner::open(&path, &namespaces)
                } else {
                    RootOwner::create(&path, &namespaces)
                }
            }
        })
        .await?;
        match attempt {
            Ok(owner) => break owner,
            Err(error)
                if already_installed
                    && error.kind() == std::io::ErrorKind::WouldBlock
                    && tokio::time::Instant::now() < deadline =>
            {
                // launchd can start the job while the registrar still owns the Root.
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(error) => return Err(error.into()),
        }
    };
    if expected_root.is_some_and(|expected| expected != owner.root_id()) {
        return Err("service State Root identity changed".into());
    }
    Ok(owner)
}

pub(super) async fn run_owned(
    owner: RootOwner,
    websocket: Option<SocketAddr>,
    expected_root: Option<&str>,
    remote: Option<Remote>,
    cancellation: CancellationToken,
) -> Result<(), HostError> {
    run_owned_timed(
        owner,
        websocket,
        expected_root,
        remote,
        cancellation,
        tokio::time::Instant::now(),
        std::time::Duration::ZERO,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_owned_timed(
    owner: RootOwner,
    websocket: Option<SocketAddr>,
    expected_root: Option<&str>,
    remote: Option<Remote>,
    cancellation: CancellationToken,
    startup_started: tokio::time::Instant,
    root_open_elapsed: std::time::Duration,
    log_source: Option<maka_host_runtime::logs::Source>,
) -> Result<(), HostError> {
    let background = BackgroundRouting::load(owner.canonical_path()).await;
    let deployment = crate::deployment::admit(&owner, crate::deployment::Mode::Supervised).await?;
    if expected_root.is_some() && deployment.is_none() {
        return Err("service State Root must have a supervised deployment".into());
    }
    let websocket = match deployment
        .as_ref()
        .map(|deployment| deployment.websocket)
        .or(websocket)
    {
        Some(address) => Some(WebSocketListener::bind(address, Vec::new()).await?),
        None => None,
    };
    let router = Arc::new(root_routes::DirectoryRouter::default());
    let host = crate::application::open_host(
        owner,
        Options {
            lifecycle_mode: LifecycleMode::Service,
            update: deployment
                .as_ref()
                .and_then(crate::deployment::remote_update::handler),
            generation: deployment
                .as_ref()
                .map(|deployment| deployment.generation()),
            ..Default::default()
        },
        None,
        Some(router.clone()),
    )
    .await?;
    serve_product(
        host,
        websocket,
        (background, remote),
        cancellation,
        router,
        startup_started,
        root_open_elapsed,
        log_source,
    )
    .await
}
pub(super) enum BackgroundRouting {
    None,
    Joined(Box<crate::server::Membership>),
    InvalidMembership(String),
}

impl BackgroundRouting {
    pub(super) async fn load(root: &Path) -> Self {
        match crate::server::Membership::load(root.to_owned()).await {
            Ok(None) => Self::None,
            Ok(Some(membership)) => Self::Joined(Box::new(membership)),
            Err(error) => {
                log::warn!("could not read Maka Server membership: {error}");
                Self::InvalidMembership(format!("could not read Maka Server membership: {error}"))
            }
        }
    }
}

struct ReadyRouting {
    directory: BackgroundRouting,
    relay: Option<(HostPeerTransport, remote_access::PublicRelay)>,
}

#[allow(clippy::too_many_arguments)]
async fn serve_product(
    mut product: crate::application::ProductHost,
    websocket: Option<WebSocketListener>,
    (directory, remote): (BackgroundRouting, Option<Remote>),
    cancellation: CancellationToken,
    router: Arc<root_routes::DirectoryRouter>,
    startup_started: tokio::time::Instant,
    root_open_elapsed: std::time::Duration,
    log_source: Option<maka_host_runtime::logs::Source>,
) -> Result<(), HostError> {
    let result = async {
        let host = &product.host;
        let endpoint = super::endpoint::LocalEndpoint::bind()?;
        let mut ready = json!({"kind":"ready","rootId":host.root_id(),"hostEpoch":host.epoch(),"socketPath":endpoint.path});
        let websocket_addr = websocket.as_ref().map(WebSocketListener::local_addr).transpose()?;
        if let Some(address) = websocket_addr {
            ready["websocketUrl"] = format!("ws://{address}/runtime-host").into();
        }
        let relay = match remote {
            Some(remote) => {
                host.set_cli_relay_override(remote.relay_only);
                let relay_only = remote.relay_only || host.remote_transport_config().await?.relay_only;
                let pairing_output = pairing_notices(remote.pairing_output)?;
                let transport = HostPeerTransport::bind(host, &remote.relays, relay_only).await.map_err(|_| "could not start relay transport; check relay configuration and local networking")?;
                let dialer = transport.dialer();
                let registered = tokio::select! {
                    () = cancellation.cancelled() => None,
                    result = tokio::time::timeout(std::time::Duration::from_secs(30), dialer.wait_for_relay()) => {
                        Some(result.unwrap_or_else(|_| Err("timed out waiting for a relay connection".into())))
                    },
                };
                let relays = match registered {
                    Some(Ok(relays)) => relays,
                    Some(Err(error)) => {
                        transport.close().await;
                        return Err(error);
                    }
                    None => {
                        transport.close().await;
                        return Ok(());
                    }
                };
                ready["peerId"] = host.device_identity().public_key().to_string().into();
                ready["relays"] = serde_json::to_value(relays)?;
                Some((transport, remote_access::PublicRelay {
                    relays: remote.relays,
                    relay_only,
                    force_relay_only: remote.relay_only,
                    output: Some(pairing_output),
                }))
            }
            None => {
                if matches!(directory, BackgroundRouting::Joined(_)) {
                    ready["peerId"] = host.device_identity().public_key().to_string().into();
                }
                None
            }
        };
        let publish_started = tokio::time::Instant::now();
        let registration = host.publish_registration(&endpoint.path, websocket_addr)?;
        product.log_startup(
            "serve",
            root_open_elapsed,
            publish_started.elapsed(),
            startup_started.elapsed(),
        );
        println!("{ready}");
        let result = listen_with_routing(
            endpoint,
            websocket,
            &product,
            cancellation,
            ReadyRouting { directory, relay },
            router,
            log_source,
        )
        .await;
        result.and(registration.remove().map_err(Into::into))
    }.await;
    let cleanup = product.shutdown().await;
    result.and(cleanup)
}

fn pairing_notices(
    mut output: std::fs::File,
) -> std::io::Result<std::sync::mpsc::SyncSender<String>> {
    use std::io::Write as _;
    // One pending notice behind the writer. A local pipe may never drain:
    // detach this thread instead of enlisting a Tokio worker shutdown must join.
    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(1);
    std::thread::Builder::new()
        .name("maka-peer-sas".into())
        .spawn(move || {
            for line in rx {
                if let Err(error) = output.write_all(line.as_bytes()) {
                    eprintln!("could not report peer SAS to the local operator: {error}");
                    break;
                }
            }
        })?;
    Ok(tx)
}

pub(super) async fn listen(
    endpoint: super::endpoint::LocalEndpoint,
    websocket: Option<WebSocketListener>,
    product: &crate::application::ProductHost,
    cancellation: CancellationToken,
    routing: BackgroundRouting,
    router: Arc<root_routes::DirectoryRouter>,
    log_source: Option<maka_host_runtime::logs::Source>,
) -> Result<(), HostError> {
    listen_with_routing(
        endpoint,
        websocket,
        product,
        cancellation,
        ReadyRouting {
            directory: routing,
            relay: None,
        },
        router,
        log_source,
    )
    .await
}

async fn listen_with_routing(
    endpoint: super::endpoint::LocalEndpoint,
    websocket: Option<WebSocketListener>,
    product: &crate::application::ProductHost,
    cancellation: CancellationToken,
    routing: ReadyRouting,
    router: Arc<root_routes::DirectoryRouter>,
    log_source: Option<maka_host_runtime::logs::Source>,
) -> Result<(), HostError> {
    let host = &product.host;
    let (sender, ingress) = HostPeerTransport::ingress();
    let control = host.remote_access_commands()?;
    let serving = host.serve_with_peers(
        endpoint.listener,
        websocket,
        Some(ingress),
        cancellation.clone(),
    );
    let managing = remote_access::supervise(
        product,
        &endpoint.path,
        sender,
        control,
        cancellation.clone(),
        routing,
        router,
    );
    let log_maintenance = tokio::spawn(maintain_host_logs(log_source, cancellation.clone()));
    tokio::pin!(serving, managing);
    let outcome = tokio::select! {
        result = &mut serving => {
            cancellation.cancel();
            result.map_err(HostError::from).and(managing.await)
        }
        result = &mut managing => {
            cancellation.cancel();
            result.and(serving.await.map_err(Into::into))
        }
    };
    let _ = log_maintenance.await;
    outcome
}

const LOG_ROTATION_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

async fn maintain_host_logs(
    source: Option<maka_host_runtime::logs::Source>,
    cancellation: CancellationToken,
) {
    let Some(source) = source else {
        return;
    };
    let mut interval = tokio::time::interval(LOG_ROTATION_CHECK_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await;
    let mut logged_error = false;
    loop {
        tokio::select! {
            _ = cancellation.cancelled() => return,
            _ = interval.tick() => {}
        }
        let probe = source.clone();
        match tokio::task::spawn_blocking(move || {
            probe.maintain_with_limit(maka_host_runtime::logs::MAX_CAPTURE_BYTES)
        })
        .await
        {
            Ok(Ok(_)) => {
                logged_error = false;
            }
            Ok(Err(error)) => {
                if !logged_error {
                    logged_error = true;
                    log::warn!("Host log maintenance failed: {error}");
                }
            }
            Err(_) => return,
        }
    }
}

pub(super) fn home_directory() -> Result<Option<std::path::PathBuf>, maka_host_runtime::HostError> {
    #[cfg(unix)]
    let instructions = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(std::path::PathBuf::from);
    #[cfg(windows)]
    let instructions = Some(maka_sandbox::account_home()?);
    Ok(instructions)
}
