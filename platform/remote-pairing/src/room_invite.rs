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

use crate::{
    DeviceIdentity, DevicePublicKey, PairingError, RELAY_GRANT_PREFIX, RelayEndpoint,
    RelayGrantScope, has_control_characters, parse_peer_id, parse_relay_grant_claims,
    valid_relay_bearer, validate_pairing_name,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
};

const PREFIX: &str = "maka://room-invite/v1?payload=";
const DOMAIN: &[u8] = b"maka.room.invite.v1\0";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomMode {
    Collaborate,
    ChatOnly,
}

impl RoomMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collaborate => "collaborate",
            Self::ChatOnly => "chat_only",
        }
    }
}

/// A relay route in a Room invite or guest membership, optionally carrying a scoped
/// mrg1 relay grant (RoomInvite in invites, peer-bound RoomMember once joined).
/// Keeps generic RelayEndpoint credential-free and structurally rejects raw root secrets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomRelayRoute {
    #[serde(flatten)]
    pub endpoint: RelayEndpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_grant: Option<String>,
}

impl fmt::Debug for RoomRelayRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomRelayRoute")
            .field("endpoint", &self.endpoint)
            .field(
                "relay_grant",
                &self.relay_grant.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

impl From<RelayEndpoint> for RoomRelayRoute {
    fn from(endpoint: RelayEndpoint) -> Self {
        Self {
            endpoint,
            relay_grant: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomRoutes {
    pub relays: Vec<RoomRelayRoute>,
    pub direct_addrs: Vec<SocketAddr>,
}

fn unicast(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    !ip.is_unspecified() && !ip.is_multicast() && !matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
}

fn is_loopback_relay_url(endpoint: &RelayEndpoint) -> bool {
    let Ok(url) = url::Url::parse(&endpoint.url) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.to_canonical().is_loopback(),
        Some(url::Host::Domain(domain)) => {
            let trimmed = domain.trim_end_matches('.');
            trimmed.eq_ignore_ascii_case("localhost")
                || trimmed
                    .rsplit_once('.')
                    .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("localhost"))
        }
        None => false,
    }
}

impl RoomRoutes {
    pub fn from_endpoints(relays: Vec<RelayEndpoint>, direct_addrs: Vec<SocketAddr>) -> Self {
        Self {
            relays: relays.into_iter().map(RoomRelayRoute::from).collect(),
            direct_addrs,
        }
    }

    pub fn has_grants(&self) -> bool {
        self.relays.iter().any(|route| route.relay_grant.is_some())
    }

    pub fn stripped_grants(&self) -> Self {
        Self {
            relays: self
                .relays
                .iter()
                .map(|route| RoomRelayRoute {
                    endpoint: route.endpoint.clone(),
                    relay_grant: None,
                })
                .collect(),
            direct_addrs: self.direct_addrs.clone(),
        }
    }

    /// Compare route identities (endpoints + direct addresses) while ignoring rotated relay grants.
    pub fn same_route_endpoints(&self, other: &Self) -> bool {
        self.direct_addrs == other.direct_addrs
            && self.relays.len() == other.relays.len()
            && self
                .relays
                .iter()
                .zip(other.relays.iter())
                .all(|(a, b)| a.endpoint == b.endpoint)
    }

    /// Returns true when every configured relay and direct address targets loopback
    /// (`127.0.0.1`, `::1`, or `localhost`).
    pub fn is_loopback_only(&self) -> bool {
        (!self.relays.is_empty() || !self.direct_addrs.is_empty())
            && self
                .relays
                .iter()
                .all(|route| is_loopback_relay_url(&route.endpoint))
            && self
                .direct_addrs
                .iter()
                .all(|addr| addr.ip().to_canonical().is_loopback())
    }

    /// Returns true when replacing `self` with `next` would downgrade a non-loopback
    /// remote route to a loopback-only route that cannot reach another machine.
    pub fn would_downgrade_to_loopback(&self, next: &Self) -> bool {
        (!self.relays.is_empty() || !self.direct_addrs.is_empty())
            && !self.is_loopback_only()
            && next.is_loopback_only()
    }

    pub fn validate(&self) -> Result<(), PairingError> {
        use PairingError::Field;
        if self.relays.is_empty() && self.direct_addrs.is_empty() {
            return Err(Field("routes"));
        }
        for relay in &self.relays {
            let url = relay.endpoint.validate()?.url;
            if url.query().is_some()
                || match url.host() {
                    Some(url::Host::Ipv4(ip)) => !unicast(ip.into()),
                    Some(url::Host::Ipv6(ip)) => !unicast(ip.into()),
                    _ => false,
                }
            {
                return Err(Field("relay.url"));
            }
            if let Some(grant) = &relay.relay_grant
                && (!grant.starts_with(RELAY_GRANT_PREFIX)
                    || !valid_relay_bearer(grant)
                    || parse_relay_grant_claims(grant).is_err())
            {
                return Err(Field("relay.relayGrant"));
            }
        }
        for addr in &self.direct_addrs {
            if addr.port() == 0
                || !unicast(addr.ip())
                || matches!(addr, SocketAddr::V6(v6) if v6.scope_id() != 0 || v6.flowinfo() != 0)
            {
                return Err(Field("directAddrs"));
            }
        }
        Ok(())
    }

    pub fn validate_invite(&self) -> Result<(), PairingError> {
        use PairingError::Field;
        self.validate()?;
        for route in &self.relays {
            if let Some(grant) = &route.relay_grant {
                let claims =
                    parse_relay_grant_claims(grant).map_err(|_| Field("relay.relayGrant"))?;
                if claims.scope != RelayGrantScope::RoomInvite || claims.sub.is_some() {
                    return Err(Field("relay.relayGrant"));
                }
            }
        }
        Ok(())
    }

    pub fn validate_member(&self, expected_peer: &DevicePublicKey) -> Result<(), PairingError> {
        use PairingError::Field;
        self.validate()?;
        for route in &self.relays {
            if let Some(grant) = &route.relay_grant {
                let claims =
                    parse_relay_grant_claims(grant).map_err(|_| Field("relay.relayGrant"))?;
                if claims.scope != RelayGrantScope::RoomMember || claims.sub != Some(*expected_peer)
                {
                    return Err(Field("relay.relayGrant"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomInvite {
    pub invite_id: String,
    pub room_id: String,
    pub room_title: String,
    pub host_name: String,
    pub home_root_id: String,
    pub home_peer_id: String,
    pub redeem_secret: String,
    pub mode: RoomMode,
    pub routes: RoomRoutes,
    pub expires_at_ms: u64,
}

impl fmt::Debug for RoomInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoomInvite")
            .field("invite_id", &self.invite_id)
            .field("room_id", &self.room_id)
            .finish_non_exhaustive()
    }
}

impl RoomInvite {
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        identity: &DeviceIdentity,
        room_id: String,
        room_title: String,
        host_name: String,
        home_root_id: String,
        mode: RoomMode,
        routes: RoomRoutes,
        expires_at_ms: u64,
        now_ms: u64,
    ) -> Result<(Self, String), PairingError> {
        let mut random = [0; 48];
        getrandom::fill(&mut random).map_err(PairingError::Random)?;
        let invite = Self {
            invite_id: hex::encode(&random[..16]),
            room_id,
            room_title,
            host_name,
            home_root_id,
            home_peer_id: identity.public_key().to_string(),
            redeem_secret: hex::encode(&random[16..]),
            mode,
            routes,
            expires_at_ms,
        };
        invite.validate(now_ms)?;
        let payload = serde_json::to_vec(&invite)?;
        let signature = identity.sign(DOMAIN, &payload);
        let encoded = URL_SAFE_NO_PAD.encode([signature.as_slice(), &payload].concat());
        Ok((invite, format!("{PREFIX}{encoded}")))
    }

    pub fn parse(uri: &str, now_ms: u64) -> Result<Self, PairingError> {
        let encoded = uri.strip_prefix(PREFIX).ok_or(PairingError::Uri)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| PairingError::Uri)?;
        let (signature, payload) = bytes.split_first_chunk().ok_or(PairingError::Signature)?;
        let invite: Self = serde_json::from_slice(payload)?;
        parse_peer_id(&invite.home_peer_id)?.verify(DOMAIN, payload, signature)?;
        invite.validate(now_ms)?;
        Ok(invite)
    }

    pub fn secret_hash(&self) -> [u8; 32] {
        Sha256::digest(self.redeem_secret.as_bytes()).into()
    }

    fn validate(&self, now_ms: u64) -> Result<(), PairingError> {
        use PairingError::Field;
        if self.expires_at_ms <= now_ms {
            return Err(PairingError::Expired);
        }
        for (key, value) in [
            ("roomId", &self.room_id),
            ("homeRootId", &self.home_root_id),
        ] {
            if value.is_empty()
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                return Err(Field(key));
            }
        }
        if self.room_title.trim().is_empty() || has_control_characters(&self.room_title) {
            return Err(Field("roomTitle"));
        }
        if validate_pairing_name(&self.host_name) != Ok(self.host_name.as_str()) {
            return Err(Field("hostName"));
        }
        hex::decode_to_slice(&self.invite_id, &mut [0; 16]).map_err(|_| Field("inviteId"))?;
        hex::decode_to_slice(&self.redeem_secret, &mut [0; 32])
            .map_err(|_| Field("redeemSecret"))?;
        self.routes.validate_invite()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay_routes(urls: &[&str], direct_addrs: Vec<SocketAddr>) -> RoomRoutes {
        RoomRoutes::from_endpoints(
            urls.iter()
                .map(|url| RelayEndpoint {
                    url: (*url).to_owned(),
                    quic_port: None,
                    cert_sha256: None,
                })
                .collect(),
            direct_addrs,
        )
    }

    #[test]
    fn loopback_only_detection_handles_v4_v6_localhost_and_mixed_routes() {
        assert!(relay_routes(&["http://127.0.0.1:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&["http://127.0.0.2:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&["http://localhost:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&["http://LOCALHOST.:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&["http://relay.localhost:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&["https://[::1]:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&["https://[::ffff:127.0.0.1]:3340/"], vec![]).is_loopback_only());
        assert!(relay_routes(&[], vec!["127.0.0.1:9000".parse().unwrap()]).is_loopback_only());
        assert!(relay_routes(&[], vec!["[::1]:9000".parse().unwrap()]).is_loopback_only());
        assert!(
            relay_routes(&[], vec!["[::ffff:127.0.0.1]:9000".parse().unwrap()]).is_loopback_only()
        );

        assert!(!relay_routes(&[], vec![]).is_loopback_only());
        assert!(!relay_routes(&["https://relay.example.com/"], vec![]).is_loopback_only());
        assert!(
            !relay_routes(
                &["http://127.0.0.1:3340/", "https://relay.example.com/"],
                vec![]
            )
            .is_loopback_only()
        );
        assert!(
            !relay_routes(
                &["http://127.0.0.1:3340/"],
                vec!["192.168.1.5:9000".parse().unwrap()]
            )
            .is_loopback_only()
        );
        assert!(!relay_routes(&[], vec!["192.168.1.5:9000".parse().unwrap()]).is_loopback_only());
    }

    #[test]
    fn would_downgrade_to_loopback_blocks_remote_to_loopback_but_allows_local_tests() {
        let empty = relay_routes(&[], vec![]);
        let remote = relay_routes(&["https://relay.example.com/"], vec![]);
        let remote_alt = relay_routes(&["https://relay-2.example.com/"], vec![]);
        let loopback = relay_routes(&["http://127.0.0.1:3340/"], vec![]);
        let loopback_alt = relay_routes(&["https://127.0.0.1:4443/"], vec![]);

        assert!(!empty.would_downgrade_to_loopback(&loopback));
        assert!(remote.would_downgrade_to_loopback(&loopback));
        assert!(!remote.would_downgrade_to_loopback(&remote_alt));
        assert!(!loopback.would_downgrade_to_loopback(&loopback_alt));
        assert!(!loopback.would_downgrade_to_loopback(&remote));
    }
}
