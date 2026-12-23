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

use crate::{PeerEndpoint, Relay, Result};
use hyper::{Request, client::conn::http1, header::HOST};
use hyper_util::rt::TokioIo;
use iroh::endpoint::Connection;
use maka_remote_pairing::{DeviceIdentity, DevicePublicKey, RelayEndpoint, parse_peer_id};
use reqwest::{Body, RequestBuilder, Response, Url};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{
    io::join,
    sync::Mutex,
    time::{Instant, timeout_at},
};

pub const SERVER_API_ALPN: &[u8] = b"maka-server-api/v1";

pub fn lookup_relay_grant<'a>(grants: &'a BTreeMap<String, String>, url: &str) -> Option<&'a str> {
    if let Some(token) = grants.get(url) {
        return Some(token.as_str());
    }
    let target = Url::parse(url).ok()?;
    grants.iter().find_map(|(key, token)| {
        Url::parse(key)
            .ok()
            .filter(|parsed| *parsed == target)
            .map(|_| token.as_str())
    })
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProfile {
    pub control_peer_id: String,
    pub control_relays: Vec<RelayEndpoint>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub relay_grants: BTreeMap<String, String>,
}

impl ServerProfile {
    pub fn target(&self) -> Result<ServerRelayTarget> {
        self.target_with_relay_only(false)
    }

    pub fn target_with_relay_only(&self, relay_only: bool) -> Result<ServerRelayTarget> {
        Ok(ServerRelayTarget {
            server_peer_id: self.control_peer_id.clone(),
            relays: self
                .control_relays
                .iter()
                .map(|route| {
                    let token =
                        lookup_relay_grant(&self.relay_grants, &route.url).map(str::to_owned);
                    Relay::new(route, None, token)
                })
                .collect::<Result<_>>()?,
            relay_only,
        })
    }

    pub fn with_grants_from(&self, grants: &BTreeMap<String, String>) -> Self {
        let mut updated = self.clone();
        updated.relay_grants = self
            .control_relays
            .iter()
            .filter_map(|route| {
                lookup_relay_grant(grants, &route.url)
                    .map(|token| (route.url.clone(), token.to_owned()))
            })
            .collect();
        updated
    }

    pub fn locator(&self) -> Result<String> {
        let mut url = Url::parse("maka://server/v1")?;
        self.append_to(&mut url)?;
        Ok(url.into())
    }

    pub fn append_to(&self, url: &mut Url) -> Result<()> {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("controlPeerId", &self.control_peer_id)
            .append_pair(
                "controlRelays",
                &serde_json::to_string(&self.control_relays)?,
            );
        if !self.relay_grants.is_empty() {
            query.append_pair("relayGrants", &serde_json::to_string(&self.relay_grants)?);
        }
        Ok(())
    }

    pub fn from_url(input: &str) -> Result<Option<Self>> {
        if !input.starts_with("maka://server/") {
            return Ok(None);
        }
        let url = Url::parse(input)?;
        if url.path() != "/v1" {
            return Err("unsupported Maka Server link".into());
        }
        let mut peer = None;
        let mut relays = None;
        let mut relay_grants = BTreeMap::new();
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "controlPeerId" => peer = Some(value.into_owned()),
                "controlRelays" => relays = Some(serde_json::from_str(&value)?),
                "relayGrants" => relay_grants = serde_json::from_str(&value)?,
                _ => {}
            }
        }
        match (peer, relays) {
            (Some(control_peer_id), Some(control_relays)) => Ok(Some(Self {
                control_peer_id,
                control_relays,
                relay_grants,
            })),
            (None, None) => Ok(None),
            _ => Err("incomplete Maka Server control route".into()),
        }
    }
}

pub struct ServerInvitation {
    pub server_url: String,
    pub server_urls: Vec<String>,
    pub token: String,
    pub cert_sha256: Option<String>,
}

impl ServerInvitation {
    pub fn parse(uri: &str) -> Result<Self> {
        let link = Url::parse(uri)?;
        if link.scheme() != "maka" || link.host_str() != Some("server") || link.path() != "/v1" {
            return Err("invalid Maka Server invitation".into());
        }
        let field = |key: &str| {
            link.query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
        };
        let profile = ServerProfile::from_url(uri)?;
        let http_url = field("url");
        let cert_sha256 = field("pin");
        let mut server_urls: Vec<String> = Vec::new();
        let keep_fallback = |candidate: &str| {
            !candidate.is_empty()
                && (profile.is_none()
                    || is_authenticated_https_fallback(candidate, cert_sha256.is_some()))
        };
        if profile.is_some()
            && let Some(url) = &http_url
            && keep_fallback(url)
        {
            server_urls.push(url.clone());
        }
        for (k, v) in link.query_pairs() {
            if k == "alt" {
                let alt = v.into_owned();
                if keep_fallback(&alt) && !server_urls.contains(&alt) {
                    server_urls.push(alt);
                }
            }
        }
        Ok(Self {
            server_url: match profile {
                Some(profile) => profile.locator()?,
                None => http_url.ok_or("missing server URL")?,
            },
            server_urls,
            token: field("invite").ok_or("missing invitation token")?,
            cert_sha256,
        })
    }
}

/// Returns whether raw is a server-authenticated HTTPS fallback URL for a relay-profile member.
/// Plaintext http:// is always rejected, and unpinned loopback/IP URLs are rejected so a local
/// Maka Server on the same machine can never intercept credentials meant for a remote server.
pub fn is_authenticated_https_fallback(raw: &str, has_tls_pin: bool) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if has_tls_pin {
        return true;
    }
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    let parsed_ip = trimmed.parse::<std::net::IpAddr>().ok();
    let is_loopback =
        host.eq_ignore_ascii_case("localhost") || parsed_ip.is_some_and(|ip| ip.is_loopback());
    !is_loopback && parsed_ip.is_none()
}

pub struct ServerRelayTarget {
    pub server_peer_id: String,
    pub relays: Vec<Relay>,
    pub relay_only: bool,
}

pub struct ServerApiRelayTransport {
    endpoint: Arc<PeerEndpoint>,
    owned_endpoint: bool,
    server: DevicePublicKey,
    connection: Mutex<Option<Connection>>,
}

impl ServerApiRelayTransport {
    pub async fn bind(target: ServerRelayTarget) -> Result<Self> {
        Self::bind_with_identity(target, None).await
    }

    pub async fn bind_with_identity(
        target: ServerRelayTarget,
        identity: Option<&DeviceIdentity>,
    ) -> Result<Self> {
        let server = parse_peer_id(&target.server_peer_id)?;
        let generated;
        let identity = match identity {
            Some(identity) => identity,
            None => {
                generated = DeviceIdentity::generate()?;
                &generated
            }
        };
        let endpoint =
            Arc::new(PeerEndpoint::bind(identity, &target.relays, target.relay_only).await?);
        Ok(Self {
            endpoint,
            owned_endpoint: true,
            server,
            connection: Mutex::new(None),
        })
    }

    pub fn from_endpoint(endpoint: Arc<PeerEndpoint>, server_peer_id: &str) -> Result<Self> {
        let server = parse_peer_id(server_peer_id)?;
        Ok(Self {
            endpoint,
            owned_endpoint: false,
            server,
            connection: Mutex::new(None),
        })
    }

    pub fn endpoint(&self) -> Arc<PeerEndpoint> {
        self.endpoint.clone()
    }

    pub fn server_peer_id(&self) -> String {
        self.server.to_string()
    }

    pub fn min_grant_exp_unix_secs(&self) -> Option<u64> {
        self.endpoint.min_grant_exp_unix_secs()
    }

    pub fn is_closed(&self) -> bool {
        self.endpoint.is_closed()
    }

    pub fn has_relay_auth_denied(&self) -> bool {
        self.endpoint.has_relay_auth_denied()
    }

    pub fn has_newer_valid_grant(&self, now_unix_secs: u64, next_relays: &[Relay]) -> bool {
        self.endpoint
            .has_newer_valid_grant(now_unix_secs, next_relays)
    }

    pub fn grant_needs_rotation(&self, now_unix_secs: u64, next_relays: &[Relay]) -> bool {
        self.endpoint
            .grant_needs_rotation(now_unix_secs, next_relays)
    }

    pub fn shares_endpoint(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.endpoint, &other.endpoint)
    }

    pub async fn close(&self) {
        if self.owned_endpoint {
            self.endpoint.close().await;
        }
    }

    pub async fn close_if_exclusive(&self) {
        if self.owned_endpoint && Arc::strong_count(&self.endpoint) == 1 {
            self.endpoint.close().await;
        }
    }

    pub fn request_client(&self) -> Result<reqwest::Client> {
        request_client()
    }

    pub fn origin(&self) -> Url {
        Url::parse(&format!("maka://{}/", self.server)).expect("canonical peer ID")
    }

    async fn connection(&self, replace_stable_id: Option<usize>) -> Result<(Connection, bool)> {
        let mut slot = self.connection.lock().await;
        if let Some(conn) = &*slot
            && conn.close_reason().is_none()
            && replace_stable_id != Some(conn.stable_id())
        {
            return Ok((conn.clone(), true));
        }
        let conn = self
            .endpoint
            .connect_relay_alpn(&self.server, SERVER_API_ALPN)
            .await?;
        *slot = Some(conn.clone());
        Ok((conn, false))
    }

    pub async fn send(
        &self,
        request: RequestBuilder,
        default_timeout: Duration,
    ) -> Result<Response> {
        let request = request.build().map_err(reqwest::Error::without_url)?;
        let deadline = Instant::now() + request.timeout().copied().unwrap_or(default_timeout);
        let mut request: Request<Body> = request.try_into().map_err(reqwest::Error::without_url)?;
        *request.uri_mut() = request
            .uri()
            .path_and_query()
            .expect("API path")
            .clone()
            .into();
        request
            .headers_mut()
            .entry(HOST)
            .or_insert(self.server.to_string().parse()?);
        timeout_at(deadline, async {
            let (conn, cached) = self.connection(None).await?;
            let (send, recv) = match conn.open_bi().await {
                Ok(stream) => stream,
                Err(_) if cached => {
                    let (fresh, _) = self.connection(Some(conn.stable_id())).await?;
                    fresh.open_bi().await?
                }
                Err(error) => return Err(error.into()),
            };
            let (mut sender, driver) = http1::handshake(TokioIo::new(join(recv, send))).await?;
            tokio::spawn(async move {
                match timeout_at(deadline, driver.with_upgrades()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::debug!(%error, "Maka Server control stream closed"),
                    Err(_) => tracing::debug!("Maka Server control stream timed out"),
                }
            });
            let response = sender.send_request(request).await?;
            Ok(response.map(Body::wrap).into())
        })
        .await?
    }
}

fn request_client() -> Result<reqwest::Client> {
    let tls = rustls::ClientConfig::builder_with_provider(crate::tls::provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .no_proxy()
        .use_preconfigured_tls(tls)
        .build()?)
}

impl Drop for ServerApiRelayTransport {
    fn drop(&mut self) {
        if !self.owned_endpoint || Arc::strong_count(&self.endpoint) > 1 {
            return;
        }
        let endpoint = self.endpoint.endpoint.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                endpoint.close().await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_client_builds_without_global_crypto_provider() {
        request_client().unwrap();
    }

    #[test]
    fn authenticated_https_fallback_rejects_plaintext_and_unpinned_loopback() {
        assert!(!is_authenticated_https_fallback(
            "http://127.0.0.1:3341/",
            false
        ));
        assert!(!is_authenticated_https_fallback(
            "http://127.0.0.1:3341/",
            true
        ));
        assert!(!is_authenticated_https_fallback(
            "http://maka.example.com:3341/",
            false
        ));
        assert!(!is_authenticated_https_fallback(
            "https://127.0.0.1:3341/",
            false
        ));
        assert!(!is_authenticated_https_fallback(
            "https://localhost:3341/",
            false
        ));
        assert!(!is_authenticated_https_fallback(
            "https://[::1]:3341/",
            false
        ));
        assert!(!is_authenticated_https_fallback(
            "https://192.168.1.10:3341/",
            false
        ));
        assert!(is_authenticated_https_fallback(
            "https://maka.example.com:3341/",
            false
        ));
        assert!(is_authenticated_https_fallback(
            "https://192.168.1.10:3341/",
            true
        ));
        assert!(is_authenticated_https_fallback(
            "https://127.0.0.1:3341/",
            true
        ));

        let peer = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let relays = serde_json::json!([{"url": "https://relay.example.com/"}]).to_string();
        let uri = format!(
            "maka://server/v1?controlPeerId={peer}&controlRelays={}&url={}&alt={}&alt={}&invite=tok1",
            url::form_urlencoded::byte_serialize(relays.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(b"http://127.0.0.1:3341/").collect::<String>(),
            url::form_urlencoded::byte_serialize(b"https://localhost:3341/").collect::<String>(),
            url::form_urlencoded::byte_serialize(b"https://maka.example.com:3341/")
                .collect::<String>(),
        );
        let parsed = ServerInvitation::parse(&uri).expect("parse profile invite");
        assert_eq!(parsed.server_urls, vec!["https://maka.example.com:3341/"]);
    }
}
