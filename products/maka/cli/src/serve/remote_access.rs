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

#[path = "config_sync.rs"]
mod config_sync;
#[path = "web_gateway.rs"]
mod web_gateway;

use super::{BackgroundRouting, ReadyRouting, root_routes::DirectoryRouter};
use crate::server::{Membership, enroll};
use maka_host_runtime::{
    HostError,
    application::host::{
        AuthenticatedPeerStream, Host,
        remote_access::{RemoteAccessCommand, RemoteTransport},
    },
};
use maka_remote_transport::{Relay, host::HostPeerTransport};
use std::{
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

enum ActiveRouting {
    Saved(Option<Running>),
    Managed(Option<Running>),
    Override(Running),
}

impl ActiveRouting {
    async fn stop(self) -> Result<(), HostError> {
        match self {
            Self::Saved(Some(running)) | Self::Managed(Some(running)) | Self::Override(running) => {
                running.stop().await
            }
            Self::Saved(None) | Self::Managed(None) => Ok(()),
        }
    }
}

pub(super) async fn supervise(
    product: &crate::application::ProductHost,
    socket: &Path,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    mut commands: mpsc::Receiver<RemoteAccessCommand>,
    stop: CancellationToken,
    routing: ReadyRouting,
    router: Arc<DirectoryRouter>,
) -> Result<(), HostError> {
    let host = &product.host;
    let mut routing = match routing {
        ReadyRouting::Background(BackgroundRouting::Saved) => {
            ActiveRouting::Saved(start(host, &ingress, &stop).await)
        }
        ReadyRouting::Background(BackgroundRouting::Joined(membership)) => ActiveRouting::Managed(
            start_sync(product, socket, &ingress, &stop, membership, router.clone()),
        ),
        ReadyRouting::Background(BackgroundRouting::InvalidMembership) => {
            host.remote_access_error("could not read Maka Server membership".into());
            ActiveRouting::Managed(None)
        }
        ReadyRouting::Override(transport, pairing_output) => {
            let cancel = stop.child_token();
            let task = tokio::spawn({
                let ingress = ingress.clone();
                let cancel = cancel.clone();
                async move {
                    transport.serve(ingress, cancel, move |peer, sas| {
                        let event = serde_json::json!({"kind":"peerSas","peerId":peer.as_str(),"sas":sas});
                        // Local pairing notices cannot backpressure peer admission.
                        let _ = pairing_output.try_send(format!("{event}\n"));
                    }).await
                }
            });
            ActiveRouting::Override(Running { cancel, task })
        }
    };
    loop {
        let command = tokio::select! {
            biased;
            () = stop.cancelled() => break,
            () = ingress.closed() => break,
            result = async {
                match &mut routing {
                    ActiveRouting::Override(running) => (&mut running.task).await,
                    _ => std::future::pending().await,
                }
            } => {
                host.remote_access_reset(false, false);
                return result?;
            }
            command = commands.recv() => command.expect("Host owns the remote access command sender"),
        };
        match command {
            RemoteAccessCommand::Update { update, reply } => {
                let result = match &mut routing {
                    ActiveRouting::Saved(running) => {
                        let result = host.save_remote_access(update).await;
                        if result.is_ok() {
                            if let Some(previous) = running.take() {
                                previous.stop().await?;
                            }
                            *running = start(host, &ingress, &stop).await;
                        }
                        result
                    }
                    ActiveRouting::Managed(_) => {
                        Err("relay settings are managed by Maka Server enrollment".into())
                    }
                    ActiveRouting::Override(_) => {
                        Err("relay settings are controlled by the Host command line".into())
                    }
                };
                let _ = reply.send(result);
            }
            RemoteAccessCommand::Join { request, reply } => {
                if matches!(routing, ActiveRouting::Override(_)) {
                    let _ = reply.send(Err(
                        "relay settings are controlled by the Host command line; restart without --relay before joining Maka Server"
                            .into(),
                    ));
                    continue;
                }
                let membership =
                    match enroll(host.root_owner(), host.device_identity(), request).await {
                        Ok(membership) => membership,
                        Err(error) => {
                            let _ = reply.send(Err(error.to_string()));
                            continue;
                        }
                    };
                // Directory sync can persist refreshed routes. Retire that writer before
                // committing the replacement membership under the same Root lease.
                if let ActiveRouting::Managed(running) = &mut routing
                    && let Some(previous) = running.take()
                {
                    previous.stop().await?;
                }
                if let Err(error) = membership.persist(host.root_owner().clone()).await {
                    if let ActiveRouting::Managed(running) = &mut routing {
                        match Membership::load(host.root_owner().canonical_path().to_owned()).await
                        {
                            Ok(Some(previous)) => {
                                *running = start_sync(
                                    product,
                                    socket,
                                    &ingress,
                                    &stop,
                                    previous,
                                    router.clone(),
                                )
                            }
                            Ok(None) => host.remote_access_error(error.to_string()),
                            Err(load) => host.remote_access_error(load.to_string()),
                        }
                    }
                    let _ = reply.send(Err(error.to_string()));
                    continue;
                }
                routing.stop().await?;
                let result = membership
                    .disable_mirror_if_requested()
                    .await
                    .map(|()| membership.receipt());
                routing = ActiveRouting::Managed(start_sync(
                    product,
                    socket,
                    &ingress,
                    &stop,
                    membership,
                    router.clone(),
                ));
                let _ = reply.send(result.map_err(|error| error.to_string()));
            }
        }
    }
    drop(commands);
    let shutdown = routing.stop().await;
    host.remote_access_reset(false, false);
    shutdown
}

async fn start(
    host: &Arc<Host>,
    ingress: &mpsc::Sender<AuthenticatedPeerStream>,
    stop: &CancellationToken,
) -> Option<Running> {
    let config = match host.remote_transport_config().await {
        Ok(config) => config,
        Err(_) => {
            host.remote_access_error("could not read remote access configuration".into());
            return None;
        }
    };
    host.remote_access_reset(config.enabled, false);
    if !config.enabled {
        return None;
    }
    let cancel = stop.child_token();
    let task = tokio::spawn({
        let cancel = cancel.clone();
        let ingress = ingress.clone();
        let host = host.clone();
        async move {
            if let Err(error) = run(&host, config, ingress, cancel).await {
                host.remote_access_error(error.to_string());
            }
            Ok(())
        }
    });
    Some(Running { cancel, task })
}

struct Running {
    cancel: CancellationToken,
    task: JoinHandle<Result<(), HostError>>,
}

impl Running {
    async fn stop(self) -> Result<(), HostError> {
        self.cancel.cancel();
        self.task.await?
    }
}

async fn run(
    host: &Arc<Host>,
    config: RemoteTransport,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    cancel: CancellationToken,
) -> Result<(), HostError> {
    let bind = async {
        let mut relays = Vec::with_capacity(config.relays.len());
        for relay in config.relays {
            let ca = match relay.ca_der_path {
                Some(path) => Some(read_ca(path).await?),
                None => None,
            };
            relays.push(Relay::new(&relay.endpoint, ca, relay.auth_token).map_err(
                |_| "invalid relay configuration; check the URL, TLS trust and Bearer settings",
            )?);
        }
        HostPeerTransport::bind(host, &relays, config.relay_only)
            .await
            .map_err(|_| -> HostError {
                "could not start relay transport; check relay configuration and local networking"
                    .into()
            })
    };
    let transport = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        () = ingress.closed() => return Ok(()),
        result = bind => result?,
    };
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Ok(false),
        () = ingress.closed() => Ok(false),
        result = tokio::time::timeout(Duration::from_secs(30), transport.wait_for_relay()) => {
            match result {
                Ok(result) => result.map(|_| true),
                Err(_) => Err("timed out waiting for a relay connection".into()),
            }
        }
    };
    match result {
        Ok(true) => transport
            .serve(ingress, cancel, |_, _| {})
            .await
            .map_err(|_| "relay transport stopped unexpectedly".into()),
        result => {
            transport.close().await;
            result.map(|_| ())
        }
    }
}

fn start_sync(
    product: &crate::application::ProductHost,
    socket: &Path,
    ingress: &mpsc::Sender<AuthenticatedPeerStream>,
    stop: &CancellationToken,
    membership: Membership,
    router: Arc<DirectoryRouter>,
) -> Option<Running> {
    let host = &product.host;
    let setup = membership
        .verify_identity(
            host.root_id(),
            &host.device_identity().public_key().to_string(),
        )
        .and_then(|()| membership.client());
    match setup {
        Ok(client) => {
            host.remote_access_reset(true, true);
            let cancel = stop.child_token();
            let task = tokio::spawn({
                let host = host.clone();
                let store = product.store.clone();
                let provider_catalog = product.provider_catalog();
                let socket = socket.to_owned();
                let ingress = ingress.clone();
                let cancel = cancel.clone();
                async move {
                    let (web_enabled, web_status) = tokio::sync::watch::channel(false);
                    tokio::join!(
                        async {
                            sync_directory(
                                &host,
                                &client,
                                membership.clone(),
                                ingress.clone(),
                                web_enabled,
                                &cancel,
                                router,
                            )
                            .await;
                            cancel.cancel();
                        },
                        web_gateway::run(
                            &client,
                            &membership.host_token,
                            ingress.clone(),
                            web_status,
                            &cancel
                        ),
                        async {
                            if !membership.no_config_sync {
                                config_sync::run(
                                    &host,
                                    &store,
                                    &socket,
                                    &provider_catalog,
                                    &client,
                                    &membership.host_token,
                                    &cancel,
                                )
                                .await;
                            }
                        },
                        super::mirror_sync::run(
                            &host,
                            &store,
                            &socket,
                            &client,
                            &membership,
                            &cancel
                        ),
                    );
                    Ok(())
                }
            });
            Some(Running { cancel, task })
        }
        Err(error) => {
            host.remote_access_error(error.to_string());
            log::warn!("could not configure Maka Server membership: {error}");
            None
        }
    }
}

async fn sync_directory(
    host: &Arc<Host>,
    client: &maka_remote_transport::maka_server::MakaServerClient,
    mut membership: Membership,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    web_enabled: tokio::sync::watch::Sender<bool>,
    stop: &CancellationToken,
    router: Arc<DirectoryRouter>,
) {
    use maka_host_runtime::application::host::{PeerAccessSync, PeerId};
    use maka_remote_transport::maka_server::{ApiError, DirectoryUpdateKind, HeartbeatRequest};

    const HEARTBEAT: Duration = Duration::from_secs(5);
    const BACKOFF_LIMIT: Duration = Duration::from_secs(30);

    let mut request = HeartbeatRequest {
        relay_urls: membership.relay_urls.clone(),
        capabilities: vec!["native-peer".into()],
        since_revision: None,
    };
    let mut delay = HEARTBEAT;
    let mut transport: Option<Running> = None;
    loop {
        let update = tokio::select! {
            biased;
            () = stop.cancelled() => break,
            update = client.heartbeat(&membership.host_token, &request) => update,
        };
        let result = async {
            let update = update?;
            let revoked = update
                .revoked_peers
                .into_iter()
                .chain(update.revoked_hosts.into_iter().map(|host| host.peer_id))
                .map(|peer| PeerId::new(peer.into()))
                .collect::<Result<Vec<_>, _>>()?;
            if !revoked.is_empty() {
                router.remove_peers(&revoked);
                host.sync_peer_access(
                    PeerAccessSync::Delta,
                    Vec::new(),
                    Default::default(),
                    revoked,
                )
                .await?;
            }
            let web = update.web_gateway && client.supports_web_host_streams();
            let web_changed = *web_enabled.borrow() != web;
            let revision = if web_changed
                || request.since_revision != Some(update.directory_revision)
                || matches!(update.update_kind, DirectoryUpdateKind::Snapshot)
            {
                let directory = tokio::select! {
                    biased;
                    () = stop.cancelled() => return Err("directory sync stopped".into()),
                    result = client.directory(&membership.host_token) => result?,
                };
                let revision = directory.directory_revision;
                let revoked = directory
                    .revoked_peers
                    .into_iter()
                    .chain(
                        directory
                            .revoked_hosts
                            .iter()
                            .map(|host| host.peer_id.clone()),
                    )
                    .chain(
                        directory
                            .hosts
                            .iter()
                            .filter(|host| host.revoked_at_ms.is_some())
                            .map(|host| host.peer_id.clone()),
                    )
                    .map(|peer| PeerId::new(peer.into()))
                    .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
                let mut devices = directory
                    .devices
                    .into_iter()
                    .filter(|device| device.revoked_at_ms.is_none())
                    .map(|device| PeerId::new(device.peer_id.into()))
                    .collect::<Result<Vec<_>, _>>()?;
                if web {
                    devices.push(PeerId::new(
                        maka_remote_transport::maka_server::WEB_ADMIN_PEER.into(),
                    )?);
                }
                let hosts = router.replace_hosts(
                    host.root_id(),
                    directory.hosts,
                    &directory.revoked_hosts,
                    &revoked,
                )?;
                host.sync_peer_access(
                    PeerAccessSync::Snapshot,
                    devices,
                    hosts,
                    revoked.into_iter().collect(),
                )
                .await?;
                revision
            } else {
                update.directory_revision
            };
            if web_changed {
                web_enabled.send_replace(web);
            }

            let changed = membership
                .refresh_relays(
                    host.root_owner().clone(),
                    update.relay_urls,
                    update.relay_auth_token,
                )
                .await?;
            if changed {
                request.relay_urls.clone_from(&membership.relay_urls);
            }
            if (changed
                || transport
                    .as_ref()
                    .is_some_and(|running| running.task.is_finished()))
                && let Some(running) = transport.take()
            {
                running.stop().await?;
            }
            if transport.is_none() {
                transport = Some(start_joined(
                    host,
                    membership.relays()?,
                    ingress.clone(),
                    stop,
                    router.clone(),
                ));
            }
            Ok::<_, HostError>(revision)
        }
        .await;
        match result {
            Ok(revision) => {
                request.since_revision = Some(revision);
                delay = HEARTBEAT;
            }
            Err(error)
                if error
                    .downcast_ref::<ApiError>()
                    .is_some_and(|error| error.status == reqwest::StatusCode::UNAUTHORIZED) =>
            {
                router.clear_hosts();
                if let Err(error) = host
                    .sync_peer_access(
                        PeerAccessSync::Snapshot,
                        Vec::new(),
                        Default::default(),
                        Vec::new(),
                    )
                    .await
                {
                    log::warn!(
                        "could not clear grants after Maka Server rejected membership: {error}"
                    );
                }
                host.remote_access_error(error.to_string());
                break;
            }
            Err(error) => {
                // A running transport continues to admit the last synchronized grants.
                request.since_revision = None;
                log::warn!("Maka Server heartbeat or directory sync failed: {error}");
                delay = (delay * 2).min(BACKOFF_LIMIT);
            }
        }
        tokio::select! {
            () = stop.cancelled() => break,
            () = tokio::time::sleep(delay) => {}
        }
    }
    router.clear_hosts();
    tokio::join!(
        async {
            if let Some(running) = transport
                && let Err(error) = running.stop().await
            {
                log::warn!("Maka Server peer transport cleanup failed: {error}");
            }
        },
        async {
            if let Err(error) = client.host_offline(&membership.host_token).await {
                log::debug!("could not report Host offline to Maka Server: {error}");
            }
        },
    );
}

fn start_joined(
    host: &Arc<Host>,
    relays: Vec<Relay>,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    stop: &CancellationToken,
    router: Arc<DirectoryRouter>,
) -> Running {
    let cancel = stop.child_token();
    let task = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move {
            let transport = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                result = HostPeerTransport::bind(&host, &relays, false) => result,
            };
            let result = match transport {
                Ok(transport) => {
                    router.set_dialer(Some(transport.dialer()));
                    let result = transport
                        .require_existing_grant()
                        .serve(ingress, cancel, |_, _| {})
                        .await;
                    router.set_dialer(None);
                    result
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                host.remote_access_error("could not run the Maka Server peer transport".into());
                log::warn!("Maka Server peer transport stopped: {error}");
            }
            Ok(())
        }
    });
    Running { cancel, task }
}

pub(crate) async fn read_ca(path: PathBuf) -> Result<Vec<u8>, HostError> {
    tokio::task::spawn_blocking(move || read_ca_file(&path))
        .await
        .map_err(|_| "could not read relay CA certificate")?
        .map_err(Into::into)
}

const MAX_CA_BYTES: u64 = 64 * 1024;

fn read_ca_file(path: &Path) -> Result<Vec<u8>, &'static str> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let check = |metadata: std::fs::Metadata| {
        if !metadata.is_file() {
            Err("relay CA certificate must be a regular file")
        } else if metadata.len() > MAX_CA_BYTES {
            Err("relay CA certificate exceeds 64 KiB")
        } else {
            Ok(())
        }
    };
    const READ_ERROR: &str = "could not read relay CA certificate";
    check(path.metadata().map_err(|_| READ_ERROR)?)?;
    let file = options.open(path).map_err(|_| READ_ERROR)?;
    check(file.metadata().map_err(|_| READ_ERROR)?)?;
    let mut data = Vec::new();
    file.take(MAX_CA_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| READ_ERROR)?;
    if data.len() as u64 > MAX_CA_BYTES {
        return Err("relay CA certificate exceeds 64 KiB");
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_ca_read_accepts_regular_files_and_caps_the_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relay.der");
        std::fs::write(&path, vec![42; MAX_CA_BYTES as usize]).unwrap();
        assert_eq!(read_ca_file(&path).unwrap().len() as u64, MAX_CA_BYTES);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_CA_BYTES + 1)
            .unwrap();
        assert_eq!(
            read_ca_file(&path).unwrap_err(),
            "relay CA certificate exceeds 64 KiB"
        );
        assert_eq!(
            read_ca_file(dir.path()).unwrap_err(),
            "relay CA certificate must be a regular file"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn relay_ca_read_rejects_fifo_without_waiting_for_a_writer() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipe");
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is valid NUL-terminated storage inside the test directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let error = tokio::time::timeout(Duration::from_secs(2), read_ca(path))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "relay CA certificate must be a regular file"
        );
    }
}
