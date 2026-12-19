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
    DeviceIdentity, PairingError, RelayEndpoint, has_control_characters, parse_peer_id,
    validate_pairing_name,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomRoutes {
    pub relays: Vec<RelayEndpoint>,
    pub direct_addrs: Vec<SocketAddr>,
}

fn unicast(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    !ip.is_unspecified() && !ip.is_multicast() && !matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
}

impl RoomRoutes {
    pub fn validate(&self) -> Result<(), PairingError> {
        use PairingError::Field;
        if self.relays.is_empty() && self.direct_addrs.is_empty() {
            return Err(Field("routes"));
        }
        for relay in &self.relays {
            let url = relay.validate()?.url;
            if url.query().is_some()
                || match url.host() {
                    Some(url::Host::Ipv4(ip)) => !unicast(ip.into()),
                    Some(url::Host::Ipv6(ip)) => !unicast(ip.into()),
                    _ => false,
                }
            {
                return Err(Field("relay.url"));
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
        self.routes.validate()
    }
}
