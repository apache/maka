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
use maka_remote_pairing::{
    FLEET_GRANT_BUCKET_SECS, FLEET_GRANT_MIN_TTL_SECS, ROOM_INVITE_GRANT_MAX_TTL_SECS,
    ROOM_MEMBER_GRANT_BUCKET_SECS, ROOM_MEMBER_GRANT_MIN_TTL_SECS, RelayEndpoint, RelayGrantScope,
    RelaySecret, bucketed_rolling_exp, parse_peer_id,
};
use std::{collections::BTreeMap, net::IpAddr, sync::Arc, time::Duration};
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

pub(super) fn fleet_grant_exp_unix_secs(now_ms: u64) -> u64 {
    bucketed_rolling_exp(
        now_ms / 1000,
        FLEET_GRANT_MIN_TTL_SECS,
        FLEET_GRANT_BUCKET_SECS,
    )
}

fn room_member_grant_exp_unix_secs(now_ms: u64) -> u64 {
    bucketed_rolling_exp(
        now_ms / 1000,
        ROOM_MEMBER_GRANT_MIN_TTL_SECS,
        ROOM_MEMBER_GRANT_BUCKET_SECS,
    )
}

pub(super) enum ControlProfile {
    Builtin,
    Live {
        endpoint: iroh::Endpoint,
        relays: Vec<crate::Relay>,
    },
}

pub(super) struct Public {
    pub(super) update: Update,
    pub(super) web_ui: Option<&'static [WebAsset]>,
    pub(super) builtin: bool,
    pub(super) server_url: String,
    pub(super) server_urls: Vec<String>,
    pub(super) cert_sha256: Option<String>,
    pub(super) relay_urls: Vec<RelayEndpoint>,
    pub(super) control_relay_urls: Vec<RelayEndpoint>,
    pub(super) control_relay_secrets: BTreeMap<String, RelaySecret>,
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
    fn control_secret(&self, url: &str) -> Option<&RelaySecret> {
        if let Some(secret) = self.control_relay_secrets.get(url) {
            return Some(secret);
        }
        let target = reqwest::Url::parse(url).ok()?;
        self.control_relay_secrets.iter().find_map(|(key, secret)| {
            reqwest::Url::parse(key)
                .ok()
                .filter(|parsed| *parsed == target)
                .map(|_| secret)
        })
    }

    /// All control relays configured on this server (Single Source of Truth for grant minting
    /// and route classification, even if a multi-relay standalone server fails over after startup).
    fn configured_control_relays(&self) -> Vec<RelayEndpoint> {
        match self.profile.as_ref().map(|(_, p)| p) {
            Some(ControlProfile::Live { relays, .. }) if !relays.is_empty() => {
                relays.iter().map(|relay| relay.public.clone()).collect()
            }
            _ => self.control_relay_urls.clone(),
        }
    }

    /// Currently active control relays advertised in invites and heartbeats.
    fn active_control_relays(&self) -> Vec<RelayEndpoint> {
        use iroh::Watcher as _;
        match self.profile.as_ref().map(|(_, p)| p) {
            Some(ControlProfile::Live { endpoint, relays }) => {
                let connected: Vec<RelayEndpoint> = endpoint
                    .home_relay_status()
                    .get()
                    .iter()
                    .filter(|status| status.is_connected())
                    .filter_map(|status| {
                        relays
                            .iter()
                            .find(|relay| relay.matches_relay_url(status.url()))
                            .map(|relay| relay.public.clone())
                    })
                    .collect();
                if !connected.is_empty() {
                    connected
                } else {
                    relays.iter().map(|relay| relay.public.clone()).collect()
                }
            }
            _ => self.control_relay_urls.clone(),
        }
    }

    fn is_configured_control_relay(&self, route: &RelayEndpoint) -> bool {
        match self.profile.as_ref().map(|(_, p)| p) {
            Some(ControlProfile::Live { relays, .. }) if !relays.is_empty() => {
                relays.iter().any(|relay| &relay.public == route)
            }
            _ => self.control_relay_urls.contains(route),
        }
    }

    fn invite_profile(&self, expires_at_ms: u64) -> Option<crate::ServerProfile> {
        let (peer_id, _) = self.profile.as_ref()?;
        let control_relays = self.active_control_relays();
        if control_relays.is_empty() {
            return None;
        }
        let exp_unix_secs = expires_at_ms.div_ceil(1000).max(1);
        let mut relay_grants = BTreeMap::new();
        for route in &control_relays {
            if let Some(secret) = self.control_secret(&route.url)
                && let Ok(token) =
                    secret.mint_grant(RelayGrantScope::ServerJoin, None, exp_unix_secs)
            {
                relay_grants.insert(route.url.clone(), token);
            }
        }
        Some(crate::ServerProfile {
            control_peer_id: peer_id.clone(),
            control_relays,
            relay_grants,
        })
    }

    fn visible_control_relays(
        &self,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
    ) -> Vec<RelayEndpoint> {
        let host = headers.and_then(parse_request_host);
        let is_loopback = scope == ListenerScope::LoopbackOnly
            || host.as_deref().is_some_and(is_loopback_host_str);
        let configured = self.configured_control_relays();
        if scope == ListenerScope::ControlRelay || is_loopback {
            configured
        } else {
            configured
                .into_iter()
                .filter(|route| !is_loopback_relay_url(route))
                .collect()
        }
    }

    pub(super) fn mint_fleet_grants(
        &self,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
        peer_id: &ServerPeerId,
        now_ms: u64,
    ) -> ApiResult<BTreeMap<String, String>> {
        if self.control_relay_secrets.is_empty() {
            return Ok(BTreeMap::new());
        }
        let sub = parse_peer_id(peer_id.as_str()).map_err(|_| Error::Invalid("invalid peer ID"))?;
        let exp = fleet_grant_exp_unix_secs(now_ms);
        let mut grants = BTreeMap::new();
        for route in self.visible_control_relays(scope, headers) {
            if let Some(secret) = self.control_secret(&route.url) {
                let token = secret
                    .mint_grant(RelayGrantScope::Fleet, Some(sub), exp)
                    .map_err(|error| Error::Internal(error.into()))?;
                grants.insert(route.url, token);
            }
        }
        Ok(grants)
    }

    pub(super) fn mint_host_room_grants(
        &self,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
        request: &HostRelayGrantRequest,
        now_ms: u64,
    ) -> ApiResult<BTreeMap<String, String>> {
        let (sub, exp_unix_secs) = match request.scope {
            RelayGrantScope::RoomInvite => {
                if request.peer_id.is_some() {
                    return Err(Error::Invalid("room_invite grant must not bind a peerId"));
                }
                let expires_at_ms = request
                    .expires_at_ms
                    .ok_or(Error::Invalid("room_invite grant requires expiresAtMs"))?;
                if expires_at_ms <= now_ms {
                    return Err(Error::Invalid(
                        "room_invite expiresAtMs must be in the future",
                    ));
                }
                let max_expires_ms =
                    now_ms.saturating_add(ROOM_INVITE_GRANT_MAX_TTL_SECS.saturating_mul(1000));
                if expires_at_ms > max_expires_ms {
                    return Err(Error::Invalid(
                        "room_invite expiresAtMs exceeds maximum TTL",
                    ));
                }
                (None, expires_at_ms.div_ceil(1000))
            }
            RelayGrantScope::RoomMember => {
                if request.expires_at_ms.is_some() {
                    return Err(Error::Invalid(
                        "room_member grant TTL is managed by the server",
                    ));
                }
                let peer_id = request
                    .peer_id
                    .as_ref()
                    .ok_or(Error::Invalid("room_member grant requires peerId"))?;
                let sub = parse_peer_id(peer_id.as_str())
                    .map_err(|_| Error::Invalid("invalid peer ID"))?;
                (Some(sub), room_member_grant_exp_unix_secs(now_ms))
            }
            RelayGrantScope::Fleet | RelayGrantScope::ServerJoin => {
                return Err(Error::Invalid(
                    "host relay-grant endpoint only permits room_invite and room_member scopes",
                ));
            }
        };
        let mut grants = BTreeMap::new();
        for route in self.visible_control_relays(scope, headers) {
            if let Some(secret) = self.control_secret(&route.url) {
                let token = secret
                    .mint_grant(request.scope, sub, exp_unix_secs)
                    .map_err(|error| Error::Internal(error.into()))?;
                grants.insert(route.url, token);
            }
        }
        if let Some(raw_secret) = self.relay_auth_token.as_deref() {
            let own_secret =
                RelaySecret::new(raw_secret).map_err(|error| Error::Internal(error.into()))?;
            let caller_relays = self.caller_relay_urls(scope, headers);
            let mut candidates = Vec::new();
            for route in self.relay_urls.iter().chain(caller_relays.iter()) {
                if !self.is_configured_control_relay(route)
                    && !candidates
                        .iter()
                        .any(|existing: &RelayEndpoint| existing.url == route.url)
                {
                    candidates.push(route.clone());
                }
            }
            let has_non_loopback = candidates.iter().any(|route| !is_loopback_relay_url(route));
            for route in candidates {
                if has_non_loopback && is_loopback_relay_url(&route) {
                    continue;
                }
                let token = own_secret
                    .mint_grant(request.scope, sub, exp_unix_secs)
                    .map_err(|error| Error::Internal(error.into()))?;
                grants.entry(route.url).or_insert(token);
            }
        }
        Ok(grants)
    }

    pub(super) fn caller_relay_urls(
        &self,
        scope: ListenerScope,
        headers: Option<&HeaderMap>,
    ) -> Vec<RelayEndpoint> {
        let host = headers.and_then(parse_request_host);
        let is_loopback = scope == ListenerScope::LoopbackOnly
            || host.as_deref().is_some_and(is_loopback_host_str);
        let preserve_builtin_local_default =
            self.builtin && !self.control_relay_secrets.is_empty() && is_loopback;
        let active_control = self.active_control_relays();
        if !active_control.is_empty() && !preserve_builtin_local_default {
            if scope == ListenerScope::ControlRelay || is_loopback {
                return active_control;
            }
            let remote: Vec<_> = active_control
                .into_iter()
                .filter(|route| !is_loopback_relay_url(route))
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
                .all(|route| self.is_configured_control_relay(route))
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
            let is_own = !self.is_configured_control_relay(&route)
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
                    && self.is_configured_control_relay(route)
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
        .route("/api/v1/host/relay-grant", post(mint_host_relay_grant))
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
    let device_peer_id = request.peer_id.clone();
    let caller_relays = public.caller_relay_urls(scope, Some(&headers));
    let relay_auth_token = public.caller_relay_auth_token(&caller_relays);
    let (mut directory, _, now) = api
        .store
        .transaction(move |db, now| {
            directory::join_device(db, request, invite, member, now)?;
            directory::snapshot(db, None, now, relay_auth_token)
        })
        .await?;
    api.public
        .project_directory(&mut directory, scope, Some(&headers), &caller_relays);
    directory.relay_grants =
        api.public
            .mint_fleet_grants(scope, Some(&headers), &device_peer_id, now)?;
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
    let (mut heartbeat, host_peer_id, now) = api
        .store
        .transaction(move |db, now| {
            directory::heartbeat(db, token, request, now, caller_relays, relay_auth_token)
        })
        .await?;
    heartbeat.web_gateway = api.web.is_some();
    heartbeat.server_urls = api.public.server_urls.clone();
    heartbeat.relay_grants =
        api.public
            .mint_fleet_grants(scope, Some(&headers), &host_peer_id, now)?;
    Ok(Json(heartbeat))
}

async fn mint_host_relay_grant(
    State(api): State<Api>,
    Extension(scope): Extension<ListenerScope>,
    headers: HeaderMap,
    TimedJson(request): TimedJson<HostRelayGrantRequest>,
) -> ApiResult<Json<HostRelayGrantResponse>> {
    let token = TokenHash::new(bearer(&headers)?);
    let now = api
        .store
        .transaction(move |db, now| {
            directory::require_host(db, token)?;
            Ok(now)
        })
        .await?;
    let relay_grants = api
        .public
        .mint_host_room_grants(scope, Some(&headers), &request, now)?;
    Ok(Json(HostRelayGrantResponse { relay_grants }))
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
    let (mut snapshot, caller_peer, now) = api
        .store
        .transaction(move |db, now| directory::snapshot(db, Some(token), now, relay_auth_token))
        .await?;
    api.public
        .project_directory(&mut snapshot, scope, Some(&headers), &caller_relays);
    if let Some(peer_id) = caller_peer {
        snapshot.relay_grants =
            api.public
                .mint_fleet_grants(scope, Some(&headers), &peer_id, now)?;
    }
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
            profile: self.public.invite_profile(expires_at_ms),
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
        let host_peer_id = request.peer_id.clone();
        let companion_out = companion
            .as_ref()
            .map(|(dev, _, token)| (dev.peer_id.clone(), token.clone()));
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
        let (mut directory, _, now) = self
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
        let device = match companion_out {
            Some((companion_peer_id, device_token)) => {
                let mut device_directory = directory.clone();
                device_directory.relay_grants =
                    self.public
                        .mint_fleet_grants(scope, headers, &companion_peer_id, now)?;
                Some(DeviceJoined {
                    device_token,
                    directory: device_directory,
                })
            }
            None => None,
        };
        directory.relay_grants =
            self.public
                .mint_fleet_grants(scope, headers, &host_peer_id, now)?;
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
            builtin: false,
            server_url: "https://vpn.maka.test:3341/".into(),
            server_urls: vec!["https://vpn.maka.test:3341/".into()],
            cert_sha256: None,
            relay_urls: vec![co_located.clone()],
            control_relay_urls: vec![loopback.clone(), public_relay.clone()],
            control_relay_secrets: BTreeMap::new(),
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
            relay_grants: BTreeMap::new(),
        };
        public.project_directory(
            &mut snapshot,
            ListenerScope::External,
            Some(&headers),
            &caller_relays,
        );
        assert_eq!(snapshot.hosts[0].relay_urls, vec![public_relay]);
    }

    #[test]
    fn builtin_control_relay_secrets_mint_scoped_grants_and_preserve_local_default() {
        let root_secret = "private-relay-root-secret-value";
        let private_relay = ep("https://relay.example.com/");
        let local_default = ep("http://127.0.0.1:3340/");
        let server_peer = maka_remote_pairing::DeviceIdentity::generate().unwrap();
        let member_peer = maka_remote_pairing::DeviceIdentity::generate().unwrap();
        let other_peer = maka_remote_pairing::DeviceIdentity::generate().unwrap();
        let secret = RelaySecret::new(root_secret).unwrap();
        let mut control_relay_secrets = BTreeMap::new();
        control_relay_secrets.insert(private_relay.url.clone(), secret.clone());

        let public = Public {
            update: Update::new(
                "0.1.0".into(),
                ServerUpdates::Development,
                CancellationToken::new(),
            ),
            web_ui: None,
            builtin: true,
            server_url: "http://127.0.0.1:3341/".into(),
            server_urls: vec!["http://127.0.0.1:3341/".into()],
            cert_sha256: None,
            relay_urls: vec![local_default.clone()],
            control_relay_urls: vec![private_relay.clone()],
            control_relay_secrets,
            profile: Some((
                server_peer.public_key().to_string(),
                ControlProfile::Builtin,
            )),
            local_relay_url: Some(local_default.clone()),
            co_located_relay: None,
            own_relay_routes: vec![local_default.clone()],
            relay_auth_token: None,
        };

        assert_eq!(
            public.caller_relay_urls(ListenerScope::LoopbackOnly, None),
            vec![local_default]
        );
        assert_eq!(
            public.caller_relay_urls(ListenerScope::ControlRelay, None),
            vec![private_relay.clone()]
        );

        let now_secs = 1_800_000_123u64;
        let invite_profile = public
            .invite_profile((now_secs + 600) * 1000)
            .expect("invite profile");
        let join_grant = invite_profile
            .relay_grants
            .get(&private_relay.url)
            .expect("ServerJoin grant");
        assert!(!join_grant.contains(root_secret));
        let verified_join = secret
            .verify_grant(join_grant, &other_peer.public_key(), now_secs)
            .expect("ServerJoin verifies for any peer");
        assert_eq!(verified_join.scope, RelayGrantScope::ServerJoin);
        assert_eq!(verified_join.sub, None);

        let member_peer_id = ServerPeerId::try_from(member_peer.public_key().to_string()).unwrap();
        let g1 = public
            .mint_fleet_grants(
                ListenerScope::ControlRelay,
                None,
                &member_peer_id,
                now_secs * 1000,
            )
            .unwrap();
        let g2 = public
            .mint_fleet_grants(
                ListenerScope::ControlRelay,
                None,
                &member_peer_id,
                (now_secs + 30) * 1000,
            )
            .unwrap();
        assert_eq!(
            g1, g2,
            "24h bucket keeps Fleet grant deterministic across heartbeats"
        );
        let fleet_grant = g1.get(&private_relay.url).expect("Fleet grant");
        assert!(!fleet_grant.contains(root_secret));
        let verified_fleet = secret
            .verify_grant(fleet_grant, &member_peer.public_key(), now_secs)
            .expect("Fleet verifies for bound peer");
        assert_eq!(verified_fleet.scope, RelayGrantScope::Fleet);
        assert_eq!(verified_fleet.sub, Some(member_peer.public_key()));
        let ttl = verified_fleet.exp_unix_secs - now_secs;
        assert!(
            (FLEET_GRANT_MIN_TTL_SECS..=FLEET_GRANT_MIN_TTL_SECS + FLEET_GRANT_BUCKET_SECS)
                .contains(&ttl)
        );
        assert_eq!(
            secret.verify_grant(fleet_grant, &other_peer.public_key(), now_secs),
            Err(maka_remote_pairing::RelayGrantError::PeerMismatch)
        );
    }

    #[tokio::test]
    async fn live_multi_relay_failover_mints_consistent_invite_and_fleet_grants() {
        let secret_a = "relay-a-root-secret-value";
        let secret_b = "relay-b-root-secret-value";
        let relay_a_ep = ep("https://relay-a.example.com/");
        let relay_b_ep = ep("https://relay-b.example.com/");
        let relay_a = crate::Relay::new(&relay_a_ep, None, Some(secret_a.into())).unwrap();
        let relay_b = crate::Relay::new(&relay_b_ep, None, Some(secret_b.into())).unwrap();

        let server_identity = maka_remote_pairing::DeviceIdentity::generate().unwrap();
        let peer_endpoint =
            crate::PeerEndpoint::bind(&server_identity, &[relay_a.clone(), relay_b.clone()], true)
                .await
                .unwrap();
        let member_peer = maka_remote_pairing::DeviceIdentity::generate().unwrap();
        let member_peer_id = ServerPeerId::try_from(member_peer.public_key().to_string()).unwrap();

        let mut control_relay_secrets = BTreeMap::new();
        control_relay_secrets.insert(relay_a_ep.url.clone(), RelaySecret::new(secret_a).unwrap());
        control_relay_secrets.insert(relay_b_ep.url.clone(), RelaySecret::new(secret_b).unwrap());

        // Simulate startup frozen snapshot containing only relay A while live configuration has [A, B].
        let public = Public {
            update: Update::new(
                "0.1.0".into(),
                ServerUpdates::Development,
                CancellationToken::new(),
            ),
            web_ui: None,
            builtin: false,
            server_url: "https://server.example.com/".into(),
            server_urls: vec!["https://server.example.com/".into()],
            cert_sha256: None,
            relay_urls: vec![],
            control_relay_urls: vec![relay_a_ep.clone()],
            control_relay_secrets,
            profile: Some((
                server_identity.public_key().to_string(),
                ControlProfile::Live {
                    endpoint: peer_endpoint.endpoint.clone(),
                    relays: vec![relay_a, relay_b],
                },
            )),
            local_relay_url: None,
            co_located_relay: None,
            own_relay_routes: vec![],
            relay_auth_token: None,
        };

        let now_secs = 1_800_000_123u64;
        let invite_profile = public
            .invite_profile((now_secs + 600) * 1000)
            .expect("invite profile");
        assert!(invite_profile.control_relays.contains(&relay_b_ep));
        assert!(invite_profile.relay_grants.contains_key(&relay_b_ep.url));

        let fleet_grants = public
            .mint_fleet_grants(
                ListenerScope::ControlRelay,
                None,
                &member_peer_id,
                now_secs * 1000,
            )
            .unwrap();
        assert!(fleet_grants.contains_key(&relay_a_ep.url));
        assert!(fleet_grants.contains_key(&relay_b_ep.url));

        let upgraded = invite_profile.with_grants_from(&fleet_grants);
        assert!(upgraded.relay_grants.contains_key(&relay_b_ep.url));
        let verified_b = RelaySecret::new(secret_b)
            .unwrap()
            .verify_grant(
                &upgraded.relay_grants[&relay_b_ep.url],
                &member_peer.public_key(),
                now_secs,
            )
            .expect("relay B Fleet grant verifies");
        assert_eq!(verified_b.scope, RelayGrantScope::Fleet);
        peer_endpoint.close().await;
    }

    #[tokio::test]
    async fn host_relay_grant_endpoint_enforces_host_auth_room_scopes_and_ttl_limits() {
        use crate::maka_server::{MakaServer, MakaServerConfig, ServerUpdates};
        use crate::server::{RelayServer, RelayTls};
        use maka_remote_pairing::DeviceIdentity;

        let state = tempfile::tempdir().unwrap();
        let root_secret = "api-host-relay-grant-root-secret";
        let secret = RelaySecret::new(root_secret).unwrap();
        let tls = RelayTls::self_signed(vec!["localhost".into()]).unwrap();
        let relay = RelayServer::bind(
            None,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            Some(&tls),
            Some(root_secret),
        )
        .await
        .unwrap();
        let route = RelayEndpoint {
            url: format!("https://localhost:{}/", relay.https_addr().unwrap().port()),
            quic_port: None,
            cert_sha256: relay.cert_sha256().map(hex::encode),
        };
        let configured = crate::Relay::new(&route, None, Some(root_secret.into())).unwrap();
        let loopback = "127.0.0.1:0".parse().unwrap();
        let config = MakaServerConfig {
            state_dir: state.path().join("server"),
            relay_http: None,
            relay_https: Some(loopback),
            quic: Some(loopback),
            api_http: Some(loopback),
            api_https: None,
            advertise_host: None,
            extra_advertise_hosts: Vec::new(),
            credentials: Some(RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap()),
            publish_pin: true,
            relay_auth_token: None,
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: Vec::new(),
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        };
        let (server, ready) = MakaServer::bind_with_control_relays(config, &[configured])
            .await
            .unwrap();
        let client = crate::maka_server::MakaServerClient::new(
            &format!("http://{}/", ready.api_http_addr.unwrap()),
            crate::TlsTrust::System,
        )
        .unwrap();
        let host_inv = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Host,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let host_id = DeviceIdentity::generate().unwrap();
        let host_joined = client
            .join_host(
                &host_inv.token,
                &host_id,
                "a".repeat(64).parse().unwrap(),
                "JoinedHost".into(),
            )
            .await
            .unwrap();
        let dev_inv = server
            .inviter()
            .create_invite(InviteRequest {
                role: InviteRole::Device,
                label: None,
                ttl_secs: 60,
                max_uses: 1,
                control: false,
            })
            .await
            .unwrap();
        let dev_id = DeviceIdentity::generate().unwrap();
        let dev_joined = client
            .join_device(&dev_inv.token, &dev_id, "Phone".into())
            .await
            .unwrap();

        let guest = DeviceIdentity::generate().unwrap();
        let guest_peer: ServerPeerId = guest.public_key().to_string().try_into().unwrap();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        // 1. Valid Host mints RoomInvite & RoomMember grants without ever seeing root_secret.
        let inv_resp = client
            .mint_host_relay_grant(
                &host_joined.host_token,
                &HostRelayGrantRequest {
                    scope: RelayGrantScope::RoomInvite,
                    peer_id: None,
                    expires_at_ms: Some(now_ms + 3_600_000),
                },
            )
            .await
            .unwrap();
        let inv_grant = &inv_resp.relay_grants[&route.url];
        assert!(!inv_grant.contains(root_secret));
        let verified_inv = secret
            .verify_grant(inv_grant, &guest.public_key(), now_ms / 1000)
            .unwrap();
        assert_eq!(verified_inv.scope, RelayGrantScope::RoomInvite);
        assert_eq!(verified_inv.sub, None);

        let mem_resp = client
            .mint_host_relay_grant(
                &host_joined.host_token,
                &HostRelayGrantRequest {
                    scope: RelayGrantScope::RoomMember,
                    peer_id: Some(guest_peer.clone()),
                    expires_at_ms: None,
                },
            )
            .await
            .unwrap();
        let mem_grant = &mem_resp.relay_grants[&route.url];
        assert!(!mem_grant.contains(root_secret));
        let verified_mem = secret
            .verify_grant(mem_grant, &guest.public_key(), now_ms / 1000)
            .unwrap();
        assert_eq!(verified_mem.scope, RelayGrantScope::RoomMember);
        assert_eq!(verified_mem.sub, Some(guest.public_key()));

        // 2. Device token and Admin token are rejected (403 Forbidden).
        for non_host_token in [
            dev_joined.device_token.as_str(),
            ready.admin_token.as_deref().unwrap(),
        ] {
            let err = client
                .mint_host_relay_grant(
                    non_host_token,
                    &HostRelayGrantRequest {
                        scope: RelayGrantScope::RoomMember,
                        peer_id: Some(guest_peer.clone()),
                        expires_at_ms: None,
                    },
                )
                .await
                .err()
                .expect("non-host token must be denied");
            assert_eq!(
                err.downcast_ref::<crate::maka_server::ApiError>()
                    .unwrap()
                    .status,
                StatusCode::UNAUTHORIZED
            );
        }

        // 3. Disallowed scopes (Fleet / ServerJoin) and excessive RoomInvite TTL are rejected (400).
        for bad_req in [
            HostRelayGrantRequest {
                scope: RelayGrantScope::Fleet,
                peer_id: Some(guest_peer.clone()),
                expires_at_ms: None,
            },
            HostRelayGrantRequest {
                scope: RelayGrantScope::ServerJoin,
                peer_id: None,
                expires_at_ms: Some(now_ms + 60_000),
            },
            HostRelayGrantRequest {
                scope: RelayGrantScope::RoomInvite,
                peer_id: None,
                expires_at_ms: Some(now_ms + (ROOM_INVITE_GRANT_MAX_TTL_SECS + 3600) * 1000),
            },
            HostRelayGrantRequest {
                scope: RelayGrantScope::RoomMember,
                peer_id: None,
                expires_at_ms: None,
            },
        ] {
            let err = client
                .mint_host_relay_grant(&host_joined.host_token, &bad_req)
                .await
                .err()
                .expect("invalid host relay-grant request must fail");
            assert_eq!(
                err.downcast_ref::<crate::maka_server::ApiError>()
                    .unwrap()
                    .status,
                StatusCode::BAD_REQUEST
            );
        }

        // Exact 30-day TTL (720h) must not be rejected due to sub-second div_ceil rounding.
        let exact_30d = client
            .mint_host_relay_grant(
                &host_joined.host_token,
                &HostRelayGrantRequest {
                    scope: RelayGrantScope::RoomInvite,
                    peer_id: None,
                    expires_at_ms: Some(now_ms + ROOM_INVITE_GRANT_MAX_TTL_SECS * 1000 - 1),
                },
            )
            .await
            .unwrap();
        assert_eq!(exact_30d.relay_grants.len(), 1);

        server.shutdown().await.unwrap();
        relay.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn host_relay_grant_mints_for_server_own_authenticated_relay() {
        use crate::{
            TlsTrust,
            maka_server::{MakaServer, MakaServerClient, MakaServerConfig, ServerUpdates},
            server::RelayTls,
        };
        use maka_remote_pairing::DeviceIdentity;

        let own_secret_str = "server-own-co-located-relay-secret";
        let own_secret = RelaySecret::new(own_secret_str).unwrap();
        let tls = RelayTls::self_signed(vec!["127.0.0.1".into()]).unwrap();
        let trust = TlsTrust::LeafSha256(tls.cert_sha256());
        let dir = tempfile::tempdir().unwrap();
        let addr = Some("127.0.0.1:0".parse().unwrap());
        let (server, ready) = MakaServer::bind(MakaServerConfig {
            state_dir: dir.path().into(),
            relay_http: None,
            api_http: None,
            relay_https: addr,
            api_https: addr,
            quic: None,
            advertise_host: None,
            extra_advertise_hosts: vec![],
            credentials: Some(tls),
            publish_pin: true,
            relay_auth_token: Some(own_secret_str.into()),
            admin_token: None,
            notify_webhook: None,
            limits: Default::default(),
            web_origins: vec![],
            web_limits: Default::default(),
            version: env!("CARGO_PKG_VERSION").into(),
            updates: ServerUpdates::Development,
            web_ui: None,
            allow_insecure_http: false,
        })
        .await
        .unwrap();
        let host_id = DeviceIdentity::generate().unwrap();
        let member_peer = DeviceIdentity::generate().unwrap();
        let joined = server
            .join_local_host(&host_id, "01".repeat(32).parse().unwrap(), "Host".into())
            .await
            .unwrap();
        let client = MakaServerClient::new(&ready.server_url, trust).unwrap();
        let own_url = ready.relay_urls[0].url.clone();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let minted = client
            .mint_host_relay_grant(
                &joined.host_token,
                &HostRelayGrantRequest {
                    scope: RelayGrantScope::RoomMember,
                    peer_id: Some(
                        ServerPeerId::try_from(member_peer.public_key().to_string()).unwrap(),
                    ),
                    expires_at_ms: None,
                },
            )
            .await
            .unwrap();
        let token = minted
            .relay_grants
            .get(&own_url)
            .expect("server must mint room_member grant for its own relay_auth_token relay");
        assert!(!token.contains(own_secret_str));
        let verified = own_secret
            .verify_grant(token, &member_peer.public_key(), now_ms / 1000)
            .unwrap();
        assert_eq!(verified.scope, RelayGrantScope::RoomMember);
        assert_eq!(verified.sub, Some(member_peer.public_key()));
        server.shutdown().await.unwrap();
    }
}
