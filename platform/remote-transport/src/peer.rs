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

use crate::{ROOM_ALPN, ROOM_ALPN_V2, Result, TlsTrust, tls};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
    Watcher,
    dns::DnsResolver,
    endpoint::{
        ConnectError, ConnectOptions, ConnectingError, Connection, ConnectionError,
        ConnectionStats, QuicTransportConfig, RecvStream, SendStream, VarInt, presets,
    },
};
use iroh_relay::{
    RelayConfig, RelayQuicConfig,
    client::{ClientBuilder, ConnectError as RelayConnectError},
};
use maka_remote_pairing::{
    DeviceIdentity, DevicePublicKey, FLEET_GRANT_ROTATE_LEAD_SECS, RelayEndpoint, RelaySecret,
    SAS_EXPORTER_LABEL, SignedPairingTicket, derive_handshake_sas, parse_peer_id,
    parse_relay_grant_exp_unix_secs, room_invite::RoomRoutes,
};
use rustls::pki_types::ServerName;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, RwLock, Weak},
    time::{Duration, Instant, SystemTime},
};

/// Interval used by sleep-resume watchers to detect host suspension via clock jumps.
pub const SLEEP_WATCH_TICK: Duration = Duration::from_secs(2);
/// Explicit QUIC keep-alive cadence so data-plane liveness is decided by QUIC itself.
pub const QUIC_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(5);
/// Explicit QUIC idle timeout so genuinely dead peer links fail over promptly without
/// relying on 90s control-plane heartbeats.
pub const QUIC_MAX_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// Watches OS-level network interface and route transitions (Wi-Fi switch, VPN toggle, DHCP)
/// using the same cross-platform netwatch monitor already embedded in iroh.
pub struct NetworkChangeWatcher {
    _monitor: netwatch::netmon::Monitor,
    watcher: n0_watcher::Direct<netwatch::netmon::State>,
    last: netwatch::netmon::State,
}

impl NetworkChangeWatcher {
    pub async fn start() -> Result<Self> {
        let monitor = netwatch::netmon::Monitor::new().await?;
        let mut watcher = monitor.interface_state();
        let last = watcher.get();
        Ok(Self {
            _monitor: monitor,
            watcher,
            last,
        })
    }

    /// Resolves to true on the next major interface/route change, or false if the monitor stops.
    pub async fn changed(&mut self) -> bool {
        loop {
            match self.watcher.updated().await {
                Ok(next) => {
                    let major = next.is_major_change(&self.last);
                    self.last = next;
                    if major {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
    }
}

const MAX_CONCURRENT_BIDI_STREAMS: u32 = 1024;
pub fn transport_diagnostic(cause: &(dyn std::error::Error + 'static)) -> Option<&'static str> {
    if cause.is::<StreamBudgetExhausted>() {
        return Some("QUIC open_bi stream budget exhausted");
    }
    if cause.is::<ConnectError>() {
        return Some("iroh connect error");
    }
    if cause.is::<ConnectingError>() {
        return Some("iroh connecting error");
    }
    Some(match cause.downcast_ref::<ConnectionError>()? {
        ConnectionError::TimedOut => "QUIC timed out",
        ConnectionError::LocallyClosed => "QUIC locally closed",
        ConnectionError::ApplicationClosed(_) => "QUIC application closed",
        ConnectionError::ConnectionClosed(_) => "QUIC peer closed",
        ConnectionError::Reset => "QUIC reset",
        ConnectionError::TransportError(_) => "QUIC transport error",
        _ => "QUIC connection error",
    })
}

pub const OPEN_BI_TIMEOUT: Duration = Duration::from_secs(15);
const ROOM_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

const SLEEP_JUMP_MARGIN: Duration = Duration::from_secs(4);

/// Returns true when either wall-clock or monotonic time jumped significantly further than
/// the expected sleep tick, indicating the OS suspended the process (e.g. laptop lid sleep).
pub fn sleep_resume_detected(
    prev_wall: SystemTime,
    now_wall: SystemTime,
    prev_mono: Instant,
    now_mono: Instant,
    tick: Duration,
) -> bool {
    let threshold = tick.saturating_add(SLEEP_JUMP_MARGIN);
    let wall_jumped = now_wall
        .duration_since(prev_wall)
        .is_ok_and(|delta| delta > threshold);
    let mono_jumped = now_mono.saturating_duration_since(prev_mono) > threshold;
    wall_jumped || mono_jumped
}
use tokio::{
    io::{Join, join},
    task::JoinSet,
    time::timeout,
};

pub const HOST_ALPN: &[u8] = b"maka/host/v1";
// A negotiated pre-redeem metadata query; the v1 ticket and redemption wire stay unchanged.
pub(crate) const PAIRING_INFO_ALPN: &[u8] = b"maka/host/v1/pairing-info";
pub(crate) const PEER_ACCESS_REVOKED_CODE: u32 = 1;
pub(crate) const LOCAL_ACCESS_BLOCKED_CODE: u32 = 2;

#[derive(Clone)]
pub struct Relay {
    config: RelayConfig,
    pub(crate) public: RelayEndpoint,
    name: ServerName<'static>,
    trust: TlsTrust,
    secret: Option<RelaySecret>,
    grant_exp_unix_secs: Option<u64>,
}

impl Relay {
    pub fn url(&self) -> &str {
        &self.public.url
    }

    pub fn dial_url(&self) -> &RelayUrl {
        &self.config.url
    }

    pub fn endpoint(&self) -> &RelayEndpoint {
        &self.public
    }

    pub fn has_auth_token(&self) -> bool {
        self.secret.is_some()
    }

    pub fn is_publicly_dialable(&self) -> bool {
        self.secret.is_none() && !matches!(self.trust, TlsTrust::CaDer(_))
    }

    pub fn supports_control_grants(&self) -> bool {
        !matches!(self.trust, TlsTrust::CaDer(_))
    }

    pub fn grant_exp_unix_secs(&self) -> Option<u64> {
        self.grant_exp_unix_secs
    }

    pub fn relay_secret(&self) -> Option<&RelaySecret> {
        self.secret.as_ref()
    }

    pub fn matches_url(&self, route: &RelayEndpoint) -> bool {
        route
            .url
            .parse::<RelayUrl>()
            .is_ok_and(|url| url == self.config.url)
    }

    #[cfg(feature = "relay-server")]
    pub(crate) fn matches_relay_url(&self, url: &RelayUrl) -> bool {
        self.config.url == *url
    }

    pub fn new(
        endpoint: &RelayEndpoint,
        ca_der: Option<Vec<u8>>,
        auth_token: Option<String>,
    ) -> Result<Self> {
        let validated = endpoint.validate()?;
        let url = validated.url;
        let name = tls::server_name(&url)?;
        let trust = match (validated.cert_sha256, ca_der) {
            (None, None) => TlsTrust::System,
            (None, Some(der)) => TlsTrust::CaDer(der),
            (Some(pin), None) => TlsTrust::LeafSha256(pin),
            (Some(_), Some(_)) => return Err("choose either a relay leaf pin or a relay CA".into()),
        };
        let loopback_http = url.scheme() == "http"
            && match url.host() {
                Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            };
        if url.scheme() != "https" && trust != TlsTrust::System {
            return Err("relay TLS trust requires https://".into());
        }
        if let TlsTrust::CaDer(der) = &trust {
            TlsTrust::CaDer(der.clone())
                .client_config(&url)
                .map_err(|_| "invalid relay CA certificate (expected DER-encoded X.509)")?;
        }
        if url.scheme() != "https" && auth_token.is_some() && !loopback_http {
            return Err("relay Bearer authentication requires https://".into());
        }
        let mut config = RelayConfig::new(
            RelayUrl::from(url),
            validated.quic_port.map(RelayQuicConfig::new),
        );
        let (secret, grant_exp_unix_secs) = match auth_token {
            Some(token) => {
                validate_bearer(&token)?;
                let exp = parse_relay_grant_exp_unix_secs(&token);
                let secret = RelaySecret::new(&token)?;
                config = config.with_auth_token(token);
                (Some(secret), exp)
            }
            None => (None, None),
        };
        Ok(Self {
            config,
            public: endpoint.clone(),
            name,
            trust,
            secret,
            grant_exp_unix_secs,
        })
    }
}

pub(crate) fn validate_bearer(token: &str) -> Result<()> {
    if !maka_remote_pairing::valid_relay_bearer(token) {
        return Err("invalid Bearer token".into());
    }
    Ok(())
}

struct PeerRouteState {
    routes: BTreeMap<RelayUrl, RelayEndpoint>,
    relay_configs: BTreeMap<RelayUrl, RelayConfig>,
    relay_hosts: HashMap<RelayUrl, (ServerName<'static>, TlsTrust)>,
    relay_exp_secs: HashMap<RelayUrl, u64>,
    min_grant_exp_unix_secs: Option<u64>,
}

impl PeerRouteState {
    fn recompute_min_grant_exp(&mut self) {
        self.min_grant_exp_unix_secs = self.relay_exp_secs.values().copied().min();
    }
}

#[derive(Clone)]
pub struct PeerEndpoint {
    pub(crate) endpoint: Endpoint,
    pub(crate) local_key: DevicePublicKey,
    delegated: Arc<Mutex<Vec<Weak<DelegatedEndpoint>>>>,
    relay_only: bool,
    relay_enabled: bool,
    trust_store: tls::DynamicTrustStore,
    route_state: Arc<RwLock<PeerRouteState>>,
    relay_mutation: Arc<tokio::sync::Mutex<()>>,
}

struct DelegatedEndpoint {
    routes: RoomRoutes,
    bound: tokio::sync::OnceCell<PeerEndpoint>,
}

impl Drop for DelegatedEndpoint {
    fn drop(&mut self) {
        if let Some(endpoint) = self.bound.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move { endpoint.close().await });
        }
    }
}

impl PeerEndpoint {
    pub async fn bind(
        identity: &DeviceIdentity,
        relays: &[Relay],
        relay_only: bool,
    ) -> Result<Self> {
        Self::bind_alpn(identity, relays, relay_only, Vec::new()).await
    }

    pub async fn bind_direct(identity: &DeviceIdentity, alpns: Vec<Vec<u8>>) -> Result<Self> {
        Self::bind_alpn(identity, &[], false, alpns).await
    }

    pub async fn connect_direct(
        &self,
        host_key: &DevicePublicKey,
        addrs: impl IntoIterator<Item = std::net::SocketAddr>,
    ) -> Result<PeerConnection> {
        self.connect_via(
            host_key,
            addrs.into_iter().map(TransportAddr::Ip),
            ConnectOptions::default(),
        )
        .await
    }

    pub fn room_relays(routes: &RoomRoutes) -> Result<Vec<Relay>> {
        routes.validate()?;
        routes
            .relays
            .iter()
            .map(|route| Relay::new(&route.endpoint, None, route.relay_grant.clone()))
            .collect()
    }

    pub async fn bind_room(identity: &DeviceIdentity, routes: &RoomRoutes) -> Result<Self> {
        let relays = Self::room_relays(routes)?;
        Self::bind(identity, &relays, routes.direct_addrs.is_empty()).await
    }

    pub async fn bind_alpn(
        identity: &DeviceIdentity,
        relays: &[Relay],
        relay_only: bool,
        alpns: Vec<Vec<u8>>,
    ) -> Result<Self> {
        let mut trust_by_name = HashMap::new();
        let mut routes = BTreeMap::new();
        let mut relay_configs = BTreeMap::new();
        let mut relay_hosts = HashMap::new();
        let mut relay_exp_secs = HashMap::new();
        for relay in relays {
            if routes
                .insert(relay.config.url.clone(), relay.public.clone())
                .is_some()
            {
                return Err(format!("duplicate relay URL: {}", relay.config.url).into());
            }
            // iroh shares one TLS verifier across relay HTTPS and QAD. The
            // verifier sees the server name, not the port or URL.
            if let Some(previous) = trust_by_name.insert(relay.name.clone(), relay.trust.clone())
                && previous != relay.trust
            {
                return Err(
                    "relays on the same hostname must use the same TLS trust policy".into(),
                );
            }
            let mut config = relay.config.clone();
            if relay_only {
                config.quic = None;
            }
            relay_configs.insert(relay.config.url.clone(), config);
            relay_hosts.insert(
                relay.config.url.clone(),
                (relay.name.clone(), relay.trust.clone()),
            );
            if let Some(exp) = relay.grant_exp_unix_secs() {
                relay_exp_secs.insert(relay.config.url.clone(), exp);
            }
        }
        if routes.is_empty() && relay_only {
            return Err("relay-only transport requires a configured relay".into());
        }
        let map: RelayMap = relay_configs.values().cloned().collect();
        let relay_enabled = !routes.is_empty();
        let trust_store = tls::DynamicTrustStore::from_map(trust_by_name, tls::provider())?;
        let idle_timeout: iroh::endpoint::IdleTimeout = QUIC_MAX_IDLE_TIMEOUT
            .try_into()
            .expect("valid QUIC idle timeout");
        let transport_config = QuicTransportConfig::builder()
            .max_concurrent_bidi_streams(VarInt::from_u32(MAX_CONCURRENT_BIDI_STREAMS))
            .keep_alive_interval(QUIC_KEEP_ALIVE_INTERVAL)
            .max_idle_timeout(Some(idle_timeout))
            .default_path_keep_alive_interval(QUIC_KEEP_ALIVE_INTERVAL)
            .default_path_max_idle_timeout(QUIC_MAX_IDLE_TIMEOUT)
            .build();
        let mut builder = Endpoint::builder(presets::Minimal)
            .transport_config(transport_config)
            .crypto_provider(tls::provider())
            .secret_key(SecretKey::from_bytes(identity.secret_bytes()))
            .alpns(alpns)
            .relay_mode(if relay_enabled {
                RelayMode::Custom(map)
            } else {
                RelayMode::Disabled
            })
            .dns_resolver(DnsResolver::custom(crate::dns::SystemResolver::default()))
            .ca_tls_config(trust_store.ca_config());
        if relay_only {
            builder = builder.clear_ip_transports();
        }
        let mut route_state = PeerRouteState {
            routes,
            relay_configs,
            relay_hosts,
            relay_exp_secs,
            min_grant_exp_unix_secs: None,
        };
        route_state.recompute_min_grant_exp();
        Ok(Self {
            endpoint: builder.bind().await?,
            delegated: Default::default(),
            relay_only,
            relay_enabled,
            trust_store,
            local_key: identity.public_key(),
            route_state: Arc::new(RwLock::new(route_state)),
            relay_mutation: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// Prompt discovery to refresh after a route change or app suspension.
    pub async fn network_change(&self) {
        self.endpoint.network_change().await;
    }

    /// Dynamically register a relay route and its TLS trust policy on this live endpoint.
    pub async fn insert_relay(&self, relay: &Relay) -> Result<()> {
        let _guard = self.relay_mutation.lock().await;
        self.insert_relay_locked(relay).await
    }

    async fn insert_relay_locked(&self, relay: &Relay) -> Result<()> {
        if !self.relay_enabled {
            return Err("direct-only endpoint does not support dynamic relay routes".into());
        }
        let url = relay.config.url.clone();
        let mut config = relay.config.clone();
        if self.relay_only {
            config.quic = None;
        }
        {
            let state = self.route_state.read().unwrap();
            // Reject any conflicting TLS trust policy on the same hostname, including for the
            // same URL, so a Host heartbeat route can never overwrite an existing trust pin
            // (such as the control-plane relay pin held by ServerProfile).
            for (existing_name, existing_trust) in state.relay_hosts.values() {
                if existing_name == &relay.name && existing_trust != &relay.trust {
                    return Err(
                        "relays on the same hostname must use the same TLS trust policy".into(),
                    );
                }
            }
        }
        self.trust_store.insert(relay.name.clone(), &relay.trust)?;
        self.endpoint
            .insert_relay(url.clone(), Arc::new(config.clone()))
            .await;
        let mut state = self.route_state.write().unwrap();
        state.routes.insert(url.clone(), relay.public.clone());
        state.relay_configs.insert(url.clone(), config);
        state
            .relay_hosts
            .insert(url.clone(), (relay.name.clone(), relay.trust.clone()));
        if let Some(exp) = relay.grant_exp_unix_secs() {
            state.relay_exp_secs.insert(url, exp);
        } else {
            state.relay_exp_secs.remove(&url);
        }
        state.recompute_min_grant_exp();
        Ok(())
    }

    /// Dynamically remove a relay route from this live endpoint.
    pub async fn remove_relay(&self, url: &RelayUrl) -> bool {
        let _guard = self.relay_mutation.lock().await;
        self.remove_relay_locked(url).await
    }

    async fn remove_relay_locked(&self, url: &RelayUrl) -> bool {
        let removed_endpoint = self.endpoint.remove_relay(url).await.is_some();
        let mut state = self.route_state.write().unwrap();
        let removed_route = state.routes.remove(url).is_some();
        state.relay_configs.remove(url);
        state.relay_exp_secs.remove(url);
        if let Some((removed_name, _)) = state.relay_hosts.remove(url)
            && !state
                .relay_hosts
                .values()
                .any(|(name, _)| name == &removed_name)
        {
            self.trust_store.remove(&removed_name);
        }
        state.recompute_min_grant_exp();
        removed_endpoint || removed_route
    }

    /// Ensure every relay in the slice is configured on this endpoint; returns true if any relay was added.
    pub async fn ensure_relays(&self, relays: &[Relay]) -> Result<bool> {
        let _guard = self.relay_mutation.lock().await;
        let mut added = false;
        for relay in relays {
            let already_configured = {
                let state = self.route_state.read().unwrap();
                state.routes.get(&relay.config.url) == Some(&relay.public)
            };
            if !already_configured {
                self.insert_relay_locked(relay).await?;
                added = true;
            }
        }
        Ok(added)
    }

    /// Remove any configured relay whose route is not present in keep, releasing its TLS trust
    /// policy once no remaining route uses that hostname.
    pub async fn prune_relays(&self, keep: &[RelayEndpoint]) -> usize {
        let _guard = self.relay_mutation.lock().await;
        let retired: Vec<RelayUrl> = {
            let state = self.route_state.read().unwrap();
            state
                .routes
                .iter()
                .filter(|(_, endpoint)| !keep.contains(endpoint))
                .map(|(url, _)| url.clone())
                .collect()
        };
        let mut removed = 0;
        for url in retired {
            if self.remove_relay_locked(&url).await {
                removed += 1;
            }
        }
        removed
    }

    pub fn configured_routes(&self) -> Vec<RelayEndpoint> {
        self.route_state
            .read()
            .unwrap()
            .routes
            .values()
            .cloned()
            .collect()
    }

    pub fn diagnostic_addresses(&self) -> serde_json::Value {
        let report = self.endpoint.net_report().get();
        serde_json::json!({
            "report": if report.is_some() {"available"} else {"unavailable"},
            "endpointIps": self.addr().ip_addrs().copied().collect::<Vec<_>>(),
            "observedV4": report.as_ref().and_then(|r|r.global_v4),
            "observedV6": report.as_ref().and_then(|r|r.global_v6),
            "mappingVariesV4": report.as_ref().and_then(|r|r.mapping_varies_by_dest_ipv4),
            "mappingVariesV6": report.as_ref().and_then(|r|r.mapping_varies_by_dest_ipv6),
        })
    }

    pub fn addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    pub async fn accept(&self) -> Option<iroh::endpoint::Incoming> {
        self.endpoint.accept().await
    }

    pub async fn connect_addr(&self, target: EndpointAddr, alpn: &[u8]) -> Result<Connection> {
        Ok(self.endpoint.connect(target, alpn).await?)
    }

    fn is_alpn_rejected(error: &(dyn std::error::Error + 'static)) -> bool {
        let mut cursor: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(current) = cursor {
            let msg = current.to_string().to_ascii_lowercase();
            if msg.contains("error 120:")
                || msg.contains("no application protocol")
                || msg.contains("doesn't support any known protocol")
                || msg.contains("0x178")
            {
                return true;
            }
            cursor = current.source();
        }
        false
    }

    pub(crate) async fn connect_delegated(
        &self,
        peer: &str,
        routes: &RoomRoutes,
        alpn: &[u8],
    ) -> Result<Connection> {
        if (!self.relay_only || !routes.relays.is_empty())
            && routes
                .relays
                .iter()
                .all(|route| self.has_route(&route.endpoint))
        {
            return self.connect_routes_alpn(peer, routes, alpn).await;
        }
        // iroh relays deactivate the previous client when the same EndpointId registers twice.
        let temporary = {
            let mut endpoints = self.delegated.lock().unwrap();
            endpoints.retain(|endpoint| endpoint.strong_count() != 0);
            endpoints
                .iter()
                .filter_map(Weak::upgrade)
                .find(|endpoint| {
                    endpoint.routes.relays == routes.relays
                        && endpoint.routes.direct_addrs.is_empty() == routes.direct_addrs.is_empty()
                })
                .unwrap_or_else(|| {
                    let endpoint = Arc::new(DelegatedEndpoint {
                        routes: routes.clone(),
                        bound: tokio::sync::OnceCell::new(),
                    });
                    endpoints.push(Arc::downgrade(&endpoint));
                    endpoint
                })
        };
        let endpoint = temporary
            .bound
            .get_or_try_init(|| async {
                let identity =
                    DeviceIdentity::from_secret(self.endpoint.secret_key().to_bytes().into());
                Self::bind_room(&identity, routes).await
            })
            .await?;
        let connection = endpoint.connect_routes_alpn(peer, routes, alpn).await?;
        let closed = connection.weak_handle().closed();
        tokio::spawn(async move {
            closed.await;
            drop(temporary);
        });
        Ok(connection)
    }

    pub async fn connect_routes_alpn(
        &self,
        peer_id: &str,
        routes: &RoomRoutes,
        alpn: &[u8],
    ) -> Result<Connection> {
        self.connect_routes_alpn_with_timeout(peer_id, routes, alpn, ROOM_CONNECT_TIMEOUT)
            .await
    }

    async fn connect_routes_alpn_with_timeout(
        &self,
        peer_id: &str,
        routes: &RoomRoutes,
        alpn: &[u8],
        budget: Duration,
    ) -> Result<Connection> {
        let key = parse_peer_id(peer_id)?;
        let mut target = EndpointAddr::new(EndpointId::from_bytes(key.as_bytes())?)
            .with_addrs(routes.direct_addrs.iter().copied().map(TransportAddr::Ip));
        {
            let state = self.route_state.read().unwrap();
            for route in &routes.relays {
                let url = route.endpoint.url.parse::<RelayUrl>()?;
                if state.routes.get(&url) != Some(&route.endpoint) {
                    return Err("room relay does not match the configured endpoint".into());
                }
                target = target.with_relay_url(url);
            }
        }
        let dial = self.connect_addr(target, alpn);
        if routes.relays.is_empty() {
            timeout(budget, dial)
                .await
                .map_err(|_| room_connect_timeout_error(budget))?
        } else {
            self.with_exclusive_relay_auth(dial, !routes.direct_addrs.is_empty(), Some(budget))
                .await
        }
    }

    pub async fn connect_room(&self, peer_id: &str, routes: &RoomRoutes) -> Result<Connection> {
        match self
            .connect_routes_alpn(peer_id, routes, ROOM_ALPN_V2)
            .await
        {
            Ok(conn) => Ok(conn),
            Err(error)
                if !self.has_relay_auth_denied() && Self::is_alpn_rejected(error.as_ref()) =>
            {
                self.connect_routes_alpn(peer_id, routes, ROOM_ALPN).await
            }
            Err(error) => Err(error),
        }
    }

    fn require_relays(&self) -> Result<()> {
        if self.route_state.read().unwrap().routes.is_empty() {
            return Err("direct-only endpoint has no relay routes".into());
        }
        Ok(())
    }

    async fn dial(&self, host_key: &DevicePublicKey) -> Result<PeerConnection> {
        let addrs: Vec<TransportAddr> = self
            .route_state
            .read()
            .unwrap()
            .routes
            .keys()
            .cloned()
            .map(TransportAddr::Relay)
            .collect();
        self.connect_via(host_key, addrs, ConnectOptions::default())
            .await
    }

    #[cfg(feature = "host")]
    pub fn shared_relay(&self, routes: &[RelayEndpoint]) -> Option<RelayEndpoint> {
        let state = self.route_state.read().unwrap();
        self.endpoint
            .home_relay_status()
            .get()
            .iter()
            .filter(|status| status.is_connected())
            .filter_map(|status| state.routes.get(status.url()))
            .find(|relay| routes.contains(relay))
            .cloned()
    }

    pub fn local_key(&self) -> DevicePublicKey {
        self.local_key
    }

    pub fn has_route(&self, route: &RelayEndpoint) -> bool {
        self.route_state
            .read()
            .unwrap()
            .routes
            .values()
            .any(|configured| configured == route)
    }

    pub fn matches_route_url(&self, url: &str) -> bool {
        url.parse::<RelayUrl>().is_ok_and(|parsed| {
            self.route_state
                .read()
                .unwrap()
                .routes
                .contains_key(&parsed)
        })
    }

    pub fn min_grant_exp_unix_secs(&self) -> Option<u64> {
        self.route_state.read().unwrap().min_grant_exp_unix_secs
    }

    pub fn is_closed(&self) -> bool {
        self.endpoint.is_closed()
    }

    pub fn has_relay_auth_denied(&self) -> bool {
        let statuses = self.endpoint.home_relay_status().get();
        let state = self.route_state.read().unwrap();
        !state.routes.is_empty()
            && statuses
                .iter()
                .any(|status| state.routes.contains_key(status.url()) && relay_auth_denied(status))
    }

    /// Returns true when next_relays contains at least one relay whose auth token differs from
    /// what this endpoint was bound with and whose grant is not already expired at now_unix_secs.
    pub fn has_newer_valid_grant(&self, now_unix_secs: u64, next_relays: &[Relay]) -> bool {
        let state = self.route_state.read().unwrap();
        next_relays.iter().any(|next| {
            let Some(next_token) = next.config.auth_token.as_deref() else {
                return false;
            };
            if next
                .grant_exp_unix_secs()
                .is_some_and(|exp| now_unix_secs > exp)
            {
                return false;
            }
            state
                .relay_configs
                .get(&next.config.url)
                .and_then(|cfg| cfg.auth_token.as_deref())
                != Some(next_token)
        })
    }

    /// iroh's ActiveRelayActor snapshots auth_token at spawn and reuses the same ClientBuilder
    /// on reconnect regardless of RelayMap edits. Callers must recreate the PeerEndpoint
    /// (close old, bind new) when this returns true so reconnects use the fresh grant.
    pub fn grant_needs_rotation(&self, now_unix_secs: u64, next_relays: &[Relay]) -> bool {
        if self.has_relay_auth_denied() {
            return true;
        }
        let state = self.route_state.read().unwrap();
        let Some(current_exp) = state.min_grant_exp_unix_secs else {
            return false;
        };
        let next_exp = next_relays
            .iter()
            .filter(|relay| state.routes.contains_key(&relay.config.url))
            .filter_map(Relay::grant_exp_unix_secs)
            .min();
        let Some(next_exp) = next_exp else {
            return false;
        };
        next_exp > current_exp
            && current_exp.saturating_sub(now_unix_secs) <= FLEET_GRANT_ROTATE_LEAD_SECS
    }

    pub async fn connect_route(
        &self,
        host_key: &DevicePublicKey,
        route: &RelayEndpoint,
    ) -> Result<PeerConnection> {
        let url = self
            .route_state
            .read()
            .unwrap()
            .routes
            .iter()
            .find(|(_, endpoint)| *endpoint == route)
            .map(|(url, _)| url.clone())
            .ok_or("relay is not configured on this endpoint")?;
        self.with_relay_auth(self.connect_via(
            host_key,
            [TransportAddr::Relay(url)],
            ConnectOptions::default(),
        ))
        .await
    }

    pub async fn connect_routes(
        &self,
        host_key: &DevicePublicKey,
        routes: &[RelayEndpoint],
    ) -> Result<PeerConnection> {
        let matching: Vec<TransportAddr> = self
            .route_state
            .read()
            .unwrap()
            .routes
            .iter()
            .filter(|(_, endpoint)| routes.contains(endpoint))
            .map(|(url, _)| TransportAddr::Relay(url.clone()))
            .collect();
        if matching.is_empty() {
            return Err("no matching relay is configured on this endpoint".into());
        }
        self.with_relay_auth(self.connect_via(host_key, matching, ConnectOptions::default()))
            .await
    }

    pub async fn connect_shared(&self, host_key: &DevicePublicKey) -> Result<PeerConnection> {
        self.with_relay_auth(self.dial(host_key)).await
    }

    pub async fn connect_relay_alpn(
        &self,
        key: &DevicePublicKey,
        alpn: &[u8],
    ) -> Result<Connection> {
        let addrs: Vec<TransportAddr> = self
            .route_state
            .read()
            .unwrap()
            .routes
            .keys()
            .cloned()
            .map(TransportAddr::Relay)
            .collect();
        let target = EndpointAddr::new(EndpointId::from_bytes(key.as_bytes())?).with_addrs(addrs);
        self.with_relay_auth(self.connect_addr(target, alpn)).await
    }

    async fn with_relay_auth<T>(&self, dial: impl Future<Output = Result<T>>) -> Result<T> {
        self.require_relays()?;
        let mut home = self.endpoint.home_relay_status();
        let mut statuses = home.get();
        tokio::pin!(dial);
        loop {
            // iroh only exposes home relay failures. Keep the configured routes and
            // credentials intact: other links can already be using those routes.
            let all_denied = {
                let state = self.route_state.read().unwrap();
                !state.routes.is_empty()
                    && state.routes.keys().all(|url| {
                        statuses
                            .iter()
                            .any(|status| status.url() == url && relay_auth_denied(status))
                    })
            };
            if all_denied {
                return Err(Box::new(RelayAuthRejected));
            }
            tokio::select! {
                biased;
                result = &mut dial => return result,
                update = home.updated() => statuses = update?,
            }
        }
    }

    pub async fn connect(&self, host_key: &DevicePublicKey) -> Result<PeerConnection> {
        self.require_relays()?;
        self.with_exclusive_relay_auth(self.dial(host_key), false, None)
            .await
    }

    async fn with_exclusive_relay_auth<T>(
        &self,
        dial: impl Future<Output = Result<T>>,
        has_direct_addrs: bool,
        budget: Option<Duration>,
    ) -> Result<T> {
        self.require_relays()?;
        let mut home = self.endpoint.home_relay_status();
        let mut rejected = BTreeMap::new();
        let no_home = self.check_relays_without_home();
        let result = async {
            tokio::pin!(dial);
            tokio::pin!(no_home);
            let mut statuses = home.get();
            let mut checked_without_home = false;
            let mut all_relays_denied = false;
            let deadline = tokio::time::sleep(budget.unwrap_or(Duration::ZERO));
            tokio::pin!(deadline);
            let has_budget = budget.is_some();

            loop {
                if !all_relays_denied {
                    let (route_count, to_check) = {
                        let state = self.route_state.read().unwrap();
                        let urls: Vec<RelayUrl> = statuses
                            .iter()
                            .filter(|status| {
                                state.routes.contains_key(status.url())
                                    && !rejected.contains_key(status.url())
                                    && relay_auth_denied(status)
                            })
                            .map(|status| status.url().clone())
                            .collect();
                        (state.routes.len(), urls)
                    };
                    for url in to_check {
                        if rejected.len() + 1 == route_count {
                            all_relays_denied = true;
                            break;
                        }
                        // iroh reports one home per transport. Remove only a
                        // confirmed rejection so discovery can select the next home.
                        if let Some(config) = self.endpoint.remove_relay(&url).await {
                            rejected.insert(url, config);
                        }
                    }
                    if all_relays_denied && !has_direct_addrs {
                        return Err(Box::new(RelayAuthRejected) as _);
                    }
                }
                tokio::select! {
                    biased;
                    result = &mut dial => return result,
                    () = &mut deadline, if has_budget => {
                        return Err(if all_relays_denied {
                            Box::new(RelayAuthRejected) as _
                        } else {
                            room_connect_timeout_error(budget.unwrap_or_default())
                        });
                    }
                    update = home.updated(), if !all_relays_denied => {
                        statuses = update.map_err(|_| "relay status watcher closed")?;
                    }
                    denied = &mut no_home, if !checked_without_home && !all_relays_denied => {
                        if denied? {
                            all_relays_denied = true;
                            if !has_direct_addrs {
                                return Err(Box::new(RelayAuthRejected) as _);
                            }
                        }
                        checked_without_home = true;
                    }
                }
            }
        }
        .await;
        for (url, config) in rejected {
            self.endpoint.insert_relay(url, config).await;
        }
        result
    }

    async fn check_relays_without_home(&self) -> Result<bool> {
        let mut reports = self.endpoint.net_report();
        let mut report = reports.get();
        while !report.is_some_and(|report| report.preferred_relay.is_none()) {
            report = reports.updated().await?;
        }
        // iroh does not publish errors from non-home relay connections.
        // Failed latency probes are not auth evidence: try an actual relay dial
        // with the same credentials and TLS policy for each unconfirmed route.
        let dns = self.endpoint.dns_resolver()?;
        let relays: Vec<Arc<RelayConfig>> = self
            .route_state
            .read()
            .unwrap()
            .relay_configs
            .values()
            .cloned()
            .map(Arc::new)
            .collect();
        if relays.is_empty() {
            return Ok(false);
        }
        let mut checks = JoinSet::new();
        for relay in relays {
            let mut client = ClientBuilder::new(
                relay.url.clone(),
                self.endpoint.secret_key().clone(),
                dns.clone(),
            )
            .tls_client_config(self.endpoint.tls_config().clone());
            if let Some(token) = &relay.auth_token {
                client = client.auth_token(token);
            }
            checks.spawn(async move {
                matches!(
                    timeout(Duration::from_secs(10), client.connect()).await,
                    Ok(Err(error)) if relay_http_auth_denied(&error)
                        || matches!(
                            error,
                            RelayConnectError::Handshake {
                                source: iroh_relay::protos::handshake::Error::ServerDeniedAuth { .. },
                                ..
                            }
                        )
                )
            });
        }
        while let Some(denied) = checks.join_next().await {
            if !denied? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn connect_via(
        &self,
        host_key: &DevicePublicKey,
        addresses: impl IntoIterator<Item = TransportAddr>,
        options: ConnectOptions,
    ) -> Result<PeerConnection> {
        let expected = EndpointId::from_bytes(host_key.as_bytes())?;
        let target = EndpointAddr::new(expected).with_addrs(addresses);
        // Dial immediately. Waiting for online here would serialize the relay
        // handshake behind local UDP address discovery on a cold endpoint.
        let dial = async {
            let connecting = self
                .endpoint
                .connect_with_opts(target, HOST_ALPN, options)
                .await?;
            Ok::<_, ConnectError>(connecting.await?)
        };
        let conn = dial
            .await
            .map_err(|cause| -> Box<dyn std::error::Error + Send + Sync> {
                match &cause {
                    ConnectError::Connection { source, .. }
                    | ConnectError::Connecting {
                        source: ConnectingError::ConnectionError { source, .. },
                        ..
                    } if is_peer_access_revoked(source) => Box::new(PeerAccessRevoked),
                    ConnectError::Connection { source, .. }
                    | ConnectError::Connecting {
                        source: ConnectingError::ConnectionError { source, .. },
                        ..
                    } if is_local_access_blocked(source) => Box::new(LocalAccessBlocked),
                    _ => Box::new(cause),
                }
            })?;
        if conn.remote_id() != expected {
            conn.close(0u32.into(), b"unexpected host identity");
            return Err("authenticated peer does not match the target Host".into());
        }
        Ok(PeerConnection {
            conn,
            host_key: *host_key,
            client_key: self.local_key,
        })
    }

    /// Dial only ticket routes configured on this endpoint. An explicit
    /// ticket pin must also be enforced by the endpoint's TLS configuration.
    pub async fn connect_ticket(&self, ticket: &SignedPairingTicket) -> Result<PeerConnection> {
        let payload = ticket.payload();
        let mut routes = Vec::new();
        {
            let route_state = self.route_state.read().unwrap();
            for route in &payload.relays {
                let url = RelayUrl::from(url::Url::parse(&route.url)?);
                let Some(configured) = route_state.routes.get(&url) else {
                    continue;
                };
                if let Some(pin) = &route.cert_sha256
                    && !configured
                        .cert_sha256
                        .as_ref()
                        .is_some_and(|value| value.eq_ignore_ascii_case(pin))
                {
                    return Err(
                        "configured relay pin does not match the signed pairing ticket".into(),
                    );
                }
                routes.push(TransportAddr::Relay(url));
            }
        }
        if routes.is_empty() {
            return Err("pairing ticket does not name a configured relay".into());
        }
        self.connect_via(
            &parse_peer_id(&payload.host_peer_id)?,
            routes,
            ConnectOptions::new().with_additional_alpns(vec![PAIRING_INFO_ALPN.to_vec()]),
        )
        .await
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }

    #[cfg(any(feature = "host", feature = "relay-server"))]
    pub(crate) fn connected_relays(
        &self,
        statuses: &[iroh::endpoint::RelayStatus],
    ) -> Vec<RelayEndpoint> {
        let state = self.route_state.read().unwrap();
        statuses
            .iter()
            .filter(|status| status.is_connected())
            .filter_map(|status| state.routes.get(status.url()).cloned())
            .collect()
    }

    /// Wait for a configured home relay to register. Outgoing connections
    /// do not require this startup step.
    #[cfg(any(feature = "host", feature = "relay-server"))]
    pub async fn wait_for_relay(&self) -> Result<Vec<RelayEndpoint>> {
        self.require_relays()?;
        let mut home = self.endpoint.home_relay_status();
        let mut reports = self.endpoint.net_report();
        let mut report = reports.get();
        let mut rejected = BTreeMap::new();
        let mut authentication_rejected = false;
        let ready = 'registration: loop {
            let statuses = home.get();
            let connected = self.connected_relays(&statuses);
            if !connected.is_empty() {
                break Ok(connected);
            }
            // A relay with an unreachable or failed TLS probe never becomes home.
            if report
                .take()
                .is_some_and(|report| report.preferred_relay.is_none())
            {
                break Err(if authentication_rejected {
                    relay_auth_rejected()
                } else {
                    "relay network probe failed; check connectivity and TLS trust".into()
                });
            }
            for status in &statuses {
                let url = status.url();
                if rejected.contains_key(url) {
                    continue;
                }
                if status.last_error().is_none() {
                    continue;
                }
                // Neither upstream error chains nor auth denial reasons are safe to display.
                authentication_rejected |= relay_auth_denied(status);
                if self.route_state.read().unwrap().routes.len() == rejected.len() + 1 {
                    break 'registration Err(if authentication_rejected {
                        relay_auth_rejected()
                    } else {
                        "relay connection failed; check connectivity and TLS trust".into()
                    });
                }
                // A failed home registration can win the network probe. Let
                // iroh select another home, then restore this candidate.
                if let Some(config) = self.endpoint.remove_relay(url).await {
                    rejected.insert(url.clone(), config);
                }
            }
            tokio::select! {
                () = self.endpoint.closed() => return Err("peer endpoint closed before relay registration".into()),
                update = home.updated() => { update.map_err(|_| "relay status watcher closed")?; }
                update = reports.updated() => report = update.map_err(|_| "relay network watcher closed")?,
            };
        };
        for (url, config) in rejected {
            self.endpoint.insert_relay(url, config).await;
        }
        ready
    }
}

fn relay_auth_denied(status: &iroh::endpoint::RelayStatus) -> bool {
    status.auth_denied_reason().is_some()
        || status
            .last_error()
            .is_some_and(|error| relay_http_auth_denied(error))
}

fn relay_http_auth_denied(error: &(dyn std::error::Error + 'static)) -> bool {
    use tokio_websockets::upgrade::Error::DidNotSwitchProtocols;

    // The WebSocket library can reject an upgrade before iroh sees a response.
    let mut cause = Some(error);
    while let Some(error) = cause {
        if matches!(error.downcast_ref(), Some(DidNotSwitchProtocols(401 | 403)))
            || matches!(
                error.downcast_ref::<RelayConnectError>(),
                Some(RelayConnectError::UnexpectedUpgradeStatus { code, .. })
                    if matches!(code.as_u16(), 401 | 403)
            )
        {
            return true;
        }
        cause = error.source();
    }
    false
}

/// The configured relay routes rejected the endpoint's authorization.
#[derive(Debug)]
pub struct RelayAuthRejected;

impl std::fmt::Display for RelayAuthRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("relay rejected authentication (missing or invalid relay Bearer token, or relay policy denied access)")
    }
}

impl std::error::Error for RelayAuthRejected {}

fn room_connect_timeout_error(budget: Duration) -> Box<dyn std::error::Error + Send + Sync> {
    let label = if budget.subsec_nanos() == 0 {
        format!("{}s", budget.as_secs())
    } else {
        format!("{}ms", budget.as_millis())
    };
    Box::new(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("room connection timed out after {label}"),
    ))
}

#[cfg(any(feature = "host", feature = "relay-server"))]
fn relay_auth_rejected() -> Box<dyn std::error::Error + Send + Sync> {
    Box::new(RelayAuthRejected)
}

#[derive(Clone)]
pub struct PeerConnection {
    conn: Connection,
    host_key: DevicePublicKey,
    client_key: DevicePublicKey,
}

#[derive(Clone)]
pub struct PathSummary {
    pub direct: bool,
    pub rtt: Duration,
    pub remote_addr: TransportAddr,
}

impl PathSummary {
    /// Never expose relay userinfo, path, query or fragment to diagnostics.
    pub fn remote_authority(&self) -> Option<String> {
        match &self.remote_addr {
            TransportAddr::Ip(addr) => Some(addr.to_string()),
            TransportAddr::Relay(url) => {
                Some(format!("{}:{}", url.host()?, url.port_or_known_default()?))
            }
            _ => None,
        }
    }
}

pub type PeerStream = Join<RecvStream, SendStream>;

impl PeerConnection {
    pub async fn open_bi(&self) -> Result<PeerStream> {
        self.open_bi_with_timeout(OPEN_BI_TIMEOUT).await
    }

    async fn open_bi_with_timeout(&self, budget: Duration) -> Result<PeerStream> {
        let (send, recv) = match tokio::time::timeout(budget, self.conn.open_bi()).await {
            Ok(result) => result?,
            Err(_) => {
                #[cfg(any(
                    feature = "host",
                    feature = "server-api-client",
                    feature = "relay-server"
                ))]
                tracing::warn!(
                    target: "maka_remote_transport::peer",
                    timeout_secs = budget.as_secs_f32(),
                    remote_id = %self.conn.remote_id(),
                    "timed out waiting for QUIC bidirectional stream budget"
                );
                return Err(Box::new(StreamBudgetExhausted { timeout: budget }));
            }
        };
        // iroh's SendStream::poll_shutdown finishes the send half.
        Ok(join(recv, send))
    }

    pub fn supports_pairing_info(&self) -> bool {
        self.conn.alpn() == PAIRING_INFO_ALPN
    }

    pub fn export_sas(&self) -> Result<String> {
        export_sas(&self.conn, &self.host_key, &self.client_key)
    }

    pub fn path_summary(&self) -> Option<PathSummary> {
        self.conn
            .paths()
            .iter()
            .find(|path| path.is_selected())
            .map(|path| PathSummary {
                direct: path.is_ip(),
                rtt: path.rtt(),
                remote_addr: path.remote_addr().clone(),
            })
    }

    pub fn stats(&self) -> ConnectionStats {
        self.conn.stats()
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"");
    }

    pub fn access_revoked(&self) -> bool {
        self.conn
            .close_reason()
            .as_ref()
            .is_some_and(is_peer_access_revoked)
    }

    pub fn local_access_blocked(&self) -> bool {
        self.conn
            .close_reason()
            .as_ref()
            .is_some_and(is_local_access_blocked)
    }

    pub async fn closed(&self) -> iroh::endpoint::ConnectionError {
        self.conn.closed().await
    }
}

#[derive(Debug)]
pub struct PeerAccessRevoked;

impl std::fmt::Display for PeerAccessRevoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("peer access revoked")
    }
}

impl std::error::Error for PeerAccessRevoked {}

#[derive(Debug)]
pub struct StreamBudgetExhausted {
    pub timeout: Duration,
}

impl std::fmt::Display for StreamBudgetExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "timed out after {:?} waiting for QUIC bidirectional stream budget",
            self.timeout
        )
    }
}

impl std::error::Error for StreamBudgetExhausted {}

#[derive(Debug)]
pub struct LocalAccessBlocked;

impl std::fmt::Display for LocalAccessBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Host disabled access for this device")
    }
}

impl std::error::Error for LocalAccessBlocked {}

fn is_local_access_blocked(error: &ConnectionError) -> bool {
    matches!(
        error,
        ConnectionError::ApplicationClosed(close) if u64::from(close.error_code) == u64::from(LOCAL_ACCESS_BLOCKED_CODE)
    )
}

fn is_peer_access_revoked(error: &ConnectionError) -> bool {
    let ConnectionError::ApplicationClosed(close) = error else {
        return false;
    };
    let code = u64::from(close.error_code);
    code == u64::from(PEER_ACCESS_REVOKED_CODE)
        // Hosts predating the dedicated code used these exact application-close frames.
        || (code == 0 && matches!(close.reason.as_ref(),
            b"peer access revoked" | b"peer access revoked during handshake"))
}

pub(crate) fn export_sas(
    conn: &Connection,
    host: &DevicePublicKey,
    client: &DevicePublicKey,
) -> Result<String> {
    let mut exporter = [0; 32];
    conn.export_keying_material(&mut exporter, SAS_EXPORTER_LABEL, b"")
        .map_err(|_| "could not export QUIC pairing key material")?;
    Ok(derive_handshake_sas(host, client, &exporter))
}

#[cfg(feature = "host")]
use maka_host_runtime::application::host::{Channel, Client, OpenChannel, PeerPairingReceipt};
#[cfg(feature = "host")]
use std::io;

#[cfg(feature = "host")]
impl PeerConnection {
    pub fn channel_opener(&self) -> OpenChannel {
        let peer = self.clone();
        Arc::new(move || {
            let peer = peer.clone();
            Box::pin(async move {
                Ok(Box::new(peer.open_bi().await.map_err(io::Error::other)?) as Channel)
            })
        })
    }

    pub async fn connect_client(&self) -> Result<Client> {
        Ok(Client::connect_authenticated_peer(self.channel_opener(), None).await?)
    }

    /// Call only after the user has confirmed the SAS on this connection.
    pub async fn redeem_pairing(
        &self,
        ticket: &SignedPairingTicket,
        device_label: Option<String>,
    ) -> Result<PeerPairingReceipt> {
        let payload = ticket.payload();
        if parse_peer_id(&payload.host_peer_id)? != self.host_key {
            return Err("pairing ticket is not for the authenticated Host".into());
        }
        let receipt = Client::redeem_peer_pairing(
            self.channel_opener(),
            payload.invite_secret.clone(),
            device_label,
            &payload.root_id,
        )
        .await?;
        if parse_peer_id(&receipt.peer_id)? != self.client_key {
            return Err("pairing receipt is not for the authenticated device".into());
        }
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    #[tokio::test]
    async fn wrong_route_is_rejected_by_the_quic_handshake() {
        timeout(Duration::from_secs(5), async {
            // Deliver the target's dial packets to another key, as a
            // dishonest relay could. This time inject the bad address at
            // iroh's routing boundary instead of implementing a fake relay.
            let imposter = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![HOST_ALPN.to_vec()])
                .clear_ip_transports()
                .bind_addr(SocketAddr::from(([127, 0, 0, 1], 0)))
                .unwrap()
                .bind()
                .await
                .unwrap();
            let target = DeviceIdentity::generate().unwrap().public_key();
            assert_ne!(imposter.id().as_bytes(), target.as_bytes());
            let identity = DeviceIdentity::generate().unwrap();
            let client = PeerEndpoint::bind_direct(&identity, vec![]).await.unwrap();
            let dial = client.connect_via(
                &target,
                [TransportAddr::Ip(imposter.bound_sockets()[0])],
                ConnectOptions::default(),
            );
            let accept = async { imposter.accept().await.unwrap().await };
            let (client_result, server_result) = tokio::join!(dial, accept);
            assert!(
                client_result.is_err(),
                "client exposed an application stream to an impostor"
            );
            assert!(server_result.is_err(), "impostor completed authentication");
            client.close().await;
            imposter.close().await;
        })
        .await
        .expect("an actual misrouted QUIC handshake must be attempted and rejected");
    }

    #[cfg(all(feature = "relay-server", feature = "host"))]
    #[tokio::test]
    async fn pinned_relay_leaf_must_be_currently_valid() {
        use crate::server::{RelayServer, RelayTls};
        use iroh_relay::client::ClientBuilder;
        use rcgen::{CertificateParams, KeyPair, date_time_ymd};
        timeout(Duration::from_secs(5), async {
            for (start, end, expected) in [(2000, 2001, "Expired"), (2999, 3000, "NotValidYet")] {
                let mut params = CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
                params.not_before = date_time_ymd(start, 1, 1);
                params.not_after = date_time_ymd(end, 1, 1);
                let key = KeyPair::generate().unwrap();
                let cert = params.self_signed(&key).unwrap();
                let tls = RelayTls::from_pem(cert.pem().as_bytes(), key.serialize_pem().as_bytes())
                    .unwrap();
                let relay = RelayServer::bind(
                    None,
                    Some("127.0.0.1:0".parse().unwrap()),
                    None,
                    Some(&tls),
                    None,
                )
                .await
                .unwrap();
                let route = Relay::new(
                    &RelayEndpoint {
                        url: format!("https://{}", relay.https_addr().unwrap()),
                        cert_sha256: relay.cert_sha256().map(hex::encode),
                        quic_port: None,
                    },
                    None,
                    None,
                )
                .unwrap();
                let identity = DeviceIdentity::generate().unwrap();
                let url = route.config.url.clone();
                let peer = PeerEndpoint::bind(&identity, &[route], true).await.unwrap();
                let result = ClientBuilder::new(
                    url,
                    SecretKey::from_bytes(identity.secret_bytes()),
                    peer.endpoint.dns_resolver().unwrap().clone(),
                )
                .tls_client_config(peer.endpoint.tls_config().clone())
                .connect()
                .await;
                let error =
                    result.expect_err("pinned relay completed TLS with an invalid validity window");
                assert!(format!("{error:#}").contains(expected), "{error:#}");
                let error = peer.wait_for_relay().await.unwrap_err();
                assert!(
                    error.to_string().contains("network probe failed"),
                    "{error}"
                );
                peer.close().await;
                relay.shutdown().await.unwrap();
            }
        })
        .await
        .expect("pinned relay validity check timed out");
    }

    #[test]
    fn sleep_resume_detected_triggers_only_on_clock_jumps_beyond_margin() {
        let base_wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let base_mono = Instant::now();
        let tick = SLEEP_WATCH_TICK;

        // Normal jitter within tick + margin does not trigger.
        assert!(!sleep_resume_detected(
            base_wall,
            base_wall + tick + Duration::from_secs(1),
            base_mono,
            base_mono + tick + Duration::from_secs(1),
            tick,
        ));

        // Wall-clock jump past threshold (macOS sleep where Instant pauses) triggers.
        assert!(sleep_resume_detected(
            base_wall,
            base_wall + tick + Duration::from_secs(5),
            base_mono,
            base_mono + tick,
            tick,
        ));

        // Monotonic jump past threshold (OSes where Instant includes suspend time) triggers.
        assert!(sleep_resume_detected(
            base_wall,
            base_wall + tick,
            base_mono,
            base_mono + tick + Duration::from_secs(5),
            tick,
        ));

        // Backward wall-clock adjustment (NTP step) does not spuriously trigger.
        assert!(!sleep_resume_detected(
            base_wall,
            base_wall - Duration::from_secs(30),
            base_mono,
            base_mono + tick,
            tick,
        ));
    }

    #[tokio::test]
    async fn peer_endpoint_supports_over_100_concurrent_bidi_streams() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        timeout(Duration::from_secs(10), async {
            let server_id = DeviceIdentity::generate().unwrap();
            let client_id = DeviceIdentity::generate().unwrap();
            let server = PeerEndpoint::bind_direct(&server_id, vec![HOST_ALPN.to_vec()])
                .await
                .unwrap();
            let client = PeerEndpoint::bind_direct(&client_id, vec![]).await.unwrap();
            let server_addrs: Vec<_> = server
                .addr()
                .ip_addrs()
                .copied()
                .map(TransportAddr::Ip)
                .collect();

            let done = std::sync::Arc::new(tokio::sync::Notify::new());
            let server_done = done.clone();
            let accept_task = tokio::spawn(async move {
                let conn = server.accept().await.unwrap().await.unwrap();
                let mut held = Vec::new();
                for _ in 0..128 {
                    let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                    let mut byte = [0u8; 1];
                    recv.read_exact(&mut byte).await.unwrap();
                    send.write_all(&byte).await.unwrap();
                    held.push((send, recv));
                }
                server_done.notified().await;
                drop(held);
                drop(conn);
                server.close().await;
            });

            let peer = client
                .connect_via(
                    &server_id.public_key(),
                    server_addrs,
                    ConnectOptions::default(),
                )
                .await
                .unwrap();

            let mut streams = Vec::with_capacity(128);
            for i in 0u8..128 {
                let mut stream = peer.open_bi().await.unwrap();
                stream.write_all(&[i]).await.unwrap();
                let mut echoed = [0u8; 1];
                stream.read_exact(&mut echoed).await.unwrap();
                assert_eq!(echoed[0], i);
                streams.push(stream);
            }
            assert_eq!(streams.len(), 128);
            drop(streams);
            done.notify_one();
            peer.close();
            accept_task.await.unwrap();
            client.close().await;
        })
        .await
        .expect("opening 128 concurrent bidi streams must not block on default 100-stream limit");
    }

    #[tokio::test]
    async fn open_bi_times_out_when_stream_budget_exhausted() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        timeout(Duration::from_secs(10), async {
            let server_id = DeviceIdentity::generate().unwrap();
            let client_id = DeviceIdentity::generate().unwrap();
            let tight_config = QuicTransportConfig::builder()
                .max_concurrent_bidi_streams(VarInt::from_u32(2))
                .build();
            let server = Endpoint::builder(presets::Minimal)
                .transport_config(tight_config)
                .crypto_provider(tls::provider())
                .secret_key(SecretKey::from_bytes(server_id.secret_bytes()))
                .alpns(vec![HOST_ALPN.to_vec()])
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr(SocketAddr::from(([127, 0, 0, 1], 0)))
                .unwrap()
                .bind()
                .await
                .unwrap();
            let server_addr = TransportAddr::Ip(server.bound_sockets()[0]);
            let client = PeerEndpoint::bind_direct(&client_id, vec![]).await.unwrap();

            let release = std::sync::Arc::new(tokio::sync::Notify::new());
            let done = std::sync::Arc::new(tokio::sync::Notify::new());
            let server_release = release.clone();
            let server_done = done.clone();
            let accept_task = tokio::spawn(async move {
                let conn = server.accept().await.unwrap().await.unwrap();
                let mut held = Vec::new();
                for _ in 0..2 {
                    let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                    let mut b = [0u8; 1];
                    recv.read_exact(&mut b).await.unwrap();
                    send.write_all(&b).await.unwrap();
                    held.push((send, recv));
                }
                server_release.notified().await;
                if let Some((mut send, mut recv)) = held.pop() {
                    let _ = send.finish();
                    let _ = recv.read_to_end(64).await;
                }
                let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                let mut b = [0u8; 1];
                recv.read_exact(&mut b).await.unwrap();
                send.write_all(&b).await.unwrap();
                server_done.notified().await;
                drop((held, send, recv, conn));
                server.close().await;
            });

            let peer = client
                .connect_via(
                    &server_id.public_key(),
                    [server_addr],
                    ConnectOptions::default(),
                )
                .await
                .unwrap();

            let mut s1 = peer.open_bi().await.unwrap();
            s1.write_all(&[1]).await.unwrap();
            let mut b = [0u8; 1];
            s1.read_exact(&mut b).await.unwrap();

            let mut s2 = peer.open_bi().await.unwrap();
            s2.write_all(&[2]).await.unwrap();
            s2.read_exact(&mut b).await.unwrap();

            let err = peer
                .open_bi_with_timeout(Duration::from_millis(150))
                .await
                .expect_err("3rd stream must fail when budget is 2");
            assert!(
                err.downcast_ref::<StreamBudgetExhausted>().is_some(),
                "expected StreamBudgetExhausted, got: {err}"
            );

            // Releasing one stream restores stream budget for subsequent open_bi calls.
            s2.shutdown().await.unwrap();
            drop(s2);
            release.notify_one();

            let mut s3 = peer
                .open_bi_with_timeout(Duration::from_secs(3))
                .await
                .expect("open_bi must succeed once a stream slot is freed");
            s3.write_all(&[3]).await.unwrap();
            s3.read_exact(&mut b).await.unwrap();
            assert_eq!(b[0], 3);

            drop(s1);
            drop(s3);
            done.notify_one();
            peer.close();
            accept_task.await.unwrap();
            client.close().await;
        })
        .await
        .expect("stream budget timeout test timed out");
    }

    async fn spawn_http_401_relay() -> (
        maka_remote_pairing::RelayEndpoint,
        std::sync::Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let denied = std::sync::Arc::new(tokio::sync::Notify::new());
        let denied_tx = denied.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let denied_tx = denied_tx.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match stream.read_line(&mut line).await {
                            Ok(0) | Err(_) => return,
                            Ok(_) if line == "\r\n" => break,
                            Ok(_) => {}
                        }
                    }
                    let _ = stream
                        .get_mut()
                        .write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    denied_tx.notify_waiters();
                });
            }
        });
        let endpoint = maka_remote_pairing::RelayEndpoint {
            url: format!("http://127.0.0.1:{port}"),
            cert_sha256: None,
            quic_port: None,
        };
        (endpoint, denied, task)
    }

    #[tokio::test]
    async fn connect_routes_alpn_times_out_with_stale_direct_and_unreachable_relay() {
        let stale_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let stale_direct = stale_udp.local_addr().unwrap();
        drop(stale_udp);

        let closed_tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = closed_tcp.local_addr().unwrap().port();
        drop(closed_tcp);

        let routes = RoomRoutes::from_endpoints(
            vec![maka_remote_pairing::RelayEndpoint {
                url: format!("http://127.0.0.1:{closed_port}"),
                cert_sha256: None,
                quic_port: None,
            }],
            vec![stale_direct],
        );
        let guest = PeerEndpoint::bind_room(&DeviceIdentity::generate().unwrap(), &routes)
            .await
            .unwrap();
        let target_peer = DeviceIdentity::generate().unwrap().public_key().to_string();

        let err = timeout(
            Duration::from_secs(4),
            guest.connect_routes_alpn_with_timeout(
                &target_peer,
                &routes,
                crate::ROOM_ALPN_V2,
                Duration::from_millis(600),
            ),
        )
        .await
        .expect("connect_routes_alpn must terminate within bounded timeout")
        .expect_err("unreachable direct and relay routes must fail");

        let io_err = err
            .downcast_ref::<std::io::Error>()
            .expect("timeout failure must return io::ErrorKind::TimedOut");
        assert_eq!(io_err.kind(), std::io::ErrorKind::TimedOut);
        assert!(err.to_string().contains("timed out"), "{err}");
        guest.close().await;
    }

    #[tokio::test]
    async fn connect_routes_alpn_reports_relay_auth_rejected_with_stale_direct_and_denied_relay() {
        let (relay_endpoint, _denied, relay_task) = spawn_http_401_relay().await;
        let target_peer = DeviceIdentity::generate().unwrap().public_key().to_string();

        // Relay-only route must fail fast via check_relays_without_home without waiting for budget.
        let relay_only = RoomRoutes::from_endpoints(vec![relay_endpoint.clone()], vec![]);
        let relay_guest =
            PeerEndpoint::bind_room(&DeviceIdentity::generate().unwrap(), &relay_only)
                .await
                .unwrap();
        let relay_err = timeout(
            Duration::from_secs(6),
            relay_guest.connect_routes_alpn_with_timeout(
                &target_peer,
                &relay_only,
                crate::ROOM_ALPN_V2,
                Duration::from_secs(15),
            ),
        )
        .await
        .expect("relay-only route must report auth rejection before full budget")
        .expect_err("401 relay-only route must fail");
        assert!(
            relay_err.is::<RelayAuthRejected>(),
            "expected RelayAuthRejected for relay-only route, got: {relay_err:#}"
        );
        relay_guest.close().await;

        // Hybrid route with stale direct address lets direct run to the full budget, then
        // surfaces RelayAuthRejected instead of a generic timeout once the budget expires.
        let stale_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let stale_direct = stale_udp.local_addr().unwrap();
        drop(stale_udp);
        let hybrid = RoomRoutes::from_endpoints(vec![relay_endpoint], vec![stale_direct]);
        let hybrid_guest = PeerEndpoint::bind_room(&DeviceIdentity::generate().unwrap(), &hybrid)
            .await
            .unwrap();
        let hybrid_err = timeout(
            Duration::from_secs(8),
            hybrid_guest.connect_routes_alpn_with_timeout(
                &target_peer,
                &hybrid,
                crate::ROOM_ALPN_V2,
                Duration::from_secs(4),
            ),
        )
        .await
        .expect("hybrid route must terminate at connect budget")
        .expect_err("stale direct + 401 relay must fail");
        assert!(
            hybrid_err.is::<RelayAuthRejected>(),
            "expected RelayAuthRejected at hybrid budget expiry, got: {hybrid_err:#}"
        );
        hybrid_guest.close().await;
        relay_task.abort();
    }

    #[tokio::test]
    async fn connect_routes_alpn_succeeds_over_delayed_direct_even_after_relay_denies_auth() {
        let (relay_endpoint, relay_denied, relay_task) = spawn_http_401_relay().await;
        let home_id = DeviceIdentity::generate().unwrap();
        // Reserve a loopback UDP port so early QUIC Initial packets get dropped until after the
        // relay has returned 401 and >2s have elapsed, proving direct fallback is never cut off early.
        let held_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let direct_addr = held_udp.local_addr().unwrap();
        let routes = RoomRoutes::from_endpoints(vec![relay_endpoint], vec![direct_addr]);
        let guest = PeerEndpoint::bind_room(&DeviceIdentity::generate().unwrap(), &routes)
            .await
            .unwrap();
        let target_peer = home_id.public_key().to_string();

        let (client, server) = timeout(Duration::from_secs(12), async {
            tokio::try_join!(
                guest.connect_routes_alpn_with_timeout(
                    &target_peer,
                    &routes,
                    crate::ROOM_ALPN_V2,
                    Duration::from_secs(10),
                ),
                async move {
                    relay_denied.notified().await;
                    tokio::time::sleep(Duration::from_millis(2200)).await;
                    drop(held_udp);
                    let home = Endpoint::builder(presets::Minimal)
                        .crypto_provider(tls::provider())
                        .secret_key(SecretKey::from_bytes(home_id.secret_bytes()))
                        .alpns(vec![crate::ROOM_ALPN_V2.to_vec()])
                        .relay_mode(RelayMode::Disabled)
                        .clear_ip_transports()
                        .bind_addr(direct_addr)?
                        .bind()
                        .await?;
                    let incoming = home.accept().await.ok_or("home endpoint closed")?;
                    let conn = incoming.await?;
                    Ok::<_, Box<dyn std::error::Error + Send + Sync>>((home, conn))
                }
            )
        })
        .await
        .expect("delayed direct path must connect within total budget after relay 401")
        .expect("delayed direct path must succeed despite earlier relay 401");

        let (home, server_conn) = server;
        assert_eq!(client.alpn(), crate::ROOM_ALPN_V2);
        assert_eq!(server_conn.alpn(), crate::ROOM_ALPN_V2);
        drop((client, server_conn));
        guest.close().await;
        home.close().await;
        relay_task.abort();
    }

    #[tokio::test]
    async fn dynamic_insert_and_remove_relay_updates_routes_and_trust() {
        let identity = DeviceIdentity::generate().unwrap();
        let route_a = RelayEndpoint {
            url: "https://relay-a.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("aa".repeat(32)),
        };
        let route_b = RelayEndpoint {
            url: "https://relay-b.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("bb".repeat(32)),
        };
        let conflicting_b = RelayEndpoint {
            url: "https://relay-b.example.test:8443".into(),
            quic_port: None,
            cert_sha256: Some("cc".repeat(32)),
        };
        let relay_a = Relay::new(&route_a, None, None).unwrap();
        let relay_b = Relay::new(&route_b, None, None).unwrap();
        let relay_conflict = Relay::new(&conflicting_b, None, None).unwrap();

        let ep = PeerEndpoint::bind(&identity, &[relay_a], true)
            .await
            .unwrap();
        assert!(ep.has_route(&route_a));
        assert!(!ep.has_route(&route_b));

        assert!(
            ep.ensure_relays(std::slice::from_ref(&relay_b))
                .await
                .unwrap()
        );
        assert!(ep.has_route(&route_a));
        assert!(ep.has_route(&route_b));
        assert!(!ep.ensure_relays(&[relay_b]).await.unwrap());

        let conflict_err = ep.insert_relay(&relay_conflict).await.unwrap_err();
        assert!(
            conflict_err.to_string().contains("TLS trust"),
            "unexpected conflict error: {conflict_err}"
        );

        let url_b: RelayUrl = route_b.url.parse().unwrap();
        assert!(ep.remove_relay(&url_b).await);
        assert!(!ep.has_route(&route_b));
        assert!(ep.has_route(&route_a));
        ep.close().await;
    }

    #[tokio::test]
    async fn insert_relay_rejects_same_url_conflicting_pin_and_prune_recovers_retired_hostname() {
        let identity = DeviceIdentity::generate().unwrap();
        let control_route = RelayEndpoint {
            url: "https://control.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("aa".repeat(32)),
        };
        let host_route_v1 = RelayEndpoint {
            url: "https://host-relay.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("bb".repeat(32)),
        };
        let same_url_evil_pin = RelayEndpoint {
            url: "https://control.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("cc".repeat(32)),
        };
        let host_route_v2 = RelayEndpoint {
            url: "https://host-relay.example.test:443".into(),
            quic_port: None,
            cert_sha256: Some("dd".repeat(32)),
        };

        let control_relay = Relay::new(&control_route, None, None).unwrap();
        let ep = PeerEndpoint::bind(&identity, &[control_relay], true)
            .await
            .unwrap();

        // Same URL with a conflicting cert pin must be rejected so a Host route can never
        // overwrite the control-plane relay's TLS trust policy.
        let evil = Relay::new(&same_url_evil_pin, None, None).unwrap();
        let err = ep
            .ensure_relays(std::slice::from_ref(&evil))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("TLS trust"),
            "same-URL pin conflict must be rejected: {err}"
        );
        assert!(ep.has_route(&control_route));
        assert!(!ep.has_route(&same_url_evil_pin));

        // Insert host_route_v1, then prune it away so its retired hostname policy is released
        // and a legitimately rotated certificate (host_route_v2) can be added cleanly.
        let v1 = Relay::new(&host_route_v1, None, None).unwrap();
        let v2 = Relay::new(&host_route_v2, None, None).unwrap();
        assert!(ep.ensure_relays(std::slice::from_ref(&v1)).await.unwrap());
        assert!(ep.ensure_relays(std::slice::from_ref(&v2)).await.is_err());

        assert_eq!(
            ep.prune_relays(std::slice::from_ref(&control_route)).await,
            1
        );
        assert!(ep.has_route(&control_route));
        assert!(!ep.has_route(&host_route_v1));

        assert!(ep.ensure_relays(std::slice::from_ref(&v2)).await.unwrap());
        assert!(ep.has_route(&host_route_v2));
        ep.close().await;
    }

    #[tokio::test]
    async fn network_change_watcher_starts_cleanly() {
        let watcher = NetworkChangeWatcher::start().await;
        assert!(
            watcher.is_ok(),
            "NetworkChangeWatcher must start cleanly: {:?}",
            watcher.err()
        );
    }
}
