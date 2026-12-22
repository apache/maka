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

mod api;
mod client;
mod directory;
mod mirror;
mod wire;

pub use crate::{SERVER_API_ALPN, ServerApiRelayTransport, ServerRelayTarget};
pub use client::{
    ApiError, MakaServerClient, dedupe_server_urls, device_join_request,
    race_reachable_server_client, race_reachable_server_client_with_relay,
};
pub use wire::*;

use crate::{
    PeerEndpoint, Relay, Result,
    peer::validate_bearer,
    server::{RelayServer, RelayTls},
};
use axum::Router;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use maka_remote_pairing::{DeviceIdentity, RelayEndpoint};
use serde::Serialize;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    num::{NonZeroU32, NonZeroUsize},
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{Semaphore, mpsc},
    task::JoinSet,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use url::Url;

pub type CommitServerUpdate = futures_util::future::BoxFuture<'static, Result<()>>;

pub type ApplyServerUpdate = Box<
    dyn Fn(String) -> futures_util::future::BoxFuture<'static, Result<CommitServerUpdate>>
        + Send
        + Sync,
>;

pub enum ServerUpdates {
    Builtin,
    Development,
    Standalone {
        check: fn() -> futures_util::future::BoxFuture<'static, Result<Option<String>>>,
        apply: std::result::Result<ApplyServerUpdate, String>,
    },
}

pub struct MakaServerConfig {
    pub version: String,
    pub updates: ServerUpdates,
    pub state_dir: PathBuf,
    pub relay_http: Option<SocketAddr>,
    pub relay_https: Option<SocketAddr>,
    pub quic: Option<SocketAddr>,
    pub api_http: Option<SocketAddr>,
    pub api_https: Option<SocketAddr>,
    /// The primary public DNS name or IP (without a port) for API and relay routes.
    pub advertise_host: Option<String>,
    /// Additional reachable DNS names or IPs (LAN, VPN, custom domains) advertised alongside
    /// `advertise_host` in health, heartbeat, and invitation responses.
    pub extra_advertise_hosts: Vec<String>,
    pub credentials: Option<RelayTls>,
    /// Publish a leaf pin for self-signed TLS on both the API and relay.
    pub publish_pin: bool,
    pub relay_auth_token: Option<String>,
    pub admin_token: Option<String>,
    pub notify_webhook: Option<Url>,
    pub limits: MakaServerLimits,
    pub web_origins: Vec<String>,
    pub web_limits: WebGatewayLimits,
    /// Optional embedded Web App static assets served on `/`.
    pub web_ui: Option<&'static [WebAsset]>,
    /// Allow plaintext HTTP control API and Web Gateway on non-loopback interfaces
    /// (for private encrypted networks such as Tailscale or WireGuard).
    pub allow_insecure_http: bool,
}

#[derive(Clone, Copy)]
pub struct MakaServerLimits {
    /// Applies independently to each control listener.
    pub api_connections: NonZeroUsize,
    pub webhook_queue: NonZeroUsize,
    /// Maximum stored message rows read into a transcript page, plus one row of lookahead.
    pub mirror_transcript_rows: NonZeroU32,
    /// Maximum serialized JSON response size for a successful transcript page.
    pub mirror_transcript_bytes: NonZeroUsize,
}

impl Default for MakaServerLimits {
    fn default() -> Self {
        Self {
            api_connections: NonZeroUsize::new(128).unwrap(),
            webhook_queue: NonZeroUsize::new(32).unwrap(),
            mirror_transcript_rows: NonZeroU32::new(200).unwrap(),
            mirror_transcript_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct WebGatewayLimits {
    /// Pending browser upgrades awaiting a Host attach.
    pub handshakes: NonZeroUsize,
    /// Established browser-to-Host bridges.
    pub bridges: NonZeroUsize,
    pub tickets: NonZeroUsize,
    /// Outstanding offers per attached Host, including offers already sent on the control stream.
    pub host_offers: NonZeroUsize,
}

impl Default for WebGatewayLimits {
    fn default() -> Self {
        Self {
            handshakes: NonZeroUsize::new(32).unwrap(),
            bridges: NonZeroUsize::new(128).unwrap(),
            tickets: NonZeroUsize::new(4096).unwrap(),
            host_offers: NonZeroUsize::new(8).unwrap(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerReady {
    pub api_http_addr: Option<SocketAddr>,
    pub api_https_addr: Option<SocketAddr>,
    pub relay_http_addr: Option<SocketAddr>,
    pub relay_https_addr: Option<SocketAddr>,
    pub quic_addr: Option<SocketAddr>,
    pub cert_sha256: Option<String>,
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    pub relay_urls: Vec<RelayEndpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_peer_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub control_relay_urls: Vec<RelayEndpoint>,
    /// The generated admin credential, delivered once for a new state directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admin_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
}

#[derive(Clone)]
pub struct MakaServerInviter {
    // Weak reference ensures holding an inviter handle never prevents MakaServer::shutdown
    // from dropping its Api/Store senders and closing the directory worker channel.
    api: Weak<api::Api>,
}

impl MakaServerInviter {
    pub async fn create_invite(&self, request: InviteRequest) -> Result<Invite> {
        let api = self
            .api
            .upgrade()
            .ok_or_else(|| "Maka Server is not running".to_owned())?;
        Ok(api.invite(None, request).await?)
    }
}

pub struct MakaServer {
    relay: RelayServer,
    api: Arc<api::Api>,
    tasks: JoinSet<Result<()>>,
    directory_worker: tokio::task::JoinHandle<Result<()>>,
    stop: CancellationToken,
}

impl MakaServer {
    pub async fn bind(options: MakaServerConfig) -> Result<(Self, ServerReady)> {
        Self::bind_with_control_relays(options, &[]).await
    }

    pub async fn bind_with_control_relays(
        options: MakaServerConfig,
        control_relays: &[Relay],
    ) -> Result<(Self, ServerReady)> {
        let api_connections = options.limits.api_connections.get();
        let webhook_queue = options.limits.webhook_queue.get();
        if api_connections > Semaphore::MAX_PERMITS || webhook_queue > Semaphore::MAX_PERMITS {
            return Err("Maka Server capacity exceeds the supported limit".into());
        }
        let stop = CancellationToken::new();
        if !options.web_origins.is_empty()
            && options.api_https.is_none()
            && !options.allow_insecure_http
        {
            return Err(
                "--web-origin requires an HTTPS control API listener (or --allow-insecure-http)"
                    .into(),
            );
        }
        if options
            .api_http
            .is_some_and(|addr| !addr.ip().is_loopback())
        {
            if !options.allow_insecure_http {
                return Err(
                    "the HTTP API must bind to loopback; use --api-https for remote access or pass --allow-insecure-http on a private encrypted network"
                        .into(),
                );
            }
            tracing::warn!(
                "Maka Server HTTP API is bound to a non-loopback address with --allow-insecure-http; ensure transport encryption (e.g. Tailscale/WireGuard) is in place"
            );
        }
        if options.quic.is_some() && options.relay_https.is_none() {
            return Err("Maka Server QUIC address discovery requires relay HTTPS".into());
        }
        if let Some(token) = options.admin_token.as_deref() {
            validate_bearer(token)?;
        }
        if options.relay_auth_token.is_some() && options.relay_https.is_none() {
            return Err("relay Bearer authentication requires relay HTTPS".into());
        }
        let relay_bind = options
            .relay_https
            .or(options.relay_http)
            .ok_or("Maka Server requires an HTTP or HTTPS relay listener")?;
        if relay_bind.ip().is_unspecified() && options.advertise_host.is_none() {
            return Err("a wildcard relay listener requires --advertise-host".into());
        }
        if options.api_http.is_none() && options.api_https.is_none() {
            return Err("Maka Server requires an HTTP or HTTPS API listener".into());
        }
        let tls = options.credentials.as_ref();
        let tls_used =
            options.api_https.is_some() || options.relay_https.is_some() || options.quic.is_some();
        if tls_used != tls.is_some() {
            return Err(
                "TLS credentials are required exactly when HTTPS or QUIC is enabled".into(),
            );
        }
        let api_tls = if options.api_https.is_some() {
            let mut config = tls
                .expect("validated TLS")
                .config(&[&rustls::version::TLS13, &rustls::version::TLS12])?;
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Some(TlsAcceptor::from(Arc::new(config)))
        } else {
            None
        };

        let http = bind(options.api_http).await?;
        let https = bind(options.api_https).await?;
        let api_http_addr = local_addr(&http)?;
        let api_https_addr = local_addr(&https)?;
        let api_addr = api_https_addr
            .or(api_http_addr)
            .expect("validated API listener");
        let api_advertise = options
            .advertise_host
            .as_deref()
            .filter(|_| api_https_addr.is_some() || options.allow_insecure_http);
        let api_url = url_at(api_addr, api_advertise, api_https_addr.is_some())?;
        let server_url =
            client::origin_with_policy(api_url.as_str(), options.allow_insecure_http)?.to_string();
        let mut server_urls = vec![server_url.clone()];
        if api_https_addr.is_some() || options.allow_insecure_http {
            for extra in &options.extra_advertise_hosts {
                let host = crate::network::validate_advertised_host(extra)?;
                let extra_url = url_at(api_addr, Some(&host), api_https_addr.is_some())?;
                let normalized =
                    client::origin_with_policy(extra_url.as_str(), options.allow_insecure_http)?
                        .to_string();
                if !server_urls.contains(&normalized) {
                    server_urls.push(normalized);
                }
            }
        }
        let web = if options.web_ui.is_some() || !options.web_origins.is_empty() {
            Some(Arc::new(api::web::Gateway::new(
                options.web_origins,
                options.web_limits,
                api_connections,
                stop.clone(),
            )?))
        } else {
            None
        };
        let cert_sha256 = tls.map(|tls| hex::encode(tls.cert_sha256()));
        let pin = cert_sha256.as_ref().filter(|_| options.publish_pin);
        let webhook = options.notify_webhook.map(api::Webhook::new).transpose()?;

        let make_route = |addr, quic_addr: Option<SocketAddr>| -> Result<RelayEndpoint> {
            let https = options.relay_https.is_some();
            let route = RelayEndpoint {
                url: url_at(addr, options.advertise_host.as_deref(), https)?.to_string(),
                quic_port: quic_addr.map(|addr| addr.port()),
                cert_sha256: pin.filter(|_| https).cloned(),
            };
            route.validate()?;
            Ok(route)
        };

        let relay = RelayServer::bind(
            options.relay_http,
            options.relay_https,
            options.quic,
            tls.filter(|_| options.relay_https.is_some()),
            options.relay_auth_token.as_deref(),
        )
        .await?;

        let builtin = matches!(options.updates, ServerUpdates::Builtin);
        let initialized = async {
            let addr = relay
                .https_addr()
                .or(relay.http_addr())
                .expect("bound relay listener");
            let relay_urls = vec![make_route(addr, relay.quic_addr())?];
            let state_dir = tokio::task::spawn_blocking(move || {
                maka_event_log::root::prepare_directory(&options.state_dir)
            })
            .await??;
            let control = if control_relays.is_empty() {
                None
            } else {
                let path = state_dir.join("server-control.ed25519");
                let identity =
                    tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(&path))
                        .await??;
                let peer = PeerEndpoint::bind_alpn(
                    &identity,
                    control_relays,
                    true,
                    vec![SERVER_API_ALPN.to_vec()],
                )
                .await?;
                let registered = if builtin {
                    control_relays
                        .iter()
                        .filter(|relay| relay.supports_control_grants())
                        .map(|relay| relay.public.clone())
                        .collect()
                } else {
                    peer.wait_for_relay().await?
                };
                Some((peer, registered))
            };
            let (store, worker, admin_token) =
                directory::Store::open(&state_dir, options.admin_token).await?;
            // Replay any crash-interrupted directory->mirror storage mutations before serving traffic.
            store.mirror.replay_pending_ops(&store).await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                relay_urls,
                control,
                store,
                worker,
                admin_token,
            ))
        }
        .await;
        let (relay_urls, control, store, directory_worker, admin_token) = match initialized {
            Ok(initialized) => initialized,
            Err(error) => {
                if let Err(shutdown) = relay.shutdown().await {
                    tracing::warn!(error = %shutdown, "could not shut down relay after startup failure");
                }
                return Err(error);
            }
        };
        let relay_primary_addr = relay
            .https_addr()
            .or(relay.http_addr())
            .expect("bound relay listener");
        let shares_host_surface = match (api_addr.ip(), relay_primary_addr.ip()) {
            (a, b) if a == b => true,
            (a, b) if a.is_unspecified() && b.is_unspecified() => true,
            (a, b) if a.is_loopback() && b.is_loopback() => true,
            _ => false,
        };
        let co_located_relay = shares_host_surface.then(|| api::CoLocatedRelay {
            https: relay.https_addr().is_some(),
            port: relay_primary_addr.port(),
            quic_port: relay.quic_addr().map(|addr| addr.port()),
            cert_sha256: pin.filter(|_| relay.https_addr().is_some()).cloned(),
        });
        let local_relay_url = if let Some(addr) = relay.http_addr() {
            let local_ip = if addr.ip().is_unspecified() {
                if addr.ip().is_ipv6() {
                    IpAddr::V6(Ipv6Addr::LOCALHOST)
                } else {
                    IpAddr::V4(Ipv4Addr::LOCALHOST)
                }
            } else {
                addr.ip()
            };
            if local_ip.is_loopback() {
                let local_addr = SocketAddr::new(local_ip, addr.port());
                Some(RelayEndpoint {
                    url: format!("http://{local_addr}/"),
                    quic_port: None,
                    cert_sha256: None,
                })
            } else {
                None
            }
        } else if let Some(addr) = relay.https_addr().filter(|addr| addr.ip().is_loopback()) {
            let advertise_is_loopback_or_none = options.advertise_host.is_none()
                || options
                    .advertise_host
                    .as_deref()
                    .and_then(|h| h.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                    .is_some_and(|ip| ip.is_loopback());
            if advertise_is_loopback_or_none {
                Some(RelayEndpoint {
                    url: format!("https://{addr}/"),
                    quic_port: relay.quic_addr().map(|a| a.port()),
                    cert_sha256: pin.cloned(),
                })
            } else {
                None
            }
        } else {
            None
        };
        let ready = ServerReady {
            api_http_addr,
            api_https_addr,
            relay_http_addr: relay.http_addr(),
            relay_https_addr: relay.https_addr(),
            quic_addr: relay.quic_addr(),
            cert_sha256: cert_sha256.clone(),
            server_url: server_url.clone(),
            server_urls: server_urls.clone(),
            relay_urls: relay_urls.clone(),
            control_peer_id: control.as_ref().map(|(peer, _)| peer.local_key.to_string()),
            control_relay_urls: control
                .as_ref()
                .map(|(_, registered)| registered.clone())
                .unwrap_or_default(),
            admin_token,
            web_url: options.web_ui.as_ref().map(|_| server_url.clone()),
        };
        let mut tasks = JoinSet::new();
        let notifications = webhook.map(|webhook| {
            let (send, receive) = mpsc::channel(webhook_queue);
            let stop = stop.clone();
            tasks.spawn(async move {
                let _ = stop.run_until_cancelled(webhook.serve(receive)).await;
                Ok(())
            });
            send
        });
        {
            // Periodically enforce server-side retention policy and reclaim large freelists.
            let sweep_store = store.clone();
            let sweep_stop = stop.clone();
            tasks.spawn(async move {
                const SWEEP_INTERVAL: Duration = Duration::from_secs(3600);
                const AUTO_COMPACT_MIN_BYTES: u64 = 4 * 1024 * 1024;
                loop {
                    tokio::select! {
                        () = sweep_stop.cancelled() => return Ok(()),
                        () = tokio::time::sleep(SWEEP_INTERVAL) => {}
                    }
                    if let Err(error) = sweep_store.mirror.replay_pending_ops(&sweep_store).await {
                        tracing::warn!(%error, "mirror pending ops replay failed during sweep");
                    }
                    let _ = sweep_store
                        .mirror
                        .with_directory_and_connection(
                            &sweep_store,
                            |db, now| {
                                let policy = directory::storage::get_global_policy(db)?;
                                let excluded = directory::storage::list_excluded_pairs(db)?;
                                Ok((policy, excluded, now))
                            },
                            |db, path, (policy, excluded, now)| {
                                if policy.retention_days.is_none()
                                    && !policy.exclude_archived
                                    && excluded.is_empty()
                                {
                                    return Ok(());
                                }
                                let mut removed_total = 0u64;
                                {
                                    let tx = db.transaction()?;
                                    let (pruned_sessions, _) = mirror::storage::prune_by_policy(
                                        &tx,
                                        policy.retention_days,
                                        policy.exclude_archived,
                                        now,
                                    )?;
                                    removed_total = removed_total.saturating_add(pruned_sessions);
                                    for (root_id, session_id) in &excluded {
                                        let (removed, _, _) = mirror::storage::delete_session(
                                            &tx, root_id, session_id,
                                        )?;
                                        removed_total = removed_total.saturating_add(removed);
                                    }
                                    tx.commit()?;
                                }
                                if removed_total > 0 {
                                    let (active, reclaimable) = mirror::storage::page_metrics(db)?;
                                    let total = active.saturating_add(reclaimable);
                                    if reclaimable >= AUTO_COMPACT_MIN_BYTES
                                        && reclaimable.saturating_mul(4) >= total
                                    {
                                        let _ = mirror::storage::best_effort_compact(db, path);
                                    }
                                }
                                Ok(())
                            },
                        )
                        .await;
                }
            });
        }
        let api = Arc::new(api::Api {
            limits: options.limits,
            store,
            notifications,
            web,
            public: Arc::new({
                let mut own_relay_routes = relay_urls.clone();
                if let Some(local) = &local_relay_url
                    && !own_relay_routes.contains(local)
                {
                    own_relay_routes.push(local.clone());
                }
                if let Some(co) = &co_located_relay {
                    for url_str in &server_urls {
                        if let Ok(parsed) = Url::parse(url_str)
                            && let Some(host) = parsed.host_str()
                            && let Some(route) = co.route_for_host(host.trim_matches(['[', ']']))
                            && !own_relay_routes.contains(&route)
                        {
                            own_relay_routes.push(route);
                        }
                    }
                }
                let control_relay_secrets = control_relays
                    .iter()
                    .filter(|relay| relay.supports_control_grants())
                    .filter_map(|relay| {
                        relay
                            .relay_secret()
                            .map(|secret| (relay.url().to_owned(), secret.clone()))
                    })
                    .collect();
                api::Public {
                    update: api::Update::new(options.version, options.updates, stop.clone()),
                    web_ui: options.web_ui,
                    builtin,
                    server_url,
                    server_urls,
                    cert_sha256: pin.filter(|_| api_https_addr.is_some()).cloned(),
                    relay_urls,
                    control_relay_urls: ready.control_relay_urls.clone(),
                    control_relay_secrets,
                    profile: control.as_ref().map(|(peer, _)| {
                        let routes = if builtin {
                            api::ControlProfile::Builtin
                        } else {
                            api::ControlProfile::Live {
                                endpoint: peer.endpoint.clone(),
                                relays: control_relays
                                    .iter()
                                    .filter(|relay| relay.supports_control_grants())
                                    .cloned()
                                    .collect(),
                            }
                        };
                        (peer.local_key.to_string(), routes)
                    }),
                    local_relay_url,
                    co_located_relay,
                    own_relay_routes,
                    relay_auth_token: options.relay_auth_token,
                }
            }),
        });
        if let Some((peer, _)) = control {
            let router = api::router((*api).clone(), true, api::ListenerScope::ControlRelay);
            tasks.spawn(serve_control(
                peer,
                router,
                stop.clone(),
                api_connections,
                api.web.is_some(),
            ));
        }
        if let Some(listener) = http {
            let allow_web_http = api.public.web_ui.is_some() || options.allow_insecure_http;
            let scope = if api_http_addr.is_some_and(|addr| addr.ip().is_loopback())
                && api_https_addr.is_some()
            {
                api::ListenerScope::LoopbackOnly
            } else {
                api::ListenerScope::External
            };
            let router = api::router((*api).clone(), allow_web_http, scope);
            if let Some(addr) = api_http_addr
                && addr.ip() == IpAddr::V4(Ipv4Addr::UNSPECIFIED)
                && let Some(v6_listener) = crate::network::bind_ipv6_companion(addr.port())
            {
                tasks.spawn(serve(
                    v6_listener,
                    None,
                    router.clone(),
                    stop.clone(),
                    api_connections,
                    allow_web_http && api.web.is_some(),
                ));
            }
            tasks.spawn(serve(
                listener,
                None,
                router,
                stop.clone(),
                api_connections,
                allow_web_http && api.web.is_some(),
            ));
        }
        if let Some(listener) = https {
            let router = api::router((*api).clone(), true, api::ListenerScope::External);
            if let Some(addr) = api_https_addr
                && addr.ip() == IpAddr::V4(Ipv4Addr::UNSPECIFIED)
                && let Some(v6_listener) = crate::network::bind_ipv6_companion(addr.port())
            {
                tasks.spawn(serve(
                    v6_listener,
                    api_tls.clone(),
                    router.clone(),
                    stop.clone(),
                    api_connections,
                    api.web.is_some(),
                ));
            }
            tasks.spawn(serve(
                listener,
                api_tls,
                router,
                stop.clone(),
                api_connections,
                api.web.is_some(),
            ));
        }
        Ok((
            Self {
                relay,
                api,
                tasks,
                directory_worker,
                stop,
            },
            ready,
        ))
    }

    /// Cloneable in-process handle for minting invitations on the owned server
    /// without exposing the admin token over the network.
    pub fn inviter(&self) -> MakaServerInviter {
        MakaServerInviter {
            api: Arc::downgrade(&self.api),
        }
    }

    /// Bootstrap the optional co-located Host from the process that owns the server.
    pub async fn join_local_host(
        &self,
        identity: &DeviceIdentity,
        root_id: RegisteredRootId,
        name: String,
    ) -> Result<HostJoined> {
        let invite = self
            .api
            .invite(
                None,
                InviteRequest {
                    role: InviteRole::Host,
                    label: None,
                    ttl_secs: 60,
                    max_uses: 1,
                    control: false,
                },
            )
            .await?;
        let request = client::host_join_request(&invite.token, identity, root_id, name)?;
        Ok(self.api.join_local_host(&invite.token, request).await?)
    }

    pub async fn join(&mut self) -> Result<()> {
        tokio::select! {
            result = self.relay.join() => result,
            Some(result) = self.tasks.join_next() => result?,
        }
    }

    pub async fn shutdown(mut self) -> Result<()> {
        self.stop.cancel();
        let mut result = Ok(());
        while let Some(task) = self.tasks.join_next().await {
            result = result.and(task.map_err(Into::into).and_then(|result| result));
        }
        if let Some(web) = &self.api.web {
            web.shutdown().await;
        }
        drop(self.api);
        let directory = self
            .directory_worker
            .await
            .map_err(Into::into)
            .and_then(|result| result);
        result.and(directory).and(self.relay.shutdown().await)
    }
}

async fn bind(address: Option<SocketAddr>) -> Result<Option<TcpListener>> {
    match address {
        Some(address) => Ok(Some(TcpListener::bind(address).await?)),
        None => Ok(None),
    }
}

fn local_addr(listener: &Option<TcpListener>) -> std::io::Result<Option<SocketAddr>> {
    listener.as_ref().map(TcpListener::local_addr).transpose()
}

fn url_at(address: SocketAddr, advertise_host: Option<&str>, https: bool) -> Result<Url> {
    let scheme = if https { "https" } else { "http" };
    let mut url = Url::parse(&format!("{scheme}://{address}/"))?;
    if let Some(host) = advertise_host {
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            url.set_ip_host(ip)
                .map_err(|()| "invalid advertise IP host")?;
        } else {
            url.set_host(Some(host))?;
        }
    }
    let unspecified = matches!(
        url.host(),
        Some(url::Host::Ipv4(ip)) if ip.is_unspecified()
    ) || matches!(
        url.host(),
        Some(url::Host::Ipv6(ip)) if ip.is_unspecified()
    );
    if url.host().is_none() || unspecified {
        return Err("a wildcard listener requires a public hostname or IP".into());
    }
    Ok(url)
}

async fn serve(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    router: Router,
    stop: CancellationToken,
    api_connections: usize,
    upgrades: bool,
) -> Result<()> {
    let permits = Arc::new(Semaphore::new(api_connections));
    let mut connections = JoinSet::new();
    let result = loop {
        tokio::select! {
            () = stop.cancelled() => break Ok(()),
            Some(result) = connections.join_next() => {
                if let Err(error) = result {
                    tracing::warn!(%error, "Maka Server API connection task failed");
                }
            }
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        tracing::warn!(%error, "Maka Server API accept failed");
                        tokio::select! {
                            () = stop.cancelled() => break Ok(()),
                            () = tokio::time::sleep(Duration::from_millis(250)) => {}
                        }
                        continue;
                    }
                };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                let router = router.clone();
                let tls = tls.clone();
                connections.spawn(async move {
                    let _permit = permit;
                    if let Some(tls) = tls {
                        match tokio::time::timeout(Duration::from_secs(5), tls.accept(stream)).await {
                            Ok(Ok(stream)) => serve_http(stream, router, upgrades).await,
                            Ok(Err(error)) => tracing::debug!(%error, "Maka Server API TLS handshake failed"),
                            Err(error) => tracing::debug!(%error, "Maka Server API TLS handshake timed out"),
                        }
                    } else {
                        serve_http(stream, router, upgrades).await;
                    }
                });
            }
        }
    };
    connections.shutdown().await;
    result
}

async fn serve_control(
    peer: PeerEndpoint,
    router: Router,
    stop: CancellationToken,
    limit: usize,
    upgrades: bool,
) -> Result<()> {
    let permits = Arc::new(Semaphore::new(limit));
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            Some(result) = connections.join_next() => result?,
            incoming = peer.accept() => {
                let Some(incoming) = incoming else { break };
                if connections.len() >= limit {
                    incoming.refuse();
                    continue;
                }
                connections.spawn(serve_control_connection(incoming, router.clone(), permits.clone(), upgrades));
            }
        }
    }
    connections.shutdown().await;
    peer.close().await;
    Ok(())
}

async fn serve_control_connection(
    incoming: iroh::endpoint::Incoming,
    router: Router,
    permits: Arc<Semaphore>,
    upgrades: bool,
) {
    let conn = match incoming.await {
        Ok(conn) => conn,
        Err(error) => {
            tracing::debug!(%error, "Maka Server control handshake failed");
            return;
        }
    };
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            Some(result) = streams.join_next() => {
                if let Err(error) = result {
                    tracing::warn!(%error, "Maka Server API stream task failed");
                }
            }
            stream = conn.accept_bi() => {
                let Ok((send, recv)) = stream else { break };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                let router = router.clone();
                streams.spawn(async move {
                    let _permit = permit;
                    serve_http(tokio::io::join(recv, send), router, upgrades).await;
                });
            }
        }
    }
}

async fn serve_http(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    router: Router,
    upgrades: bool,
) {
    let service = TowerToHyperService::new(router);
    let mut builder = http1::Builder::new();
    let connection = builder
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .serve_connection(TokioIo::new(stream), service);
    let result = if upgrades {
        connection.with_upgrades().await
    } else {
        connection.await
    };
    if let Err(error) = result {
        tracing::debug!(%error, "Maka Server API connection closed");
    }
}
