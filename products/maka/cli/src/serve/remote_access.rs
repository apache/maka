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

#[path = "builtin_server.rs"]
mod builtin_server;
#[path = "config_sync.rs"]
mod config_sync;
#[path = "web_gateway.rs"]
mod web_gateway;

use super::{BackgroundRouting, ReadyRouting, root_routes::DirectoryRouter};
use crate::server::{Membership, MembershipFile, enroll};
use maka_cli::room_protocol::GuestRooms;
use maka_host_runtime::{
    HostError,
    application::host::{
        AuthenticatedPeerStream, Host, PeerAccessSync,
        remote_access::{
            BuiltinServerBlockedReason, BuiltinServerConfig, BuiltinServerState,
            BuiltinServerStatus, CliOverrides, LeftServer, PathSource, RelayAuthUpdate,
            RemoteAccessCommand, RemoteAccessControl, RemoteAccessUpdate,
            RemoteAccessUpdateReceipt, RemoteRelayUpdate, RemoteTransport,
        },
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
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

enum Directory {
    None(Option<Running>),
    Joined(Option<Running>),
    Builtin(builtin_server::BuiltinRunning),
}

impl Directory {
    async fn stop(self) -> Result<(), HostError> {
        match self {
            Self::None(Some(running)) | Self::Joined(Some(running)) => running.stop().await,
            Self::Builtin(running) => running.stop().await,
            Self::None(None) | Self::Joined(None) => Ok(()),
        }
    }
}

#[derive(Default)]
pub(super) struct PublicRelay {
    pub(super) relays: Vec<Relay>,
    pub(super) relay_only: bool,
    pub(super) output: Option<std::sync::mpsc::SyncSender<String>>,
    pub(super) force_relay_only: bool,
}

#[derive(Clone)]
struct RoomListener {
    rooms: Arc<GuestRooms>,
    model_shares: Option<Arc<maka_cli::model_share::ModelShareService>>,
}

impl RoomListener {
    fn attach(
        &self,
        transport: HostPeerTransport,
        share_gate: Option<Arc<maka_cli::model_share::TransportExecutionGate>>,
    ) -> Result<HostPeerTransport, HostError> {
        let transport = maka_cli::room_protocol::ROOM_ALPNS.into_iter().try_fold(
            transport,
            |transport, alpn| {
                let rooms = self.rooms.clone();
                transport.with_alpn(alpn, move |connection| {
                    let rooms = rooms.clone();
                    async move { rooms.home()?.serve(connection).await }
                })
            },
        )?;
        match (&self.model_shares, share_gate) {
            (Some(shares), Some(gate)) => shares.attach_with_gate(transport, gate),
            (Some(shares), None) => shares.attach(transport),
            (None, _) => Ok(transport),
        }
    }

    fn set_local_relay_secrets(&self, relays: &[Relay]) {
        self.rooms.set_local_relay_secrets(relays);
    }

    fn set_server_relays(&self, relays: &[Relay]) {
        self.rooms.set_server_relays(relays);
    }

    fn set_server_room_relays(
        &self,
        mapping: Option<(String, Vec<maka_remote_pairing::RelayEndpoint>)>,
        authenticated: bool,
    ) {
        self.rooms.set_server_room_relays(mapping, authenticated);
    }

    fn builtin_external_room_relays(&self) -> Option<Vec<maka_remote_pairing::RelayEndpoint>> {
        self.rooms.builtin_external_room_relays()
    }

    fn map_server_room_relays(
        &self,
        routes: &[maka_remote_pairing::RelayEndpoint],
    ) -> Vec<maka_remote_pairing::RelayEndpoint> {
        self.rooms.map_server_room_relays(routes)
    }

    fn set_joined_server(
        &self,
        server: Option<(maka_remote_transport::maka_server::MakaServerClient, String)>,
    ) {
        self.rooms.set_joined_server(server);
    }

    async fn announce_relays_before_stop(
        &self,
        local_relays: Option<&[Relay]>,
        server_relays: Option<&[Relay]>,
        next_endpoints: Vec<maka_remote_pairing::RelayEndpoint>,
    ) {
        self.rooms
            .announce_relays_before_stop(local_relays, server_relays, next_endpoints)
            .await;
    }

    async fn network_change(&self) {
        if let Some(shares) = &self.model_shares {
            shares.network_change().await;
        }
    }
}

fn desired_server_relay_only(
    effective: &PublicRelay,
    server_relays: &[maka_remote_pairing::RelayEndpoint],
) -> bool {
    effective.force_relay_only
        || (effective.relay_only
            && effective
                .relays
                .iter()
                .any(|r| server_relays.iter().any(|d| r.matches_url(d))))
}

fn combine_room_relay_endpoints(
    server_relays: &[maka_remote_pairing::RelayEndpoint],
    manual_relays: &[Relay],
) -> Vec<maka_remote_pairing::RelayEndpoint> {
    let mut endpoints = server_relays.to_vec();
    for relay in manual_relays {
        let endpoint = relay.endpoint();
        if !endpoints.iter().any(|existing| relay.matches_url(existing)) {
            endpoints.push(endpoint.clone());
        }
    }
    endpoints
}

struct Public {
    rooms: RoomListener,
    config: watch::Sender<Arc<PublicRelay>>,
    initial: Option<HostPeerTransport>,
}

impl Public {
    fn current(&self) -> Arc<PublicRelay> {
        self.config.borrow().clone()
    }
    async fn load(
        host: &Host,
        rooms: RoomListener,
        relay: Option<(HostPeerTransport, PublicRelay)>,
    ) -> Self {
        let (initial, config) = match relay {
            Some((transport, config)) => (Some(transport), config),
            None => (None, Self::saved(host).await),
        };
        Self {
            rooms,
            config: watch::channel(Arc::new(config)).0,
            initial,
        }
    }

    async fn saved(host: &Host) -> PublicRelay {
        match read_public_relay(host).await {
            Ok(config) => {
                if config.relays.is_empty() {
                    host.stop_remote_path(PathSource::ManualPublic);
                }
                config
            }
            Err(error) => {
                host.remote_path_error(PathSource::ManualPublic, error.to_string());
                PublicRelay::default()
            }
        }
    }
}

pub(crate) async fn require_builtin_disabled(root: &Path) -> Result<(), HostError> {
    if builtin_server::load_config(root).await?.enabled {
        return Err(
            "disable the built-in Maka Server before joining an external Maka Server".into(),
        );
    }
    Ok(())
}

pub(crate) async fn require_builtin_disabled_for_leave(root: &Path) -> Result<(), HostError> {
    if builtin_server::load_config(root).await?.enabled {
        return Err(
            "built-in Maka Server is enabled; turn it off instead of leaving an external server"
                .into(),
        );
    }
    Ok(())
}

pub(crate) async fn clear_adopted_config(
    owner: &Arc<maka_event_log::root::RootOwner>,
) -> Result<(), HostError> {
    config_sync::clear_adopted(owner).await
}

pub(super) async fn supervise(
    product: &crate::application::ProductHost,
    socket: &Path,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    control: RemoteAccessControl,
    stop: CancellationToken,
    routing: ReadyRouting,
    router: Arc<DirectoryRouter>,
) -> Result<(), HostError> {
    let host = &product.host;
    let loaded_builtin = builtin_server::load_config(host.root_owner().canonical_path()).await;
    let saved_builtin = loaded_builtin.as_ref().cloned().unwrap_or_default();
    let mut active_builtin_config = saved_builtin.clone();
    let guests = product.rooms.as_ref().ok_or("Missing Room runtime")?;
    guests.resume().await?;
    let rooms = RoomListener {
        rooms: guests.clone(),
        model_shares: product.model_shares.clone(),
    };
    let mut public = Public::load(host, rooms, routing.relay).await;
    let sync = async |membership, public: &mut Public| {
        start_sync(
            product,
            socket,
            &ingress,
            &stop,
            membership,
            router.clone(),
            public,
        )
        .await
    };
    let directory = match routing.directory {
        BackgroundRouting::Joined(membership) => match membership.verify_identity(
            host.root_id(),
            &host.device_identity().public_key().to_string(),
        ) {
            Ok(()) => BackgroundRouting::Joined(membership),
            Err(error) => BackgroundRouting::InvalidMembership(error.to_string()),
        },
        directory => directory,
    };
    let mut routing = match directory {
        BackgroundRouting::None => match loaded_builtin {
            Err(error) => {
                log::warn!("could not read built-in Maka Server configuration: {error}");
                let (next_routing, clear_err) =
                    start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                let msg = match clear_err {
                    Some(ce) => format!(
                        "could not read built-in server config ({error}); also failed to revoke server peer grants ({ce})"
                    ),
                    None => format!("could not read built-in server config: {error}"),
                };
                host.set_builtin_server_status(BuiltinServerStatus {
                    config: BuiltinServerConfig::default(),
                    state: BuiltinServerState::Error,
                    error: Some(msg),
                    ..Default::default()
                });
                next_routing
            }
            Ok(config) if config.enabled => {
                let launch_result: Result<builtin_server::StartedBuiltin, CommitLaunchError> =
                    match builtin_server::start(
                        host.root_owner(),
                        host.device_identity(),
                        config.clone(),
                        &stop,
                        &public.current().relays,
                    )
                    .await
                    {
                        Ok(started) => {
                            commit_builtin_launch(
                                host.root_owner().clone(),
                                started,
                                &config,
                                &config,
                                false,
                            )
                            .await
                        }
                        Err(error) => Err(CommitLaunchError {
                            error: error.to_string(),
                            identity_dirty: false,
                            config_disarmed: false,
                        }),
                    };
                match launch_result {
                    Ok(started) => {
                        host.set_builtin_server_status(started.status);
                        let sync = sync(started.membership, &mut public).await;
                        Directory::Builtin(started.handle.into_running(sync))
                    }
                    Err(launch_err) => {
                        log::warn!(
                            "could not start built-in Maka Server on launch: {}",
                            launch_err.error
                        );
                        let mut msg = launch_err.error;
                        let status_config = if launch_err.identity_dirty
                            && !launch_err.config_disarmed
                        {
                            let disabled_cfg = BuiltinServerConfig {
                                enabled: false,
                                ..config
                            };
                            if let Err(save_err) = builtin_server::save_config(
                                host.root_owner().clone(),
                                &disabled_cfg,
                            )
                            .await
                            {
                                msg = format!(
                                    "{msg}; also failed to persist disabled built-in server config ({save_err})"
                                );
                            }
                            disabled_cfg
                        } else if launch_err.config_disarmed {
                            BuiltinServerConfig {
                                enabled: false,
                                ..config
                            }
                        } else {
                            config
                        };
                        let (next_routing, clear_err) =
                            start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                        if let Some(ce) = clear_err {
                            msg = format!(
                                "{msg}; also failed to revoke server peer grants so manual relay stayed off ({ce})"
                            );
                        }
                        active_builtin_config = status_config.clone();
                        host.set_builtin_server_status(BuiltinServerStatus {
                            config: status_config,
                            state: BuiltinServerState::Error,
                            error: Some(msg),
                            ..Default::default()
                        });
                        next_routing
                    }
                }
            }
            Ok(config) => {
                let (next_routing, clear_err) =
                    start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                if let Some(ce) = clear_err {
                    host.set_builtin_server_status(BuiltinServerStatus {
                        config,
                        state: BuiltinServerState::Error,
                        error: Some(format!(
                            "failed to revoke stale server peer grants so manual relay stayed off: {ce}"
                        )),
                        ..Default::default()
                    });
                } else {
                    host.set_builtin_server_status(BuiltinServerStatus {
                        config,
                        state: BuiltinServerState::Stopped,
                        ..Default::default()
                    });
                }
                next_routing
            }
        },
        BackgroundRouting::Joined(membership) => {
            host.set_external_server_status(Some(membership.external_status()));
            host.set_builtin_server_status(BuiltinServerStatus {
                config: BuiltinServerConfig {
                    enabled: false,
                    ..saved_builtin
                },
                state: BuiltinServerState::Stopped,
                blocked_reason: Some(BuiltinServerBlockedReason::ExternalServer),
                ..Default::default()
            });
            Directory::Joined(sync(*membership, &mut public).await)
        }
        BackgroundRouting::InvalidMembership(error) => {
            host.remote_path_error(PathSource::ServerDefault, error);
            host.set_builtin_server_status(BuiltinServerStatus {
                config: saved_builtin,
                state: BuiltinServerState::Stopped,
                blocked_reason: Some(BuiltinServerBlockedReason::InvalidMembership),
                ..Default::default()
            });
            Directory::Joined(None)
        }
    };
    let mut commands = control.into_commands();
    loop {
        enum LoopEvent {
            Command(Box<RemoteAccessCommand>),
            BuiltinExited(Result<Result<(), HostError>, tokio::task::JoinError>),
        }
        let event = tokio::select! {
            biased;
            () = stop.cancelled() => break,
            () = ingress.closed() => break,
            event = async {
                match &mut routing {
                    Directory::Builtin(running) => {
                        LoopEvent::BuiltinExited(running.wait_server().await)
                    }
                    _ => std::future::pending().await,
                }
            } => event,
            command = commands.recv() => {
                LoopEvent::Command(Box::new(
                    command.expect("Host owns the remote access command sender"),
                ))
            }
        };
        let command = match event {
            LoopEvent::Command(command) => *command,
            LoopEvent::BuiltinExited(result) => {
                let prev = std::mem::replace(&mut routing, Directory::None(None));
                if let Directory::Builtin(running) = prev {
                    running.stop_sync_only().await;
                }
                let reason = match result {
                    Ok(Ok(())) => "Built-in Maka Server exited unexpectedly.".to_owned(),
                    Ok(Err(error)) => error.to_string(),
                    Err(join_err) => join_err.to_string(),
                };
                let (next_routing, clear_err) =
                    start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                let error_msg = match clear_err {
                    Some(ce) => format!(
                        "{reason}; also failed to revoke server peer grants so manual relay stayed off ({ce})"
                    ),
                    None => reason,
                };
                host.set_builtin_server_status(BuiltinServerStatus {
                    config: active_builtin_config.clone(),
                    state: BuiltinServerState::Error,
                    error: Some(error_msg),
                    ..Default::default()
                });
                routing = next_routing;
                continue;
            }
        };
        match command {
            RemoteAccessCommand::Update { .. }
            | RemoteAccessCommand::UpdateBuiltinServer { .. } => {
                type Reply = Box<dyn FnOnce(Result<BuiltinServerStatus, String>) + Send>;
                type PublicRollback = Option<(Arc<PublicRelay>, Option<RemoteTransport>)>;
                let resolved: (_, Reply, PublicRollback) = match command {
                    RemoteAccessCommand::UpdateBuiltinServer { config, reply } => (
                        config,
                        Box::new(move |result| {
                            let _ = reply.send(result);
                        }),
                        None,
                    ),
                    RemoteAccessCommand::Update { update, reply } => {
                        if matches!(routing, Directory::Builtin(_)) && update.enabled {
                            let reachable = host
                                .builtin_server_status()
                                .await
                                .map(|status| status.reachable_addresses)
                                .unwrap_or_default();
                            let detected =
                                builtin_server::detected_network_addresses(&active_builtin_config)
                                    .await;
                            if update.relays.iter().any(|relay| {
                                builtin_server::is_own_relay_with_addresses(
                                    &active_builtin_config,
                                    &reachable,
                                    &detected,
                                    &relay.endpoint.url,
                                )
                            }) {
                                let _ = reply.send(Err(
                                    "Public relay cannot point to the built-in Maka Server's own relay; remove it or disable Public Relay to use the built-in relay."
                                        .into(),
                                ));
                                continue;
                            }
                        }
                        let prev_transport = match host.remote_transport_config().await {
                            Ok(config) => Some(config),
                            Err(error) => {
                                let _ = reply.send(Err(error));
                                continue;
                            }
                        };
                        let prev_public = public.current();
                        let saved = match host.save_remote_access(update).await {
                            Ok(config) => config,
                            Err(error) => {
                                let _ = reply.send(Err(error));
                                continue;
                            }
                        };
                        let cli_overrides = prev_public.output.is_some().then_some(CliOverrides {
                            relays: true,
                            relay_only: prev_public.force_relay_only,
                        });
                        let applied_live = cli_overrides.is_none();
                        let receipt = RemoteAccessUpdateReceipt {
                            config: saved,
                            applied_live,
                            cli_overrides,
                        };
                        let next = if let Some(output) = &prev_public.output {
                            if prev_public.force_relay_only
                                || prev_public.relay_only == receipt.config.relay_only
                            {
                                let _ = reply.send(Ok(receipt));
                                continue;
                            }
                            PublicRelay {
                                relays: prev_public.relays.clone(),
                                relay_only: receipt.config.relay_only,
                                output: Some(output.clone()),
                                force_relay_only: false,
                            }
                        } else {
                            match read_public_relay(host).await {
                                Ok(config) => {
                                    if config.relays.is_empty() {
                                        host.stop_remote_path(PathSource::ManualPublic);
                                    }
                                    config
                                }
                                Err(error) => {
                                    let mut message = error.to_string();
                                    if let Some(prev_tr) = prev_transport
                                        && let Err(rb_err) = host
                                            .save_remote_access(remote_transport_to_update(prev_tr))
                                            .await
                                    {
                                        log::warn!(
                                            "failed to roll back remote access config after load error: {rb_err}"
                                        );
                                        message = format!(
                                            "{message}; also failed to restore previous public relay config: {rb_err}"
                                        );
                                    }
                                    let _ = reply.send(Err(message));
                                    continue;
                                }
                            }
                        };
                        if matches!(routing, Directory::Builtin(_)) {
                            public.config = watch::channel(Arc::new(next)).0;
                        } else {
                            public.config.send_replace(Arc::new(next));
                        }
                        match &mut routing {
                            Directory::None(running) => {
                                if let Some(previous) = running.take() {
                                    let next_relays = public.config.borrow().clone();
                                    let next_endpoints =
                                        combine_room_relay_endpoints(&[], &next_relays.relays);
                                    public
                                        .rooms
                                        .announce_relays_before_stop(
                                            Some(&next_relays.relays),
                                            None,
                                            next_endpoints,
                                        )
                                        .await;
                                    previous.stop().await?;
                                }
                                let (next, error) =
                                    start_unmanaged(host, &router, &ingress, &stop, &mut public)
                                        .await;
                                routing = next;
                                let _ = reply.send(error.map_or(Ok(receipt), Err));
                                continue;
                            }
                            Directory::Joined(Some(_)) => {
                                let applied_live =
                                    receipt.applied_live && public.config.receiver_count() > 0;
                                let _ = reply.send(Ok(RemoteAccessUpdateReceipt {
                                    applied_live,
                                    ..receipt
                                }));
                                continue;
                            }
                            Directory::Joined(None) => {
                                let _ = reply.send(Ok(RemoteAccessUpdateReceipt {
                                    applied_live: false,
                                    ..receipt
                                }));
                                continue;
                            }
                            Directory::Builtin(_) => (
                                active_builtin_config.clone(),
                                Box::new(move |result: Result<BuiltinServerStatus, String>| {
                                    let _ = reply.send(result.map(|_| receipt));
                                }) as Reply,
                                Some((prev_public, prev_transport)),
                            ),
                        }
                    }
                    _ => unreachable!(),
                };
                let (mut config, reply, prev_public_rollback) = resolved;
                if matches!(routing, Directory::Joined(_)) {
                    reply(Err(
                        "This computer is already joined to an external Maka Server.".into(),
                    ));
                    continue;
                }
                if config.relay_auth_token_clear {
                    config.relay_auth_token = None;
                } else if config
                    .relay_auth_token
                    .as_deref()
                    .is_none_or(|token| token.trim().is_empty())
                {
                    if builtin_server::uses_https_for_config(&config) {
                        config.relay_auth_token = active_builtin_config.relay_auth_token.clone();
                    } else {
                        config.relay_auth_token = None;
                    }
                }
                config.relay_auth_token_clear = false;

                if let Err(error) = builtin_server::validate_config(&mut config) {
                    reply(Err(error));
                    continue;
                }
                let prev_config = active_builtin_config.clone();
                let was_builtin = matches!(routing, Directory::Builtin(_));

                if was_builtin && config.enabled {
                    let next_public = public.current();
                    if !next_public.relays.is_empty() {
                        let next_endpoints = combine_room_relay_endpoints(&[], &next_public.relays);
                        public
                            .rooms
                            .announce_relays_before_stop(
                                Some(&next_public.relays),
                                None,
                                next_endpoints,
                            )
                            .await;
                    } else if let Some(fallback) = public.rooms.builtin_external_room_relays() {
                        public
                            .rooms
                            .announce_relays_before_stop(Some(&[]), None, fallback)
                            .await;
                    }
                }

                // Stop previous routing first so reusing the same port when changing settings succeeds.
                let previous = std::mem::replace(&mut routing, Directory::None(None));
                if let Err(error) = previous.stop().await {
                    log::warn!("error stopping previous remote access routing: {error}");
                }
                let mut tls_identity_dirty = false;
                let mut config_already_disarmed = false;
                let outcome: Result<BuiltinServerStatus, String> = if config.enabled {
                    match builtin_server::start(
                        host.root_owner(),
                        host.device_identity(),
                        config.clone(),
                        &stop,
                        &public.current().relays,
                    )
                    .await
                    {
                        Ok(started) => {
                            match commit_builtin_launch(
                                host.root_owner().clone(),
                                started,
                                &config,
                                &prev_config,
                                true,
                            )
                            .await
                            {
                                Ok(started) => {
                                    active_builtin_config = config.clone();
                                    let redacted = started.status.redacted();
                                    host.set_builtin_server_status(redacted.clone());
                                    let sync = sync(started.membership, &mut public).await;
                                    routing = Directory::Builtin(started.handle.into_running(sync));
                                    Ok(redacted)
                                }
                                Err(commit_err) => {
                                    tls_identity_dirty = commit_err.identity_dirty;
                                    config_already_disarmed = commit_err.config_disarmed;
                                    Err(commit_err.error)
                                }
                            }
                        }
                        Err(error) => Err(error.to_string()),
                    }
                } else if let Err(error) =
                    builtin_server::save_config(host.root_owner().clone(), &config).await
                {
                    Err(error.to_string())
                } else {
                    active_builtin_config = config.clone();
                    let (next_routing, clear_err) =
                        start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                    routing = next_routing;
                    if let Some(ce) = clear_err {
                        let msg = format!(
                            "Built-in server stopped, but failed to revoke server peer grants so manual relay stayed off: {ce}"
                        );
                        host.set_builtin_server_status(BuiltinServerStatus {
                            config,
                            state: BuiltinServerState::Error,
                            error: Some(msg.clone()),
                            ..Default::default()
                        });
                        reply(Err(msg));
                        continue;
                    }
                    let stopped = BuiltinServerStatus {
                        config,
                        state: BuiltinServerState::Stopped,
                        ..Default::default()
                    }
                    .redacted();
                    host.set_builtin_server_status(stopped.clone());
                    Ok(stopped)
                };

                match outcome {
                    Ok(status) => {
                        reply(Ok(status));
                    }
                    Err(err_msg) => {
                        // Restore previous built-in server through the same start-first 3-phase
                        // commit path: never re-arm enabled: true on disk until the restored server
                        // has bound and any rotated TLS identity has been committed safely.
                        // If the previous TLS identity could not be confirmed restored on disk, stay
                        // stopped instead of silently minting a third certificate.
                        let mut err_msg = err_msg;
                        if let Some((prev_pub, prev_tr)) = prev_public_rollback {
                            public.config = watch::channel(prev_pub).0;
                            if let Some(prev_tr) = prev_tr
                                && let Err(rb_err) = host
                                    .save_remote_access(remote_transport_to_update(prev_tr))
                                    .await
                            {
                                log::warn!(
                                    "failed to roll back remote access config after built-in update error: {rb_err}"
                                );
                                err_msg = format!(
                                    "{err_msg}; also failed to restore previous public relay config: {rb_err}"
                                );
                            }
                        }
                        if was_builtin && prev_config.enabled && !tls_identity_dirty {
                            match builtin_server::start(
                                host.root_owner(),
                                host.device_identity(),
                                prev_config.clone(),
                                &stop,
                                &public.current().relays,
                            )
                            .await
                            {
                                Ok(restored) => {
                                    match commit_builtin_launch(
                                        host.root_owner().clone(),
                                        restored,
                                        &prev_config,
                                        &prev_config,
                                        true,
                                    )
                                    .await
                                    {
                                        Ok(restored) => {
                                            active_builtin_config = prev_config.clone();
                                            host.set_builtin_server_status(restored.status);
                                            let sync = sync(restored.membership, &mut public).await;
                                            routing = Directory::Builtin(
                                                restored.handle.into_running(sync),
                                            );
                                            reply(Err(err_msg));
                                            continue;
                                        }
                                        Err(restore_err) => {
                                            config_already_disarmed = restore_err.config_disarmed;
                                            log::warn!(
                                                "failed to persist restored built-in server after update error: {}",
                                                restore_err.error
                                            );
                                        }
                                    }
                                }
                                Err(restore_err) => {
                                    log::warn!(
                                        "failed to restore previous built-in server after update error: {restore_err}"
                                    );
                                }
                            }
                        }
                        let disabled_cfg = BuiltinServerConfig {
                            enabled: false,
                            ..prev_config
                        };
                        let mut final_err = err_msg;
                        if !config_already_disarmed
                            && let Err(save_err) = builtin_server::save_config(
                                host.root_owner().clone(),
                                &disabled_cfg,
                            )
                            .await
                        {
                            final_err = format!(
                                "{final_err}; also failed to persist disabled built-in server config ({save_err})"
                            );
                        }
                        active_builtin_config = disabled_cfg.clone();
                        let (next_routing, clear_err) =
                            start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                        if let Some(ce) = clear_err {
                            final_err = format!(
                                "{final_err}; also failed to revoke server peer grants so manual relay stayed off ({ce})"
                            );
                        }
                        let failed = BuiltinServerStatus {
                            config: disabled_cfg,
                            state: BuiltinServerState::Error,
                            error: Some(final_err.clone()),
                            ..Default::default()
                        };
                        host.set_builtin_server_status(failed);
                        routing = next_routing;
                        reply(Err(final_err));
                    }
                }
            }
            RemoteAccessCommand::Join { request, reply } => {
                if matches!(routing, Directory::Builtin(_)) {
                    let _ = reply.send(Err(
                        "disable the built-in Maka Server before joining an external Maka Server"
                            .into(),
                    ));
                    continue;
                }
                let (membership, companion) =
                    match enroll(host.root_owner(), host.device_identity(), request).await {
                        Ok(enrolled) => enrolled,
                        Err(error) => {
                            let _ = reply.send(Err(error.to_string()));
                            continue;
                        }
                    };
                // Directory sync can persist refreshed routes. Retire that writer before
                // committing the replacement membership under the same Root lease.
                if let Directory::Joined(running) = &mut routing
                    && let Some(previous) = running.take()
                {
                    previous.stop().await?;
                }
                if let Err(error) = membership.persist(host.root_owner().clone()).await {
                    if let Directory::Joined(running) = &mut routing {
                        match Membership::load(host.root_owner().canonical_path().to_owned()).await
                        {
                            Ok(Some(previous)) => *running = sync(previous, &mut public).await,
                            Ok(None) => {
                                host.remote_path_error(PathSource::ServerDefault, error.to_string())
                            }
                            Err(load) => {
                                host.remote_path_error(PathSource::ServerDefault, load.to_string())
                            }
                        }
                    }
                    let _ = reply.send(Err(error.to_string()));
                    continue;
                }
                routing.stop().await?;
                let result = membership
                    .disable_mirror_if_requested(host.device_identity())
                    .await
                    .map(|()| membership.receipt_with_companion(companion));
                host.set_external_server_status(Some(membership.external_status()));
                active_builtin_config.enabled = false;
                host.set_builtin_server_status(BuiltinServerStatus {
                    config: active_builtin_config.clone(),
                    state: BuiltinServerState::Stopped,
                    blocked_reason: Some(BuiltinServerBlockedReason::ExternalServer),
                    ..Default::default()
                });
                routing = Directory::Joined(sync(membership, &mut public).await);
                let _ = reply.send(result.map_err(|error| error.to_string()));
            }
            RemoteAccessCommand::LeaveServer { reply } => {
                if matches!(routing, Directory::Builtin(_)) {
                    let _ = reply.send(Err(
                        "built-in Maka Server is running; turn it off instead of leaving an external server"
                            .into(),
                    ));
                    continue;
                }
                let root_path = host.root_owner().canonical_path().to_owned();
                let is_joined = matches!(routing, Directory::Joined(_));
                if !is_joined
                    && (active_builtin_config.enabled
                        || builtin_server::load_config(&root_path)
                            .await
                            .is_ok_and(|cfg| cfg.enabled))
                {
                    let _ = reply.send(Err(
                        "built-in Maka Server is enabled; turn it off instead of leaving an external server"
                            .into(),
                    ));
                    continue;
                }
                let file_state = Membership::inspect_file(root_path).await;
                let server_url = match (&file_state, is_joined) {
                    (Err(error), _) => {
                        let _ = reply.send(Err(error.to_string()));
                        continue;
                    }
                    (Ok(MembershipFile::Absent), false) => {
                        let _ = reply.send(Ok(LeftServer {
                            left: false,
                            server_url: None,
                        }));
                        continue;
                    }
                    (Ok(MembershipFile::Valid(membership)), _) => {
                        Some(membership.external_status().server_url)
                    }
                    (Ok(MembershipFile::Corrupt), _) | (Ok(MembershipFile::Absent), true) => {
                        host.external_server_status().map(|s| s.server_url)
                    }
                };
                let previous = std::mem::replace(&mut routing, Directory::None(None));
                if let Err(error) = previous.stop().await {
                    log::warn!("error stopping managed Maka Server routing on leave: {error}");
                }
                let leave = async {
                    config_sync::clear_adopted(host.root_owner()).await?;
                    Membership::remove(host.root_owner().clone()).await
                }
                .await;
                if let Err(error) = leave {
                    routing = Directory::Joined(
                        match Membership::load(host.root_owner().canonical_path().to_owned()).await
                        {
                            Ok(Some(existing)) => sync(existing, &mut public).await,
                            Ok(None) => None,
                            Err(load) => {
                                host.remote_path_error(PathSource::ServerDefault, load.to_string());
                                None
                            }
                        },
                    );
                    let _ = reply.send(Err(error.to_string()));
                    continue;
                }
                host.set_external_server_status(None);
                let (next_routing, clear_err) =
                    start_unmanaged(host, &router, &ingress, &stop, &mut public).await;
                routing = next_routing;
                if let Some(ce) = clear_err {
                    let msg = format!(
                        "Left Maka Server, but failed to revoke server peer grants so manual relay stayed off: {ce}"
                    );
                    host.set_builtin_server_status(BuiltinServerStatus {
                        config: active_builtin_config.clone(),
                        state: BuiltinServerState::Error,
                        error: Some(msg.clone()),
                        ..Default::default()
                    });
                    let _ = reply.send(Err(msg));
                    continue;
                }
                host.set_builtin_server_status(BuiltinServerStatus {
                    config: active_builtin_config.clone(),
                    state: BuiltinServerState::Stopped,
                    ..Default::default()
                });
                let _ = reply.send(Ok(LeftServer {
                    left: true,
                    server_url,
                }));
            }
            RemoteAccessCommand::BuiltinServerInvite { request, reply } => {
                let result = match &routing {
                    Directory::Builtin(running) => running
                        .create_invite(request)
                        .await
                        .map_err(|error| error.to_string()),
                    _ => Err("built-in Maka Server is not running".into()),
                };
                let _ = reply.send(result);
            }
        }
    }
    drop(commands);
    routing.stop().await
}

#[derive(Debug)]
struct CommitLaunchError {
    error: String,
    identity_dirty: bool,
    config_disarmed: bool,
}

/// Returns true if the target built-in server refers to (or might refer to) the same
/// underlying OS directory object as `previous_config` (`(st_dev, st_ino)` on Unix,
/// `(volume, file_index)` on Windows). Distinct canonical path strings that alias the same
/// directory (e.g. macOS `/System/Volumes/Data` firmlinks or bind mounts) still return true.
/// Conservatively returns true when directory identity cannot be confirmed.
async fn same_state_directory(
    owner: &maka_event_log::root::RootOwner,
    target_dir: &Path,
    previous_config: &BuiltinServerConfig,
) -> bool {
    let prev_path = match previous_config.state_dir.as_deref() {
        Some(custom) => PathBuf::from(custom),
        None => owner.canonical_path().join(builtin_server::STATE_SUBDIR),
    };
    let target_path = target_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        maka_event_log::root::same_directory(&prev_path, &target_path)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(true)
}

/// Unified crash-safe persistence for ALL built-in server launch paths
/// (cold start, interactive Apply, and rollback restore):
/// 1) When staged TLS is present, persist enabled: false BEFORE touching server-tls.json.
/// 2) Commit staged TLS. If this fails, config_disarmed is true and identity_dirty is set
///    only when `same_state_dir` is true and `CommitTlsError::identity_dirty` is true.
/// 3) Persist target_config (enabled: true). Because an atomic rename may have already replaced
///    maka-server-builtin.json before a directory sync error, any failure here returns
///    config_disarmed: false (and identity_dirty: same_state_dir when TLS was just rotated)
///    so failure cleanup unconditionally re-disarms disk or rolls back to an intact previous dir.
/// 4) Reset `shared-config.json` adoption state when switching to a different server/state_dir;
///    if that fails, identity_dirty is set only when `same_state_dir && had_staged_tls`.
struct LaunchCommitPlan<'a> {
    target_config: &'a BuiltinServerConfig,
    disarm_base: &'a BuiltinServerConfig,
    save_when_no_tls: bool,
    same_state_dir: bool,
}

async fn commit_builtin_launch_with<T, SaveFn, SaveFut, TlsFn, TlsFut, ResetFn, ResetFut>(
    staged_tls: &mut Option<T>,
    plan: LaunchCommitPlan<'_>,
    mut save_config: SaveFn,
    commit_tls: TlsFn,
    reset_adoption: ResetFn,
) -> Result<(), CommitLaunchError>
where
    SaveFn: FnMut(&BuiltinServerConfig) -> SaveFut,
    SaveFut: std::future::Future<Output = Result<(), HostError>>,
    TlsFn: FnOnce(T) -> TlsFut,
    TlsFut: std::future::Future<Output = Result<(), maka_remote_transport::server::CommitTlsError>>,
    ResetFn: FnOnce() -> ResetFut,
    ResetFut: std::future::Future<Output = Result<(), HostError>>,
{
    let had_staged_tls = staged_tls.is_some();
    if let Some(staged) = staged_tls.take() {
        let disarmed = BuiltinServerConfig {
            enabled: false,
            ..plan.disarm_base.clone()
        };
        if let Err(error) = save_config(&disarmed).await {
            return Err(CommitLaunchError {
                error: error.to_string(),
                identity_dirty: false,
                config_disarmed: false,
            });
        }
        if let Err(error) = commit_tls(staged).await {
            return Err(CommitLaunchError {
                error: error.to_string(),
                identity_dirty: plan.same_state_dir && error.identity_dirty,
                config_disarmed: true,
            });
        }
        if let Err(error) = save_config(plan.target_config).await {
            // Phase 3 attempted an enabled write whose rename may have succeeded before dir-sync
            // failed, so disk can NO LONGER be assumed disarmed.
            return Err(CommitLaunchError {
                error: error.to_string(),
                identity_dirty: plan.same_state_dir,
                config_disarmed: false,
            });
        }
    } else if plan.save_when_no_tls {
        save_config(plan.target_config)
            .await
            .map_err(|error| CommitLaunchError {
                error: error.to_string(),
                identity_dirty: false,
                config_disarmed: false,
            })?;
    }
    if let Err(error) = reset_adoption().await {
        return Err(CommitLaunchError {
            error: format!(
                "Built-in server committed but failed to reset shared configuration state for the selected data directory: {error}"
            ),
            identity_dirty: plan.same_state_dir && had_staged_tls,
            config_disarmed: false,
        });
    }
    Ok(())
}

async fn commit_builtin_launch(
    owner: Arc<maka_event_log::root::RootOwner>,
    mut started: builtin_server::StartedBuiltin,
    target_config: &BuiltinServerConfig,
    disarm_base: &BuiltinServerConfig,
    save_when_no_tls: bool,
) -> Result<builtin_server::StartedBuiltin, CommitLaunchError> {
    let same_state_dir =
        same_state_directory(&owner, &started.canonical_state_dir, disarm_base).await;
    let state_key = started.membership.config_sync_key.clone();
    let owner_for_reset = owner.clone();
    let result = commit_builtin_launch_with(
        &mut started.staged_tls,
        LaunchCommitPlan {
            target_config,
            disarm_base,
            save_when_no_tls,
            same_state_dir,
        },
        |cfg| {
            let owner = owner.clone();
            let cfg = cfg.clone();
            async move { builtin_server::save_config(owner, &cfg).await }
        },
        |staged| async move { staged.commit().await },
        || async move {
            if let Some(state_key) = state_key.as_deref() {
                config_sync::reset_if_different_server(&owner_for_reset, state_key).await
            } else {
                Ok(())
            }
        },
    )
    .await;
    match result {
        Ok(()) => Ok(started),
        Err(err) => {
            let _ = started.handle.stop().await;
            Err(err)
        }
    }
}

/// Remove directory-managed peer grants (such as WEB_ADMIN_PEER and enrolled server peers)
/// before ever falling back to manual saved relays, while leaving manually paired devices intact.
async fn clear_server_peers(
    host: &Arc<Host>,
    router: &Arc<DirectoryRouter>,
) -> Result<(), HostError> {
    router.clear_hosts();
    host.sync_peer_access(
        PeerAccessSync::Snapshot,
        Vec::new(),
        Default::default(),
        Vec::new(),
    )
    .await
    .map(|_| ())
    .map_err(|error| HostError::from(error.to_string()))
}

async fn start_unmanaged(
    host: &Arc<Host>,
    router: &Arc<DirectoryRouter>,
    ingress: &mpsc::Sender<AuthenticatedPeerStream>,
    stop: &CancellationToken,
    public: &mut Public,
) -> (Directory, Option<String>) {
    host.stop_remote_path(PathSource::ServerDefault);
    public.rooms.set_joined_server(None);
    public.rooms.set_server_relays(&[]);
    public.rooms.set_server_room_relays(None, false);
    if let Err(error) = clear_server_peers(host, router).await {
        public.rooms.set_local_relay_secrets(&[]);
        host.remote_path_error(PathSource::ManualPublic, format!(
            "manual remote access kept off until server-managed peer grants are revoked: {error}"
        ));
        return (Directory::None(None), Some(error.to_string()));
    }
    let wiring = TransportWiring {
        rooms: &public.rooms,
        host,
        ingress,
        stop,
        router,
    };
    let running = start_public(
        wiring,
        public.config.borrow().clone(),
        public.initial.take(),
        &[],
    );
    (Directory::None(running), None)
}

async fn read_public_relay(host: &Host) -> Result<PublicRelay, HostError> {
    let RemoteTransport {
        enabled,
        relay_only,
        relays: saved,
    } = host.remote_transport_config().await?;
    let mut relays = Vec::new();
    if enabled {
        for relay in saved {
            let ca = match relay.ca_der_path {
                Some(path) => Some(read_ca(path).await?),
                None => None,
            };
            relays.push(Relay::new(&relay.endpoint, ca, relay.auth_token).map_err(
                |_| "invalid relay configuration; check the URL, TLS trust and Bearer settings",
            )?);
        }
    }
    Ok(PublicRelay {
        relays,
        relay_only,
        output: None,
        force_relay_only: false,
    })
}

struct Running {
    cancel: CancellationToken,
    task: JoinHandle<Result<(), HostError>>,
    share_gate: Option<Arc<maka_cli::model_share::TransportExecutionGate>>,
}

enum TransportStopDecision {
    KeepRunning,
    StopImmediate,
    StopPlanned(Option<tokio::sync::OwnedRwLockWriteGuard<()>>),
}

fn decide_transport_rotation(
    refresh: crate::server::RelayRefresh,
    needs_grant_rotation: bool,
    transport_finished: bool,
    gate: Option<&maka_cli::model_share::TransportExecutionGate>,
) -> TransportStopDecision {
    if refresh == crate::server::RelayRefresh::RoutesChanged || transport_finished {
        return TransportStopDecision::StopImmediate;
    }
    if !needs_grant_rotation {
        return TransportStopDecision::KeepRunning;
    }
    match gate {
        Some(gate) => match gate.try_begin_planned_stop() {
            Some(guard) => TransportStopDecision::StopPlanned(Some(guard)),
            None => TransportStopDecision::KeepRunning,
        },
        None => TransportStopDecision::StopPlanned(None),
    }
}

impl Running {
    async fn stop(self) -> Result<(), HostError> {
        self.cancel.cancel();
        self.task.await?
    }
}

fn remote_transport_to_update(transport: RemoteTransport) -> RemoteAccessUpdate {
    RemoteAccessUpdate {
        enabled: transport.enabled,
        relay_only: transport.relay_only,
        relays: transport
            .relays
            .into_iter()
            .map(|relay| RemoteRelayUpdate {
                endpoint: relay.endpoint,
                ca_der_path: relay.ca_der_path,
                auth: match relay.auth_token {
                    Some(token) => RelayAuthUpdate::Replace(token),
                    None => RelayAuthUpdate::Clear,
                },
            })
            .collect(),
    }
}

#[derive(Clone, Copy)]
struct TransportWiring<'a> {
    rooms: &'a RoomListener,
    host: &'a Arc<Host>,
    ingress: &'a mpsc::Sender<AuthenticatedPeerStream>,
    stop: &'a CancellationToken,
    router: &'a Arc<DirectoryRouter>,
}

fn start_public(
    wiring: TransportWiring<'_>,
    config: Arc<PublicRelay>,
    initial: Option<HostPeerTransport>,
    defaults: &[maka_remote_pairing::RelayEndpoint],
) -> Option<Running> {
    let TransportWiring {
        rooms,
        host,
        ingress,
        stop,
        router,
    } = wiring;
    rooms.set_local_relay_secrets(&config.relays);
    let shared: Vec<_> = defaults
        .iter()
        .filter(|route| config.relays.iter().any(|relay| relay.matches_url(route)))
        .cloned()
        .collect();
    host.set_shared_pairing_relays(shared);
    let relays: Vec<_> = config
        .relays
        .iter()
        .filter(|relay| !defaults.iter().any(|route| relay.matches_url(route)))
        .cloned()
        .collect();
    if relays.is_empty() {
        host.stop_remote_path(PathSource::ManualPublic);
        return None;
    }
    let rooms = rooms.clone();
    let initial = initial.filter(|_| relays.len() == config.relays.len());
    let cancel = stop.child_token();
    host.start_remote_path(PathSource::ManualPublic);
    let task = tokio::spawn({
        let host = host.clone();
        let router = router.clone();
        let ingress = ingress.clone();
        let cancel = cancel.clone();
        async move {
            let bind = async {
                if let Some(initial) = initial {
                    return Ok(initial);
                }
                let transport = HostPeerTransport::bind(&host, &relays, config.relay_only)
                    .await
                    .map_err(|_| "could not start relay transport; check relay configuration and local networking")?;
                tokio::time::timeout(Duration::from_secs(30), transport.wait_for_relay())
                    .await
                    .map_err(|_| "timed out waiting for a relay connection")??;
                Ok::<_, HostError>(transport)
            };
            let transport = tokio::select! {
                biased;
                () = cancel.cancelled() => {host.stop_remote_path(PathSource::ManualPublic);return Ok(());},
                result = bind => result,
            };
            let result = match transport.and_then(|transport| rooms.attach(transport, None)) {
                Ok(transport) => {
                    router.set_dialer(PathSource::ManualPublic, Some(transport.dialer()));
                    let result = transport.serve(ingress, cancel, |peer, sas| {
                        if let Some(output) = &config.output {
                            let event = serde_json::json!({"kind":"peerSas","peerId":peer.as_str(),"sas":sas});
                            let _ = output.try_send(format!("{event}\n"));
                        }
                    }).await;
                    router.set_dialer(PathSource::ManualPublic, None);
                    result
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                host.remote_path_error(PathSource::ManualPublic, error.to_string());
            }
            Ok(())
        }
    });
    Some(Running {
        cancel,
        task,
        share_gate: None,
    })
}

async fn start_sync(
    product: &crate::application::ProductHost,
    socket: &Path,
    ingress: &mpsc::Sender<AuthenticatedPeerStream>,
    stop: &CancellationToken,
    membership: Membership,
    router: Arc<DirectoryRouter>,
    public: &mut Public,
) -> Option<Running> {
    let host = &product.host;
    match membership.client_for_host(host.device_identity()).await {
        Ok(client) => {
            host.start_remote_path(PathSource::ServerDefault);
            let rooms = public.rooms.clone();
            let config = public.config.subscribe();
            let initial = public.initial.take();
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
                                TransportWiring {
                                    rooms: &rooms,
                                    host: &host,
                                    ingress: &ingress,
                                    stop: &cancel,
                                    router: &router,
                                },
                                &client,
                                membership.clone(),
                                web_enabled,
                                config,
                                initial,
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
                                    &membership,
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
            Some(Running {
                cancel,
                task,
                share_gate: None,
            })
        }
        Err(error) => {
            host.remote_path_error(PathSource::ServerDefault, error.to_string());
            log::warn!("could not configure Maka Server membership: {error}");
            None
        }
    }
}

async fn sync_directory(
    wiring: TransportWiring<'_>,
    client: &maka_remote_transport::maka_server::MakaServerClient,
    mut membership: Membership,
    web_enabled: tokio::sync::watch::Sender<bool>,
    mut public: watch::Receiver<Arc<PublicRelay>>,
    mut initial: Option<HostPeerTransport>,
) {
    let TransportWiring {
        rooms,
        host,
        ingress: _,
        stop,
        router,
    } = wiring;
    let router = router.clone();
    use maka_host_runtime::application::host::{PeerAccessSync, PeerId};
    use maka_remote_transport::maka_server::{ApiError, DirectoryUpdateKind, HeartbeatRequest};

    const HEARTBEAT: Duration = Duration::from_secs(5);
    const BACKOFF_LIMIT: Duration = Duration::from_secs(30);

    let roster_id = uuid::Uuid::new_v4();
    let build = maka_updater::BuildInfo::current();
    let mut capabilities = vec![
        "native-peer".into(),
        format!("maka-version:{}", build.version),
        format!("agent-contract:{}", *maka_agent_api::CONTRACT_DIGEST),
    ];
    if host.supports_host_update() {
        capabilities.push("host-update".into());
    }
    let mut request = HeartbeatRequest {
        relay_urls: vec![],
        capabilities,
        since_revision: None,
    };
    let mut delay = HEARTBEAT;
    rooms.set_joined_server(Some((client.clone(), membership.host_token.clone())));
    let initial_public = public.borrow_and_update().clone();
    let mut transport: Option<Running> = None;
    let mut transport_relay_only: Option<bool> = None;
    let mut net_watcher = maka_remote_transport::NetworkChangeWatcher::start()
        .await
        .ok();
    let mut missing_native_route_nudged = false;
    let ephemeral = membership.ephemeral;
    let builtin_public_relays = std::mem::take(&mut membership.builtin_public_relays);
    let builtin_local_relay_url = membership.builtin_local_relay_url.take();
    let builtin_room_relays = std::mem::take(&mut membership.builtin_room_relays);
    let builtin_room_relays_authenticated = membership.builtin_room_relays_authenticated;
    if ephemeral
        && let Some(local_url) = builtin_local_relay_url
        && !builtin_room_relays.is_empty()
    {
        rooms.set_server_room_relays(
            Some((local_url, builtin_room_relays)),
            builtin_room_relays_authenticated,
        );
    } else {
        rooms.set_server_room_relays(None, false);
    }
    let effective_public = |base: &Arc<PublicRelay>| -> Arc<PublicRelay> {
        if ephemeral {
            Arc::new(PublicRelay {
                relays: builtin_public_relays.clone(),
                relay_only: base.relay_only,
                output: base.output.clone(),
                force_relay_only: base.force_relay_only,
            })
        } else {
            base.clone()
        }
    };
    let mut manual: Option<Running> = start_public(
        wiring,
        effective_public(&initial_public),
        initial.take(),
        &membership.relay_urls,
    );
    loop {
        if transport.is_none() {
            transport_relay_only = None;
        }
        if matches!(public.has_changed(), Ok(true)) {
            let next = public.borrow_and_update().clone();
            let next_effective = effective_public(&next);
            if let Some(previous) = manual.take() {
                let next_endpoints = if !next_effective.relays.is_empty() {
                    combine_room_relay_endpoints(&[], &next_effective.relays)
                } else {
                    rooms.map_server_room_relays(&membership.relay_urls)
                };
                rooms
                    .announce_relays_before_stop(Some(&next_effective.relays), None, next_endpoints)
                    .await;
                if let Err(error) = previous.stop().await {
                    host.remote_path_error(PathSource::ManualPublic, error.to_string());
                }
            }
            let next_server_relay_only =
                desired_server_relay_only(&next_effective, &membership.relay_urls);
            if transport_relay_only.is_some_and(|current| current != next_server_relay_only)
                && let Some(running) = transport.take()
            {
                let next_endpoints = if !next_effective.relays.is_empty() {
                    combine_room_relay_endpoints(&[], &next_effective.relays)
                } else {
                    rooms.map_server_room_relays(&membership.relay_urls)
                };
                rooms
                    .announce_relays_before_stop(None, None, next_endpoints)
                    .await;
                if let Err(error) = running.stop().await {
                    host.remote_path_error(PathSource::ServerDefault, error.to_string());
                }
                transport_relay_only = None;
                request.since_revision = None;
            }
            manual = start_public(wiring, next_effective, None, &membership.relay_urls);
        }
        request.relay_urls = host.native_relays();
        if request.relay_urls.is_empty() && transport.is_some() && !membership.relay_urls.is_empty()
        {
            if !missing_native_route_nudged {
                missing_native_route_nudged = true;
                log::info!(
                    "Host has no active native relay route while server transport is running; prompting route refresh"
                );
                router.network_change().await;
            }
        } else {
            missing_native_route_nudged = false;
        }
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
                let generation = host.server_directory_generation();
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
                let names = directory
                    .devices
                    .into_iter()
                    .filter(|device| {
                        device.revoked_at_ms.is_none()
                            && device.host_root_id.as_ref().map(|root| root.as_str())
                                != Some(host.root_id())
                    })
                    .map(|device| {
                        PeerId::new(device.peer_id.into())
                            .map(|id| (id, (device.display_name, device.role)))
                    })
                    .collect::<Result<std::collections::BTreeMap<_, _>, _>>()?;
                let web_peer = if web {
                    Some(PeerId::new(
                        maka_remote_transport::maka_server::WEB_ADMIN_PEER.into(),
                    )?)
                } else {
                    None
                };
                let hosts = router.replace_hosts(
                    host.root_id(),
                    directory.hosts,
                    &directory.revoked_hosts,
                    &revoked,
                )?;
                if !host
                    .apply_server_directory(
                        roster_id,
                        generation,
                        names,
                        web_peer,
                        hosts,
                        revoked.into_iter().collect(),
                    )
                    .await?
                {
                    return Ok(None);
                }
                revision
            } else {
                update.directory_revision
            };
            if web_changed {
                web_enabled.send_replace(web);
            }

            let _ = membership
                .refresh_server_urls(host.root_owner().clone(), update.server_urls)
                .await?;
            let effective_public = effective_public(&public.borrow());
            let reconcile_public = membership.relay_urls != update.relay_urls
                && effective_public.relays.iter().any(|relay| {
                    membership.relay_urls.iter().any(|d| relay.matches_url(d))
                        != update.relay_urls.iter().any(|d| relay.matches_url(d))
                });
            let refresh = membership
                .refresh_relays(
                    host.root_owner().clone(),
                    update.relay_urls,
                    update.relay_auth_token,
                    update.relay_grants,
                )
                .await?;
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let needs_grant_rotation = membership.relays().is_ok_and(|relays| {
                router.dialer_needs_grant_rotation(PathSource::ServerDefault, now_secs, &relays)
            });
            let announce_for_grant =
                refresh == crate::server::RelayRefresh::GrantsUpdated && needs_grant_rotation;
            if (refresh == crate::server::RelayRefresh::RoutesChanged || announce_for_grant)
                && let Ok(next_server_relays) = membership.relays()
            {
                let next_endpoints = if !effective_public.relays.is_empty() {
                    combine_room_relay_endpoints(&[], &effective_public.relays)
                } else {
                    rooms.map_server_room_relays(&membership.relay_urls)
                };
                rooms
                    .announce_relays_before_stop(None, Some(&next_server_relays), next_endpoints)
                    .await;
            }
            let desired_relay_only =
                desired_server_relay_only(&effective_public, &membership.relay_urls);
            let force_stop = transport_relay_only
                .is_some_and(|current| current != desired_relay_only)
                || transport
                    .as_ref()
                    .is_some_and(|running| running.task.is_finished());
            let gate = transport
                .as_ref()
                .and_then(|running| running.share_gate.as_deref());
            match decide_transport_rotation(refresh, needs_grant_rotation, force_stop, gate) {
                TransportStopDecision::KeepRunning => {}
                TransportStopDecision::StopImmediate => {
                    if let Some(running) = transport.take() {
                        transport_relay_only = None;
                        running.stop().await?;
                    }
                }
                TransportStopDecision::StopPlanned(drain_guard) => {
                    if let Some(running) = transport.take() {
                        transport_relay_only = None;
                        let result = running.stop().await;
                        drop(drain_guard);
                        result?;
                    }
                }
            }
            if reconcile_public {
                if let Some(previous) = manual.take() {
                    previous.stop().await?;
                }
                manual = start_public(
                    wiring,
                    effective_public.clone(),
                    initial.take(),
                    &membership.relay_urls,
                );
            }
            if transport.is_none() {
                let relays = membership.relays()?;
                transport = Some(start_joined(
                    wiring,
                    relays,
                    membership.control_relays().to_vec(),
                    desired_relay_only,
                    effective_public.output.clone(),
                    client.clone(),
                    membership.host_token.clone(),
                ));
                transport_relay_only = Some(desired_relay_only);
            }
            Ok::<_, HostError>(Some(revision))
        }
        .await;
        match result {
            Ok(None) => {
                request.since_revision = None;
                continue;
            }
            Ok(Some(revision)) => {
                host.set_server_directory_error(None);
                request.since_revision = Some(revision);
                delay = HEARTBEAT;
            }
            Err(error)
                if error
                    .downcast_ref::<ApiError>()
                    .is_some_and(|error| error.status == reqwest::StatusCode::UNAUTHORIZED) =>
            {
                for running in [manual.take(), transport.take()].into_iter().flatten() {
                    if let Err(error) = running.stop().await {
                        log::warn!("Maka Server peer transport cleanup failed: {error}");
                    }
                }
                if let Err(error) = membership
                    .clear_relay_grants(host.root_owner().clone())
                    .await
                {
                    log::warn!("could not clear persisted relay grants after revocation: {error}");
                }
                if let Err(error) = clear_server_peers(host, &router).await {
                    log::warn!(
                        "could not clear grants after Maka Server rejected membership: {error}"
                    );
                }
                host.remote_path_error(PathSource::ServerDefault, error.to_string());
                break;
            }
            Err(error) => {
                // A running transport continues to admit the last synchronized grants.
                if transport.is_none() {
                    host.remote_path_error(PathSource::ServerDefault, error.to_string());
                }
                host.set_server_directory_error(Some(error.to_string()));
                request.since_revision = None;
                let is_api_error = error.downcast_ref::<ApiError>().is_some();
                let currently_relay = client.is_relay_backed();
                let relay_auth_denied = error
                    .downcast_ref::<maka_remote_transport::RelayAuthRejected>()
                    .is_some()
                    || client.has_relay_auth_denied();
                let now_secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let has_newer_grant = !is_api_error
                    && currently_relay
                    && (relay_auth_denied || client.is_relay_closed())
                    && membership.relays().is_ok_and(|relays| {
                        client.is_relay_closed()
                            || client.has_newer_valid_grant(now_secs, &relays)
                            || router.dialer_has_newer_valid_grant(
                                PathSource::ServerDefault,
                                now_secs,
                                &relays,
                            )
                    });
                let mut recovered = false;
                if has_newer_grant {
                    // Stop the old HostPeerTransport before rebinding with the newer Fleet grant
                    // so the Host identity never holds two concurrent relay registrations.
                    if let Some(running) = transport.take()
                        && let Err(stop_err) = running.stop().await
                    {
                        log::warn!(
                            "failed to stop stale Host relay transport before rebind: {stop_err}"
                        );
                    }
                    match membership.client_for_host(host.device_identity()).await {
                        Ok(fresh) => {
                            client.switch_and_close_previous(&fresh).await;
                            delay = Duration::from_millis(200);
                            recovered = true;
                        }
                        Err(rebind_err) => {
                            log::warn!(
                                "failed to rebind Host relay client with newer grant: {rebind_err}"
                            );
                        }
                    }
                }
                if !recovered
                    && !is_api_error
                    && !membership.ephemeral
                    && let Some(next_client) =
                        roam_host_endpoint(&mut membership, host, &router, &mut transport, client)
                            .await
                {
                    log::info!(
                        "Maka Server switched to reachable endpoint {}",
                        next_client.server_url()
                    );
                    client.switch_and_close_previous(&next_client).await;
                    web_enabled.send_modify(|_| {});
                    delay = HEARTBEAT;
                    recovered = true;
                }
                if !recovered {
                    if relay_auth_denied {
                        let msg = "relay access grant expired; reconnect on the local network or re-join this Maka Server";
                        host.remote_path_error(PathSource::ServerDefault, msg.to_owned());
                        host.set_server_directory_error(Some(msg.to_owned()));
                    } else if !is_api_error
                        && currently_relay
                        && transport
                            .as_ref()
                            .is_none_or(|running| running.task.is_finished())
                        && let Ok(fresh) = membership.client_for_host(host.device_identity()).await
                    {
                        client.switch_and_close_previous(&fresh).await;
                    }
                    log::warn!("Maka Server heartbeat or directory sync failed: {error}");
                    delay = (delay * 2).min(BACKOFF_LIMIT);
                }
            }
        }
        let mut remaining = delay;
        let mut resumed = false;
        while !remaining.is_zero() {
            let step = remaining.min(maka_remote_transport::SLEEP_WATCH_TICK);
            let before_wall = std::time::SystemTime::now();
            let before_mono = std::time::Instant::now();
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                Ok(()) = public.changed() => {
                    public.mark_changed();
                    break;
                }
                () = host.directory_refresh_requested() => {
                    request.since_revision = None;
                    break;
                }
                changed = async {
                    match &mut net_watcher {
                        Some(watcher) => watcher.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if changed {
                        resumed = true;
                        break;
                    }
                    net_watcher = None;
                }
                () = tokio::time::sleep(step) => {}
            }
            if stop.is_cancelled() {
                break;
            }
            if maka_remote_transport::sleep_resume_detected(
                before_wall,
                std::time::SystemTime::now(),
                before_mono,
                std::time::Instant::now(),
                step,
            ) {
                resumed = true;
                break;
            }
            remaining = remaining.saturating_sub(step);
        }
        if stop.is_cancelled() {
            break;
        }
        if resumed {
            log::info!(
                "Host resumed from sleep; refreshing PeerEndpoint routes and directory heartbeat"
            );
            if !membership.ephemeral
                && let Some(next_client) =
                    roam_host_endpoint(&mut membership, host, &router, &mut transport, client).await
                && client.server_url() != next_client.server_url()
            {
                client.switch_and_close_previous(&next_client).await;
                web_enabled.send_modify(|_| {});
            }
            router.network_change().await;
            rooms.network_change().await;
            delay = HEARTBEAT;
        }
    }
    drop(public);
    // Stop active peer transports before clearing server room relay mappings so live
    // room v2 streams are never woken to broadcast an unmapped loopback relay URL.
    tokio::join!(
        async {
            for running in [transport, manual].into_iter().flatten() {
                if let Err(error) = running.stop().await {
                    log::warn!("Maka Server peer transport cleanup failed: {error}");
                }
            }
        },
        async {
            if let Err(error) = client.host_offline(&membership.host_token).await {
                log::debug!("could not report Host offline to Maka Server: {error}");
            }
        },
    );
    rooms.set_joined_server(None);
    rooms.set_server_relays(&[]);
    rooms.set_server_room_relays(None, false);
    host.clear_server_devices().await;
    router.clear_hosts();
}

async fn roam_host_endpoint(
    membership: &mut crate::server::Membership,
    host: &Host,
    router: &Arc<DirectoryRouter>,
    transport: &mut Option<Running>,
    client: &maka_remote_transport::maka_server::MakaServerClient,
) -> Option<maka_remote_transport::maka_server::MakaServerClient> {
    let shared_dialer = transport
        .as_ref()
        .is_some_and(|running| !running.task.is_finished())
        .then(|| router.dialer(PathSource::ServerDefault))
        .flatten();
    match membership
        .roam_to_reachable(
            host.root_owner().clone(),
            client.is_relay_backed(),
            shared_dialer,
        )
        .await
    {
        Ok(crate::server::RoamOutcome::Switched(next)) => Some(next),
        Ok(crate::server::RoamOutcome::NeedsFreshRelay) => {
            // Stop any running HostPeerTransport before binding a new relay client with the same
            // Host DeviceIdentity so iroh-relay never sees two overlapping registrations.
            if let Some(running) = transport.take()
                && let Err(stop_err) = running.stop().await
            {
                log::warn!("failed to stop Host transport before relay roam: {stop_err}");
            }
            match membership.client_for_host(host.device_identity()).await {
                Ok(fresh) => Some(fresh),
                Err(error) => {
                    log::warn!("failed to bind fresh Host relay client during roam: {error}");
                    None
                }
            }
        }
        Ok(crate::server::RoamOutcome::Unchanged) => None,
        Err(error) => {
            log::warn!("Host endpoint roam probe failed: {error}");
            None
        }
    }
}

fn start_joined(
    wiring: TransportWiring<'_>,
    relays: Vec<Relay>,
    control_relays: Vec<maka_remote_pairing::RelayEndpoint>,
    relay_only: bool,
    output: Option<std::sync::mpsc::SyncSender<String>>,
    client: maka_remote_transport::maka_server::MakaServerClient,
    host_token: String,
) -> Running {
    let TransportWiring {
        rooms,
        host,
        ingress,
        stop,
        router,
    } = wiring;
    let ingress = ingress.clone();
    let router = router.clone();
    rooms.set_server_relays(&relays);
    let rooms = rooms.clone();
    let cancel = stop.child_token();
    let share_gate = Arc::new(maka_cli::model_share::TransportExecutionGate::new());
    let task_gate = share_gate.clone();
    let task = tokio::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        async move {
            let bind = async {
                let transport = HostPeerTransport::bind(&host, &relays, relay_only)
                    .await?
                    .require_directory_grant(client.clone(), host_token)?;
                if let Some(control_peer_id) = client.relay_control_peer_id()
                    && !control_relays.is_empty()
                    && control_relays
                        .iter()
                        .all(|route| transport.dialer().has_route(route))
                    && let Ok(shared) =
                        maka_remote_transport::maka_server::MakaServerClient::from_relay_endpoint(
                            transport.dialer(),
                            &control_peer_id,
                        )
                {
                    // Reuse the Host transport endpoint for control-plane RPC so the same
                    // DeviceIdentity never holds two overlapping registrations on the relay.
                    client.switch_and_close_previous(&shared).await;
                }
                if !relays.is_empty() {
                    tokio::time::timeout(Duration::from_secs(30), transport.wait_for_relay())
                        .await
                        .map_err(|_| "timed out waiting for a relay connection")??;
                }
                Ok::<_, HostError>(transport)
            };
            let transport = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                result = bind => result,
            };
            let result =
                match transport.and_then(|transport| rooms.attach(transport, Some(task_gate))) {
                    Ok(transport) => {
                        router.set_dialer(PathSource::ServerDefault, Some(transport.dialer()));
                        let result = transport
                            .serve(ingress, cancel, |peer, sas| {
                                if let Some(output) = &output {
                                    let event = serde_json::json!({
                                        "kind": "peerSas",
                                        "peerId": peer.as_str(),
                                        "sas": sas,
                                    });
                                    let _ = output.try_send(format!(
                                        "{event}
"
                                    ));
                                }
                            })
                            .await;
                        router.set_dialer(PathSource::ServerDefault, None);
                        result
                    }
                    Err(error) => Err(error),
                };
            if let Err(error) = result {
                host.remote_path_error(PathSource::ServerDefault, error.to_string());
                log::warn!("Maka Server peer transport stopped: {error}");
            }
            Ok(())
        }
    });
    Running {
        cancel,
        task,
        share_gate: Some(share_gate),
    }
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

    #[tokio::test]
    async fn phase3_dir_sync_failure_does_not_skip_redisarm_on_disk() {
        use maka_event_log::root::{RootNamespaces, RootOwner};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let prev = BuiltinServerConfig {
            enabled: true,
            ..Default::default()
        };
        let target = BuiltinServerConfig {
            enabled: true,
            api_port: 19443,
            relay_port: 19444,
            ..Default::default()
        };
        builtin_server::save_config(owner.clone(), &prev)
            .await
            .unwrap();

        let save_calls = Arc::new(AtomicUsize::new(0));
        let mut staged = Some(());
        let err = commit_builtin_launch_with(
            &mut staged,
            LaunchCommitPlan {
                target_config: &target,
                disarm_base: &prev,
                save_when_no_tls: true,
                same_state_dir: true,
            },
            |cfg| {
                let owner = owner.clone();
                let cfg = cfg.clone();
                let call = save_calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if call == 1 {
                        // Phase 3: rename writes enabled: true onto maka-server-builtin.json,
                        // then directory sync fails.
                        builtin_server::save_config_with_dir_sync(owner, &cfg, |_| {
                            Err(std::io::Error::other("injected phase-3 dir sync failure"))
                        })
                        .await
                    } else {
                        builtin_server::save_config(owner, &cfg).await
                    }
                }
            },
            |()| async { Ok(()) },
            || async { Ok(()) },
        )
        .await
        .unwrap_err();

        // Phase 3 rename actually placed enabled: true on disk before dir sync failed,
        // so config_disarmed MUST be false and identity_dirty MUST be true.
        assert!(err.identity_dirty);
        assert!(!err.config_disarmed);
        assert!(
            builtin_server::load_config(owner.canonical_path())
                .await
                .unwrap()
                .enabled
        );

        // Failure cleanup uses !config_disarmed to re-disarm disk so cold restart stays off.
        if !err.config_disarmed {
            let disabled = BuiltinServerConfig {
                enabled: false,
                ..prev
            };
            builtin_server::save_config(owner.clone(), &disabled)
                .await
                .unwrap();
        }
        assert!(
            !builtin_server::load_config(owner.canonical_path())
                .await
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn cold_start_staged_tls_failure_disarms_config_before_touching_tls() {
        use maka_event_log::root::{RootNamespaces, RootOwner};

        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let config = BuiltinServerConfig {
            enabled: true,
            ..Default::default()
        };
        builtin_server::save_config(owner.clone(), &config)
            .await
            .unwrap();

        let owner_for_tls = owner.clone();
        let mut staged = Some(());
        let err = commit_builtin_launch_with(
            &mut staged,
            LaunchCommitPlan {
                target_config: &config,
                disarm_base: &config,
                save_when_no_tls: false,
                same_state_dir: true,
            },
            |cfg| {
                let owner = owner.clone();
                let cfg = cfg.clone();
                async move { builtin_server::save_config(owner, &cfg).await }
            },
            |()| async move {
                // Verify Phase 1 already disarmed disk BEFORE TLS identity commit ran.
                assert!(
                    !builtin_server::load_config(owner_for_tls.canonical_path())
                        .await
                        .unwrap()
                        .enabled
                );
                Err(maka_remote_transport::server::CommitTlsError {
                    error: "injected dirty TLS commit failure".into(),
                    identity_dirty: true,
                })
            },
            || async { Ok(()) },
        )
        .await
        .unwrap_err();

        assert!(err.identity_dirty);
        assert!(err.config_disarmed);
        assert!(
            !builtin_server::load_config(owner.canonical_path())
                .await
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn rollback_restore_save_failure_clears_disarmed_flag_so_cleanup_redisarms() {
        use maka_event_log::root::{RootNamespaces, RootOwner};

        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(dir.path(), &RootNamespaces::for_current_account().unwrap()).unwrap(),
        );
        let prev = BuiltinServerConfig {
            enabled: true,
            ..Default::default()
        };
        let disarmed = BuiltinServerConfig {
            enabled: false,
            ..prev.clone()
        };
        // Simulate prior Phase 1 having disarmed disk before Phase 2 cleanly restored old TLS.
        builtin_server::save_config(owner.clone(), &disarmed)
            .await
            .unwrap();

        let mut staged: Option<()> = None;
        let err = commit_builtin_launch_with(
            &mut staged,
            LaunchCommitPlan {
                target_config: &prev,
                disarm_base: &prev,
                save_when_no_tls: true,
                same_state_dir: true,
            },
            |cfg| {
                let owner = owner.clone();
                let cfg = cfg.clone();
                async move {
                    builtin_server::save_config_with_dir_sync(owner, &cfg, |_| {
                        Err(std::io::Error::other("injected restore dir sync failure"))
                    })
                    .await
                }
            },
            |()| async { Ok(()) },
            || async { Ok(()) },
        )
        .await
        .unwrap_err();

        assert!(!err.config_disarmed);
        assert!(
            builtin_server::load_config(owner.canonical_path())
                .await
                .unwrap()
                .enabled
        );
        if !err.config_disarmed {
            builtin_server::save_config(owner.clone(), &disarmed)
                .await
                .unwrap();
        }
        assert!(
            !builtin_server::load_config(owner.canonical_path())
                .await
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn cross_state_dir_adoption_reset_failure_restores_previous_server_intact() {
        use maka_event_log::root::{RootNamespaces, RootOwner};
        use maka_host_runtime::application::host::remote_access::BuiltinServerBindMode;

        let root_dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(
            RootOwner::create(
                root_dir.path(),
                &RootNamespaces::for_current_account().unwrap(),
            )
            .unwrap(),
        );
        let identity = maka_remote_pairing::DeviceIdentity::generate().unwrap();
        let stop = CancellationToken::new();

        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let state_a = dir_a.path().join("server-a");
        let state_b = dir_b.path().join("server-b");

        let start = async |state: &std::path::Path| {
            let config = BuiltinServerConfig {
                enabled: true,
                bind_mode: BuiltinServerBindMode::Network,
                advertise_host: Some("127.0.0.1".into()),
                api_port: 0,
                relay_port: 0,
                state_dir: Some(state.to_string_lossy().into_owned()),
                ..Default::default()
            };
            let started = builtin_server::start(&owner, &identity, config, &stop, &[])
                .await
                .unwrap();
            let mut bound = started.status.config.clone();
            builtin_server::validate_config(&mut bound).unwrap();
            (started, bound)
        };
        let (started_a, config_a) = start(&state_a).await;
        let started_a = commit_builtin_launch(owner.clone(), started_a, &config_a, &config_a, true)
            .await
            .unwrap();
        let pin_a = started_a.status.cert_sha256.clone();
        assert!(
            pin_a.is_some(),
            "self-signed Server A must expose a TLS pin"
        );
        let key_a = started_a
            .membership
            .config_sync_key
            .clone()
            .expect("built-in membership must include config_sync_key");

        // Record an adopted shared-config revision for Server A.
        let shared_config_path = owner
            .canonical_path()
            .join(maka_skills::SHARED_CONFIG_STATE);
        let original_adoption = serde_json::json!({
            "serverUrl": key_a,
            "adopted": {
                "revision": 7,
                "updatedAtMs": 1_700_000_000_000u64,
                "config": {
                    "settings": {},
                    "presets": [],
                    "skills": []
                }
            }
        });
        std::fs::write(
            &shared_config_path,
            serde_json::to_vec(&original_adoption).unwrap(),
        )
        .unwrap();

        // Stop A (mirroring interactive Apply), start brand-new self-signed Server B in dir_b.
        started_a.handle.stop().await.unwrap();

        let (mut started_b, config_b) = start(&state_b).await;
        assert!(
            started_b.staged_tls.is_some(),
            "new self-signed directory B must stage a fresh TLS certificate"
        );
        let same_dir =
            same_state_directory(&owner, &started_b.canonical_state_dir, &config_a).await;
        assert!(
            !same_dir,
            "distinct state directories A and B must report same_state_dir == false"
        );

        let err = commit_builtin_launch_with(
            &mut started_b.staged_tls,
            LaunchCommitPlan {
                target_config: &config_b,
                disarm_base: &config_a,
                save_when_no_tls: true,
                same_state_dir: same_dir,
            },
            |cfg| {
                let owner = owner.clone();
                let cfg = cfg.clone();
                async move { builtin_server::save_config(owner, &cfg).await }
            },
            |staged| async move { staged.commit().await },
            || async { Err("injected shared-config.json replace failure".into()) },
        )
        .await
        .unwrap_err();
        started_b.handle.stop().await.unwrap();

        // Switching to distinct dir B did NOT dirty dir A's TLS identity, so rollback is allowed.
        assert!(
            !err.identity_dirty,
            "committing TLS into distinct directory B must not mark directory A's identity dirty"
        );
        assert!(!err.config_disarmed);

        // Rollback starts and commits Server A again.
        let (restored_a, config_a) = start(&state_a).await;
        let restored_a =
            commit_builtin_launch(owner.clone(), restored_a, &config_a, &config_a, true)
                .await
                .unwrap();
        assert_eq!(restored_a.status.state, BuiltinServerState::Running);
        assert_eq!(
            restored_a.status.cert_sha256, pin_a,
            "restored Server A must keep its original TLS pin unchanged"
        );
        let persisted_cfg = builtin_server::load_config(owner.canonical_path())
            .await
            .unwrap();
        assert!(persisted_cfg.enabled);
        assert_eq!(persisted_cfg.state_dir, config_a.state_dir);

        let adoption_after: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&shared_config_path).unwrap()).unwrap();
        assert_eq!(adoption_after["serverUrl"], key_a);
        assert_eq!(
            adoption_after["adopted"]["revision"], 7,
            "Server A's shared-config.json adoption revision must remain intact after failed switch"
        );

        restored_a.handle.stop().await.unwrap();

        // Same-directory TLS rotation (computed via same_state_directory, including aliases with
        // distinct canonical path strings) must still mark identity_dirty on failure.
        let alias_target = {
            let canon_a = std::fs::canonicalize(&state_a).unwrap();
            #[cfg(target_os = "macos")]
            {
                let firmlink = PathBuf::from("/System/Volumes/Data").join(
                    canon_a
                        .strip_prefix("/")
                        .expect("canonical path must be absolute"),
                );
                if firmlink.exists() {
                    let canon_firmlink = std::fs::canonicalize(&firmlink).unwrap();
                    assert_ne!(
                        canon_firmlink, canon_a,
                        "macOS /System/Volumes/Data alias should produce a distinct canonical path string"
                    );
                    canon_firmlink
                } else {
                    canon_a
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                canon_a
            }
        };
        let computed_same_dir = same_state_directory(&owner, &alias_target, &config_a).await;
        assert!(
            computed_same_dir,
            "distinct path strings referring to the same OS directory object must report same_state_dir == true"
        );

        #[cfg(unix)]
        {
            let link_a = dir_a.path().join("server-a-link");
            std::os::unix::fs::symlink(&state_a, &link_a).unwrap();
            assert!(
                same_state_directory(&owner, &link_a, &config_a).await,
                "symlink alias to the same state directory must report same_state_dir == true"
            );
        }

        // Conservative fallback: when previous state_dir cannot be inspected, assume same_state_dir.
        let missing_prev = BuiltinServerConfig {
            state_dir: Some(
                dir_a
                    .path()
                    .join("does-not-exist")
                    .to_string_lossy()
                    .into_owned(),
            ),
            ..config_a.clone()
        };
        assert!(
            same_state_directory(&owner, &state_a, &missing_prev).await,
            "uninspectable previous state_dir must conservatively report same_state_dir == true"
        );

        let mut same_dir_staged = Some(());
        let same_dir_err = commit_builtin_launch_with(
            &mut same_dir_staged,
            LaunchCommitPlan {
                target_config: &config_a,
                disarm_base: &config_a,
                save_when_no_tls: true,
                same_state_dir: computed_same_dir,
            },
            |cfg| {
                let owner = owner.clone();
                let cfg = cfg.clone();
                async move { builtin_server::save_config(owner, &cfg).await }
            },
            |()| async { Ok(()) },
            || async { Err("injected same-dir reset failure".into()) },
        )
        .await
        .unwrap_err();
        assert!(
            same_dir_err.identity_dirty,
            "in-place TLS rotation in the same state_dir (even via path alias) must guard against re-minting"
        );
    }

    #[test]
    fn desired_server_relay_only_tracks_shared_relay_and_force_override() {
        let server_ep = maka_remote_pairing::RelayEndpoint {
            url: "https://server-relay.example.com".into(),
            quic_port: None,
            cert_sha256: None,
        };
        let other_ep = maka_remote_pairing::RelayEndpoint {
            url: "https://other-relay.example.com".into(),
            quic_port: None,
            cert_sha256: None,
        };
        let server_relay = Relay::new(&server_ep, None, None).unwrap();
        let other_relay = Relay::new(&other_ep, None, None).unwrap();

        assert!(!desired_server_relay_only(
            &PublicRelay {
                relays: vec![server_relay.clone()],
                relay_only: false,
                output: None,
                force_relay_only: false,
            },
            std::slice::from_ref(&server_ep),
        ));
        assert!(desired_server_relay_only(
            &PublicRelay {
                relays: vec![server_relay],
                relay_only: true,
                output: None,
                force_relay_only: false,
            },
            std::slice::from_ref(&server_ep),
        ));
        assert!(!desired_server_relay_only(
            &PublicRelay {
                relays: vec![other_relay],
                relay_only: true,
                output: None,
                force_relay_only: false,
            },
            std::slice::from_ref(&server_ep),
        ));
        assert!(desired_server_relay_only(
            &PublicRelay {
                relays: Vec::new(),
                relay_only: false,
                output: None,
                force_relay_only: true,
            },
            std::slice::from_ref(&server_ep),
        ));
    }

    #[test]
    fn decide_transport_rotation_defers_while_active_then_rotates_on_unchanged_heartbeat() {
        use crate::server::RelayRefresh;
        use maka_cli::model_share::TransportExecutionGate;

        let gate = TransportExecutionGate::new();
        let exec_permit = gate.enter_execution().expect("enter execution");
        assert!(matches!(
            decide_transport_rotation(RelayRefresh::GrantsUpdated, true, false, Some(&gate)),
            TransportStopDecision::KeepRunning
        ));
        assert!(matches!(
            decide_transport_rotation(RelayRefresh::Unchanged, true, false, Some(&gate)),
            TransportStopDecision::KeepRunning
        ));
        drop(exec_permit);
        let decision = decide_transport_rotation(RelayRefresh::Unchanged, true, false, Some(&gate));
        let guard = match decision {
            TransportStopDecision::StopPlanned(Some(guard)) => guard,
            _ => panic!("expected StopPlanned after execution drained"),
        };
        assert!(
            gate.enter_execution().is_none(),
            "new execution must be rejected once planned stop holds the gate"
        );
        drop(guard);
        let other_gate = TransportExecutionGate::new();
        let _busy = other_gate.enter_execution().expect("busy");
        assert!(matches!(
            decide_transport_rotation(RelayRefresh::RoutesChanged, false, false, Some(&other_gate)),
            TransportStopDecision::StopImmediate
        ));
    }
}
