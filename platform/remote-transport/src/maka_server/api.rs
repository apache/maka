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

use super::{
    MakaServerLimits,
    directory::{self, Error, HostJoinMode, Store, TokenHash},
    wire::*,
};
use crate::{Result, network::validate_advertised_host, peer::validate_bearer};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{AUTHORIZATION, CONNECTION, HOST},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use maka_remote_pairing::RelayEndpoint;
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::sync::mpsc;

mod config;
mod mirror;
mod storage;
mod update;
pub(super) use update::Update;
pub(super) mod web;

#[derive(Clone)]
pub(super) struct Api {
    pub(super) limits: MakaServerLimits,
    pub(super) store: Store,
    pub(super) public: Arc<Public>,
    pub(super) web: Option<Arc<web::Gateway>>,
    pub(super) notifications: Option<mpsc::Sender<Notification>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListenerScope {
    LoopbackOnly,
    External,
    ControlRelay,
}

#[derive(Clone)]
pub(super) struct CoLocatedRelay {
    pub(super) https: bool,
    pub(super) port: u16,
    pub(super) quic_port: Option<u16>,
    pub(super) cert_sha256: Option<String>,
}

impl CoLocatedRelay {
    pub(super) fn route_for_host(&self, host: &str) -> Option<RelayEndpoint> {
        let scheme = if self.https { "https" } else { "http" };
        let formatted = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let route = RelayEndpoint {
            url: format!("{scheme}://{formatted}:{}/", self.port),
            quic_port: self.quic_port,
            cert_sha256: self.cert_sha256.clone(),
        };
        route.validate().ok()?;
        Some(route)
    }
}

pub(super) enum ControlProfile {
    Builtin,
    Live {
        endpoint: iroh::Endpoint,
        open_relays: Vec<crate::Relay>,
    },
}

pub(super) struct Public {
    pub(super) update: Update,
    pub(super) web_ui: Option<&'static [WebAsset]>,
    pub(super) server_url: String,
    pub(super) server_urls: Vec<String>,
    pub(super) cert_sha256: Option<String>,
    pub(super) relay_urls: Vec<RelayEndpoint>,
    pub(super) control_relay_urls: Vec<RelayEndpoint>,
    pub(super) profile: Option<(String, ControlProfile)>,
    pub(super) local_relay_url: Option<RelayEndpoint>,
    pub(super) co_located_relay: Option<CoLocatedRelay>,
    /// All known relay routes belonging to this server's own co-located relay (canonical,
    /// loopback, and every advertised host in `server_urls`) so a Host roaming between channels
    /// has its prior channel's relay normalized immediately on the very first heartbeat.
    pub(super) own_relay_routes: Vec<RelayEndpoint>,
    pub(super) relay_auth_token: Option<String>,
}

impl Public {
    fn invite_profile(&self) -> Option<crate::ServerProfile> {
        use iroh::Watcher as _;
        let (peer_id, profile) = self.profile.as_ref()?;
        let control_relays = match profile {
            ControlProfile::Builtin => self.control_relay_urls.clone(),
            ControlProfile::Live {
                endpoint,
                open_relays,
            } => endpoint
                .home_relay_status()
                .get()
                .iter()
                .filter(|status| status.is_connected())
                .filter_map(|status| {
                    open_relays
                        .iter()
                        .find(|relay| relay.matches_relay_url(status.url()))
                        .map(|relay| relay.public.clone())
                })
                .collect(),
        };
        (!control_relays.is_empty()).then(|| crate::ServerProfile {
            control_peer_id: peer_id.clone(),
            control_relays,
        })
    }

    pub(super) fn caller_relay_urls(
        &self,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
    ) -> Vec<RelayEndpoint> {
        let host = headers.and_then(parse_request_host);
        let is_loopback = scope == ListenerScope::LoopbackOnly
            || host.as_deref().is_some_and(is_loopback_host_str);
        if !self.control_relay_urls.is_empty() {
            if scope == ListenerScope::ControlRelay || is_loopback {
                return self.control_relay_urls.clone();
            }
            let remote: Vec<_> = self
                .control_relay_urls
                .iter()
                .filter(|route| !is_loopback_relay_url(route))
                .cloned()
                .collect();
            if !remote.is_empty() {
                return remote;
            }
        }
        if is_loopback {
            if let Some(local) = &self.local_relay_url {
                return vec![local.clone()];
            }
            return self.relay_urls.clone();
        }
        if let Some(host) = host.as_deref()
            && let Some(co) = &self.co_located_relay
            && let Some(route) = co.route_for_host(host)
        {
            return vec![route];
        }
        self.relay_urls.clone()
    }

    pub(super) fn uses_control_relays(&self, caller_relays: &[RelayEndpoint]) -> bool {
        !caller_relays.is_empty()
            && caller_relays
                .iter()
                .all(|route| self.control_relay_urls.contains(route))
    }

    pub(super) fn caller_relay_auth_token(
        &self,
        caller_relays: &[RelayEndpoint],
    ) -> Option<String> {
        if self.uses_control_relays(caller_relays) {
            None
        } else {
            self.relay_auth_token.clone()
        }
    }

    pub(super) fn normalize_host_relay_urls(
        &self,
        routes: Vec<RelayEndpoint>,
        caller_relays: &[RelayEndpoint],
    ) -> Vec<RelayEndpoint> {
        let caller_uses_control = self.uses_control_relays(caller_relays);
        let mut normalized = Vec::with_capacity(routes.len());
        for route in routes {
            let is_own = !self.control_relay_urls.contains(&route)
                && (self.local_relay_url.as_ref() == Some(&route)
                    || self.relay_urls.contains(&route)
                    || self.own_relay_routes.contains(&route)
                    || (!caller_uses_control && caller_relays.contains(&route)));
            if is_own {
                for canonical in &self.relay_urls {
                    if !normalized.contains(canonical) {
                        normalized.push(canonical.clone());
                    }
                }
            } else if !normalized.contains(&route) {
                normalized.push(route);
            }
        }
        normalized
    }

    pub(super) fn project_directory(
        &self,
        snapshot: &mut ServerDirectorySnapshot,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
        caller_relays: &[RelayEndpoint],
    ) {
        let is_loopback = scope == ListenerScope::LoopbackOnly
            || headers
                .and_then(parse_request_host)
                .as_deref()
                .is_some_and(is_loopback_host_str);
        let drop_loopback_control = scope == ListenerScope::External && !is_loopback;
        let replace_own = !caller_relays.is_empty() && !self.uses_control_relays(caller_relays);
        if !drop_loopback_control && !replace_own {
            return;
        }
        for host in &mut snapshot.hosts {
            let mut projected = Vec::with_capacity(host.relay_urls.len());
            for route in &host.relay_urls {
                if drop_loopback_control
                    && self.control_relay_urls.contains(route)
                    && is_loopback_relay_url(route)
                {
                    continue;
                }
                if replace_own && self.relay_urls.contains(route) {
                    for candidate in caller_relays {
                        if !projected.contains(candidate) {
                            projected.push(candidate.clone());
                        }
                    }
                } else if !projected.contains(route) {
                    projected.push(route.clone());
                }
            }
            host.relay_urls = projected;
        }
    }
}

fn is_loopback_host_str(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn is_loopback_relay_url(route: &RelayEndpoint) -> bool {
    url::Url::parse(&route.url)
        .ok()
        .and_then(|url| {
            url.host_str()
                .map(|host| is_loopback_host_str(host.trim_matches(['[', ']'])))
        })
        .unwrap_or(false)
}

fn parse_request_host(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(HOST)?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    let host_part = if let Some(rest) = raw.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']')?;
        if !tail.is_empty() {
            let port = tail.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        addr
    } else if let Some((host, port)) = raw.rsplit_once(':') {
        if host.contains(':') || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        host
    } else {
        raw
    };
    validate_advertised_host(host_part).ok()
}

struct TimedJson<T>(T);

impl<S, T> FromRequest<S> for TimedJson<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> std::result::Result<Self, Response> {
        match tokio::time::timeout(
            Duration::from_secs(5),
            Json::<T>::from_request(request, state),
        )
        .await
        {
            Ok(Ok(Json(value))) => Ok(Self(value)),
            Ok(Err(error)) => Err(error.into_response()),
            Err(_) => Err((
                StatusCode::REQUEST_TIMEOUT,
                [(CONNECTION, "close")],
                "request body deadline exceeded",
            )
                .into_response()),
        }
    }
}

type ApiResult<T> = std::result::Result<T, Error>;

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Unauthorized | Self::WebTicket => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Invalid(_) => StatusCode::BAD_REQUEST,
            Self::Conflict(_) | Self::ConfigConflict { .. } => StatusCode::CONFLICT,
            Self::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal(error) => {
                tracing::error!(%error, "Maka Server operation failed");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let mut body = serde_json::json!({"error": self.to_string()});
        if let Self::ConfigConflict { actual } = self {
            body["actualRevision"] = actual.into();
        }
        (status, Json(body)).into_response()
    }
}

fn bearer(headers: &HeaderMap) -> ApiResult<&str> {
    let (scheme, token) = headers
        .get(AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.split_once(' '))
        .ok_or(Error::Unauthorized)?;
    if !scheme.eq_ignore_ascii_case("bearer") || validate_bearer(token).is_err() {
        return Err(Error::Unauthorized);
    }
    Ok(token)
}

pub(super) fn router(api: Api, https: bool, scope: ListenerScope) -> Router {
    let router = Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/server/update", post(update::handle))
        .route("/api/v1/whoami", get(whoami))
        .route("/api/v1/invites", post(invite))
        .route("/api/v1/hosts/join", post(host_join))
        .route("/api/v1/hosts/heartbeat", post(heartbeat))
        .route("/api/v1/hosts/revoke", post(revoke_host))
        .route("/api/v1/hosts/check-device", post(check_host_device))
        .route("/api/v1/devices/join", post(device_join))
        .route("/api/v1/directory", get(directory))
        .route("/api/v1/devices/revoke", post(revoke_device))
        .route("/api/v1/notify", post(notify))
        .route("/api/v1/hosts/offline", post(offline))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .merge(mirror::router())
        .merge(config::router())
        .merge(storage::router());
    let web_ui = api.public.web_ui;
    let mount_web = https || web_ui.is_some();
    let router = match api.web.as_ref().filter(|_| mount_web) {
        Some(gateway) => web::router(router, gateway.clone(), web_ui).with_state(api),
        None => router.with_state(api),
    };
    router.layer(Extension(scope))
}

async fn whoami(State(api): State<Api>, headers: HeaderMap) -> ApiResult<Json<WhoAmI>> {
    let token = TokenHash::new(bearer(&headers)?);
    let (role, peer_id, display_name) = api
        .store
        .transaction(move |db, _| directory::web::whoami(db, token))
        .await?;
    Ok(Json(WhoAmI {
        server: api.public.web_ui.as_ref().map(|_| api.public.update.info()),
        role,
        peer_id,
        display_name,
        server_url: api.public.server_url.clone(),
        cert_sha256: api.public.cert_sha256.clone(),
        web_gateway: api.web.is_some(),
    }))
}

async fn offline(State(api): State<Api>, headers: HeaderMap) -> ApiResult<StatusCode> {
    let token = TokenHash::new(bearer(&headers)?);
    api.store
        .transaction(move |db, _| directory::offline(db, token))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn health(
    State(api): State<Api>,
    Extension(scope): Extension<ListenerScope>,
    headers: HeaderMap,
) -> ApiResult<Json<Health>> {
    let directory_revision = api
        .store
        .transaction(|db, _| Ok(directory::revision(db)?))
        .await?;
    let relay_urls = api.public.caller_relay_urls(scope, Some(&headers));
    Ok(Json(Health {
        ok: true,
        directory_revision,
        relay_urls,
        server_urls: api.public.server_urls.clone(),
    }))
}

async fn invite(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<InviteRequest>,
) -> ApiResult<Json<Invite>> {
    let admin = TokenHash::new(bearer(&headers)?);
    Ok(Json(api.invite(Some(admin), request).await?))
}

async fn host_join(
    State(api): State<Api>,
    Extension(scope): Extension<ListenerScope>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<HostJoinRequest>,
) -> ApiResult<Json<HostJoined>> {
    Ok(Json(
        api.join_host(bearer(&headers)?, request, scope, Some(&headers))
            .await?,
    ))
}

async fn device_join(
    State(api): State<Api>,
    Extension(scope): Extension<ListenerScope>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<DeviceJoinRequest>,
) -> ApiResult<Json<DeviceJoined>> {
    let invite = bearer(&headers)?;
    let device_token = Enrollment::Device
        .token(&request.peer_id, invite, &request.proof)
        .map_err(|_| Error::Unauthorized)?;
    let member = TokenHash::new(&device_token);
    let invite = TokenHash::new(invite);
    let public = api.public.clone();
    let caller_relays = public.caller_relay_urls(scope, Some(&headers));
    let relay_auth_token = public.caller_relay_auth_token(&caller_relays);
    let mut directory = api
        .store
        .transaction(move |db, now| {
            directory::join_device(db, request, invite, member, now)?;
            directory::snapshot(db, None, now, relay_auth_token)
        })
        .await?;
    api.public
        .project_directory(&mut directory, scope, Some(&headers), &caller_relays);
    Ok(Json(DeviceJoined {
        device_token,
        directory,
    }))
}

async fn heartbeat(
    State(api): State<Api>,
    Extension(scope): Extension<ListenerScope>,
    headers: HeaderMap,
    TimedJson(mut request): TimedJson<HeartbeatRequest>,
) -> ApiResult<Json<Heartbeat>> {
    let token = TokenHash::new(bearer(&headers)?);
    for route in &request.relay_urls {
        route
            .validate()
            .map_err(|_| Error::Invalid("invalid Host relay route"))?;
    }
    let caller_relays = api.public.caller_relay_urls(scope, Some(&headers));
    let relay_auth_token = api.public.caller_relay_auth_token(&caller_relays);
    request.relay_urls = api
        .public
        .normalize_host_relay_urls(request.relay_urls, &caller_relays);
    let mut heartbeat = api
        .store
        .transaction(move |db, now| {
            directory::heartbeat(db, token, request, now, caller_relays, relay_auth_token)
        })
        .await?;
    heartbeat.web_gateway = api.web.is_some();
    heartbeat.server_urls = api.public.server_urls.clone();
    Ok(Json(heartbeat))
}

async fn directory(
    State(api): State<Api>,
    Extension(scope): Extension<ListenerScope>,
    headers: HeaderMap,
) -> ApiResult<Json<ServerDirectorySnapshot>> {
    let token = TokenHash::new(bearer(&headers)?);
    let public = api.public.clone();
    let caller_relays = public.caller_relay_urls(scope, Some(&headers));
    let relay_auth_token = public.caller_relay_auth_token(&caller_relays);
    let mut snapshot = api
        .store
        .transaction(move |db, now| directory::snapshot(db, Some(token), now, relay_auth_token))
        .await?;
    api.public
        .project_directory(&mut snapshot, scope, Some(&headers), &caller_relays);
    Ok(Json(snapshot))
}

async fn check_host_device(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<CheckHostDeviceRequest>,
) -> ApiResult<Json<bool>> {
    let token = TokenHash::new(bearer(&headers)?);
    let allowed = api
        .store
        .transaction(move |db, _| directory::check_host_device(db, token, request))
        .await?;
    Ok(Json(allowed))
}

async fn revoke_host(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<RevokeHostRequest>,
) -> ApiResult<Json<Revoked>> {
    let token = TokenHash::new(bearer(&headers)?);
    let web = api.web;
    let purge_mirror = request.purge_mirror;
    let root_for_mirror = request.root_id.clone();
    // Single lock order (mirror permit -> directory tx -> mirror op): finishes any previously
    // admitted mirror write, enforces Admin authority BEFORE side effects when purge_mirror=true,
    // and purges mirror rows atomically without TOCTOU races.
    let revoked = api
        .store
        .mirror
        .with_directory_outbox_and_connection(
            &api.store,
            move |db, now| {
                if purge_mirror {
                    directory::storage::require_admin(db, token)?;
                }
                let root = request.root_id.clone();
                let revoked = directory::revoke_host(db, token, request, now)?;
                if let Some(gateway) = web {
                    gateway.disconnect_host(&root);
                }
                let op_ids = if purge_mirror {
                    directory::storage::clear_host_policy_and_exclusions(db, root.as_str())?;
                    vec![directory::storage::enqueue_pending_op(
                        db,
                        directory::storage::PendingMirrorOpKind::DeleteRoot,
                        Some(root.as_str()),
                        None,
                        now,
                    )?]
                } else {
                    Vec::new()
                };
                Ok((revoked, op_ids))
            },
            move |db, path, revoked, op_ids| {
                if !purge_mirror {
                    return Ok(revoked);
                }
                let (removed_roots, removed_sessions, _) = {
                    let tx = db.transaction()?;
                    for &op_id in op_ids {
                        let _ = super::mirror::storage::claim_pending_op(&tx, op_id)?;
                    }
                    let purged = super::mirror::storage::purge_root(&tx, root_for_mirror.as_str())?;
                    tx.commit()?;
                    purged
                };
                if removed_roots > 0 || removed_sessions > 0 {
                    let _ = super::mirror::storage::best_effort_compact(db, path);
                }
                Ok(revoked)
            },
        )
        .await?;
    Ok(Json(revoked))
}

async fn revoke_device(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<RevokeDeviceRequest>,
) -> ApiResult<Json<Revoked>> {
    let token = TokenHash::new(bearer(&headers)?);
    Ok(Json(
        api.store
            .transaction(move |db, now| directory::revoke_device(db, token, request, now))
            .await?,
    ))
}

async fn notify(
    State(api): State<Api>,
    headers: HeaderMap,
    TimedJson(notification): TimedJson<Notification>,
) -> ApiResult<StatusCode> {
    let token = TokenHash::new(bearer(&headers)?);
    api.store
        .transaction(move |db, _| directory::require_host(db, token))
        .await?;
    let queue = api
        .notifications
        .ok_or(Error::Unavailable("notification webhook is not configured"))?;
    queue.try_send(notification).map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => Error::Unavailable("notification queue is full"),
        mpsc::error::TrySendError::Closed(_) => {
            Error::Unavailable("notification worker is unavailable")
        }
    })?;
    Ok(StatusCode::ACCEPTED)
}

impl Api {
    pub(super) async fn invite(
        &self,
        admin: Option<TokenHash>,
        request: InviteRequest,
    ) -> ApiResult<Invite> {
        let (role, max_uses) = (request.role, request.max_uses);
        let (token, expires_at_ms) = self
            .store
            .transaction(move |db, now| directory::invite(db, admin, request, now))
            .await?;
        Ok(Invite {
            profile: self.public.invite_profile(),
            server_url: self.public.server_url.clone(),
            server_urls: self.public.server_urls.clone(),
            cert_sha256: self.public.cert_sha256.clone(),
            token,
            role,
            expires_at_ms,
            max_uses,
        })
    }

    pub(super) async fn join_host(
        &self,
        invite: &str,
        request: HostJoinRequest,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
    ) -> ApiResult<HostJoined> {
        self.join_host_inner(invite, request, HostJoinMode::Invited, scope, headers)
            .await
    }

    pub(super) async fn join_local_host(
        &self,
        invite: &str,
        request: HostJoinRequest,
    ) -> ApiResult<HostJoined> {
        self.join_host_inner(
            invite,
            request,
            HostJoinMode::BuiltinLocal,
            ListenerScope::LoopbackOnly,
            None,
        )
        .await
    }

    async fn join_host_inner(
        &self,
        invite: &str,
        mut request: HostJoinRequest,
        mode: HostJoinMode,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
    ) -> ApiResult<HostJoined> {
        let host_token = Enrollment::Host(&request.root_id)
            .token(&request.peer_id, invite, &request.proof)
            .map_err(|_| Error::Unauthorized)?;
        let member = TokenHash::new(&host_token);
        let companion = match request.device.take() {
            Some(dev) => {
                let dev_token = Enrollment::Device
                    .token(&dev.peer_id, invite, &dev.proof)
                    .map_err(|_| Error::Unauthorized)?;
                let dev_hash = TokenHash::new(&dev_token);
                Some((dev, dev_hash, dev_token))
            }
            None => None,
        };
        let dev_token_out = companion.as_ref().map(|(_, _, t)| t.clone());
        let companion_for_db = companion.map(|(dev, hash, _)| (dev, hash));
        let invite = TokenHash::new(invite);
        let public = self.public.clone();
        let caller_relays = public.caller_relay_urls(scope, headers);
        let relay_auth_token = public.caller_relay_auth_token(&caller_relays);
        let join_relays = if public.uses_control_relays(&caller_relays) {
            caller_relays.clone()
        } else {
            public.relay_urls.clone()
        };
        let mut directory = self
            .store
            .transaction(move |db, now| {
                directory::join_host(
                    db,
                    directory::HostJoinParams {
                        request,
                        invite,
                        member,
                        companion: companion_for_db,
                        relays: &join_relays,
                        now,
                        mode,
                    },
                )?;
                directory::snapshot(db, None, now, relay_auth_token)
            })
            .await?;
        self.public
            .project_directory(&mut directory, scope, headers, &caller_relays);
        let device = dev_token_out.map(|device_token| DeviceJoined {
            device_token,
            directory: directory.clone(),
        });
        Ok(HostJoined {
            host_token,
            directory,
            relay_urls: caller_relays,
            server_urls: self.public.server_urls.clone(),
            device,
        })
    }
}

pub(super) struct Webhook {
    client: reqwest::Client,
    url: reqwest::Url,
}

impl Webhook {
    pub(super) fn new(url: reqwest::Url) -> Result<Self> {
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err("notification webhook must be an HTTP(S) URL".into());
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?;
        Ok(Self { client, url })
    }

    pub(super) async fn serve(self, mut queue: mpsc::Receiver<Notification>) {
        while let Some(notification) = queue.recv().await {
            let outcome = self
                .client
                .post(self.url.clone())
                .json(&notification)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status);
            match outcome {
                Ok(response) if response.status().is_success() => {}
                Ok(response) => {
                    tracing::warn!(status = %response.status(), "Maka Server webhook rejected notification")
                }
                Err(error) => {
                    tracing::warn!(error = %error.without_url(), "Maka Server webhook delivery failed")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maka_server::{RegisteredRootId, ServerPeerId, ServerUpdates};
    use axum::http::HeaderValue;
    use maka_remote_pairing::directory::ServerHostEntry;
    use tokio_util::sync::CancellationToken;

    fn ep(url: &str) -> RelayEndpoint {
        RelayEndpoint {
            url: url.into(),
            quic_port: None,
            cert_sha256: None,
        }
    }

    #[test]
    fn mixed_control_relays_strip_loopback_for_external_callers() {
        let loopback = ep("http://127.0.0.1:4444/");
        let public_relay = ep("https://relay.example.com/");
        let co_located = ep("https://vpn.maka.test:3340/");
        let public = Public {
            update: Update::new(
                "0.1.0".into(),
                ServerUpdates::Development,
                CancellationToken::new(),
            ),
            web_ui: None,
            server_url: "https://vpn.maka.test:3341/".into(),
            server_urls: vec!["https://vpn.maka.test:3341/".into()],
            cert_sha256: None,
            relay_urls: vec![co_located.clone()],
            control_relay_urls: vec![loopback.clone(), public_relay.clone()],
            profile: None,
            local_relay_url: Some(ep("http://127.0.0.1:3340/")),
            co_located_relay: None,
            own_relay_routes: vec![co_located.clone()],
            relay_auth_token: Some("co-located-secret".into()),
        };

        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static("vpn.maka.test:3341"));
        let caller_relays = public.caller_relay_urls(ListenerScope::External, Some(&headers));
        assert_eq!(caller_relays, vec![public_relay.clone()]);
        assert_eq!(public.caller_relay_auth_token(&caller_relays), None);

        let mut snapshot = ServerDirectorySnapshot {
            directory_revision: 1,
            relay_auth_token: None,
            hosts: vec![ServerHostEntry {
                root_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .parse::<RegisteredRootId>()
                    .unwrap(),
                peer_id: ServerPeerId::try_from(
                    maka_remote_pairing::DeviceIdentity::generate()
                        .unwrap()
                        .public_key()
                        .to_string(),
                )
                .unwrap(),
                display_name: "Local".into(),
                relay_urls: vec![loopback.clone(), public_relay.clone()],
                capabilities: vec![],
                last_heartbeat_at_ms: Some(1),
                authorization_id: None,
                joined_at_ms: 1,
                revoked_at_ms: None,
                revision: 1,
                online: true,
            }],
            devices: vec![],
            revoked_peers: vec![],
            revoked_hosts: vec![],
        };
        public.project_directory(
            &mut snapshot,
            ListenerScope::External,
            Some(&headers),
            &caller_relays,
        );
        assert_eq!(snapshot.hosts[0].relay_urls, vec![public_relay]);
    }
}
