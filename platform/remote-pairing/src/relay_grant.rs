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

use crate::{DevicePublicKey, parse_peer_id, valid_relay_bearer};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use thiserror::Error;
use zeroize::Zeroizing;

pub const RELAY_GRANT_PREFIX: &str = "mrg1.";
const RELAY_GRANT_VERSION: u8 = 1;
const RELAY_GRANT_DOMAIN: &[u8] = b"maka.relay.grant.v1\0";
const MAC_BYTES: usize = 32;
const MAC_B64_LEN: usize = 43;
pub const MAX_RELAY_GRANT_BYTES: usize = 1024;
pub const FLEET_GRANT_BUCKET_SECS: u64 = 24 * 3600;
pub const FLEET_GRANT_MIN_TTL_SECS: u64 = 29 * 24 * 3600;
pub const FLEET_GRANT_ROTATE_LEAD_SECS: u64 = 7 * 24 * 3600;
pub const ROOM_MEMBER_GRANT_BUCKET_SECS: u64 = FLEET_GRANT_BUCKET_SECS;
pub const ROOM_MEMBER_GRANT_MIN_TTL_SECS: u64 = FLEET_GRANT_MIN_TTL_SECS;
pub const ROOM_INVITE_GRANT_MAX_TTL_SECS: u64 = 30 * 24 * 3600;

/// Compute the deterministic bucketed expiry for a rolling grant window of [min_ttl, min_ttl + bucket].
pub const fn bucketed_rolling_exp(now_unix_secs: u64, min_ttl_secs: u64, bucket_secs: u64) -> u64 {
    ((now_unix_secs / bucket_secs) + 1)
        .saturating_mul(bucket_secs)
        .saturating_add(min_ttl_secs)
}
const MAX_RELAY_GRANT_PAYLOAD_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayGrantScope {
    ServerJoin,
    Fleet,
    RoomInvite,
    RoomMember,
}

impl RelayGrantScope {
    pub const fn requires_peer_binding(self) -> bool {
        matches!(self, Self::Fleet | Self::RoomMember)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRelayGrant {
    pub scope: RelayGrantScope,
    pub sub: Option<DevicePublicKey>,
    pub exp_unix_secs: u64,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum RelayGrantError {
    #[error("invalid relay root secret")]
    InvalidSecret,
    #[error("relay grant expiry must be non-zero")]
    InvalidExpiry,
    #[error("relay grant scope requires a bound peer identity")]
    MissingSubject,
    #[error("relay grant exceeds maximum allowed length")]
    TooLong,
    #[error("malformed relay grant")]
    Malformed,
    #[error("relay grant MAC verification failed")]
    InvalidMac,
    #[error("unsupported relay grant version")]
    UnsupportedVersion,
    #[error("relay grant has expired")]
    Expired,
    #[error("relay grant subject does not match the connecting peer")]
    PeerMismatch,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayGrantPayload {
    v: u8,
    scope: RelayGrantScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sub: Option<String>,
    exp: u64,
}

/// Zeroizing wrapper around a relay root secret and its SHA-256 digest.
#[derive(Clone)]
pub struct RelaySecret {
    secret: Zeroizing<String>,
    root_digest: [u8; 32],
}

impl fmt::Debug for RelaySecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RelaySecret([REDACTED])")
    }
}

impl RelaySecret {
    pub fn new(secret: &str) -> Result<Self, RelayGrantError> {
        if !valid_relay_bearer(secret) {
            return Err(RelayGrantError::InvalidSecret);
        }
        let root_digest: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
        Ok(Self {
            secret: Zeroizing::new(secret.to_owned()),
            root_digest,
        })
    }

    pub fn root_digest(&self) -> &[u8; 32] {
        &self.root_digest
    }

    pub fn mint_grant(
        &self,
        scope: RelayGrantScope,
        sub: Option<DevicePublicKey>,
        exp_unix_secs: u64,
    ) -> Result<String, RelayGrantError> {
        mint_relay_grant(&self.secret, scope, sub, exp_unix_secs)
    }

    pub fn verify_grant(
        &self,
        token: &str,
        actual_peer_id: &DevicePublicKey,
        now_unix_secs: u64,
    ) -> Result<VerifiedRelayGrant, RelayGrantError> {
        verify_relay_grant(&self.secret, token, actual_peer_id, now_unix_secs)
    }
}

fn compute_mac(secret: &str, payload: &[u8]) -> Result<[u8; MAC_BYTES], RelayGrantError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| RelayGrantError::InvalidSecret)?;
    mac.update(RELAY_GRANT_DOMAIN);
    mac.update(payload);
    Ok(mac.finalize().into_bytes().into())
}

pub fn mint_relay_grant(
    secret: &str,
    scope: RelayGrantScope,
    sub: Option<DevicePublicKey>,
    exp_unix_secs: u64,
) -> Result<String, RelayGrantError> {
    if !valid_relay_bearer(secret) {
        return Err(RelayGrantError::InvalidSecret);
    }
    if exp_unix_secs == 0 {
        return Err(RelayGrantError::InvalidExpiry);
    }
    if scope.requires_peer_binding() && sub.is_none() {
        return Err(RelayGrantError::MissingSubject);
    }
    let payload = RelayGrantPayload {
        v: RELAY_GRANT_VERSION,
        scope,
        sub: sub.map(|key| key.to_string()),
        exp: exp_unix_secs,
    };
    let payload_bytes = serde_json::to_vec(&payload).map_err(|_| RelayGrantError::Malformed)?;
    if payload_bytes.len() > MAX_RELAY_GRANT_PAYLOAD_BYTES {
        return Err(RelayGrantError::TooLong);
    }
    let tag = compute_mac(secret, &payload_bytes)?;
    let token = format!(
        "{RELAY_GRANT_PREFIX}{}.{}",
        URL_SAFE_NO_PAD.encode(&payload_bytes),
        URL_SAFE_NO_PAD.encode(tag),
    );
    if token.len() > MAX_RELAY_GRANT_BYTES {
        return Err(RelayGrantError::TooLong);
    }
    Ok(token)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRelayGrantClaims {
    pub scope: RelayGrantScope,
    pub sub: Option<DevicePublicKey>,
    pub exp_unix_secs: u64,
}

/// Parse unverified public claims from an mrg1 grant for client-side boundary validation and
/// rotation scheduling. Relays and servers must always verify the MAC with verify_relay_grant.
pub fn parse_relay_grant_claims(token: &str) -> Result<ParsedRelayGrantClaims, RelayGrantError> {
    if token.len() > MAX_RELAY_GRANT_BYTES {
        return Err(RelayGrantError::TooLong);
    }
    let rest = token
        .strip_prefix(RELAY_GRANT_PREFIX)
        .ok_or(RelayGrantError::Malformed)?;
    let (payload_b64, mac_b64) = rest.split_once('.').ok_or(RelayGrantError::Malformed)?;
    if payload_b64.is_empty() || mac_b64.len() != MAC_B64_LEN || mac_b64.contains('.') {
        return Err(RelayGrantError::Malformed);
    }
    let mac_bytes = URL_SAFE_NO_PAD
        .decode(mac_b64.as_bytes())
        .map_err(|_| RelayGrantError::Malformed)?;
    if mac_bytes.len() != MAC_BYTES {
        return Err(RelayGrantError::Malformed);
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64.as_bytes())
        .map_err(|_| RelayGrantError::Malformed)?;
    if payload_bytes.len() > MAX_RELAY_GRANT_PAYLOAD_BYTES {
        return Err(RelayGrantError::TooLong);
    }
    let payload: RelayGrantPayload =
        serde_json::from_slice(&payload_bytes).map_err(|_| RelayGrantError::Malformed)?;
    if payload.v != RELAY_GRANT_VERSION {
        return Err(RelayGrantError::UnsupportedVersion);
    }
    if payload.exp == 0 {
        return Err(RelayGrantError::Malformed);
    }
    let sub = match payload.sub {
        Some(hex) => Some(parse_peer_id(&hex).map_err(|_| RelayGrantError::Malformed)?),
        None => None,
    };
    if payload.scope.requires_peer_binding() != sub.is_some() {
        return Err(RelayGrantError::Malformed);
    }
    Ok(ParsedRelayGrantClaims {
        scope: payload.scope,
        sub,
        exp_unix_secs: payload.exp,
    })
}

pub fn parse_relay_grant_exp_unix_secs(token: &str) -> Option<u64> {
    parse_relay_grant_claims(token)
        .ok()
        .map(|claims| claims.exp_unix_secs)
}

pub fn verify_relay_grant(
    secret: &str,
    token: &str,
    actual_peer_id: &DevicePublicKey,
    now_unix_secs: u64,
) -> Result<VerifiedRelayGrant, RelayGrantError> {
    if !valid_relay_bearer(secret) {
        return Err(RelayGrantError::InvalidSecret);
    }
    if token.len() > MAX_RELAY_GRANT_BYTES {
        return Err(RelayGrantError::TooLong);
    }
    let rest = token
        .strip_prefix(RELAY_GRANT_PREFIX)
        .ok_or(RelayGrantError::Malformed)?;
    let (payload_b64, mac_b64) = rest.split_once('.').ok_or(RelayGrantError::Malformed)?;
    if payload_b64.is_empty() || mac_b64.len() != MAC_B64_LEN || mac_b64.contains('.') {
        return Err(RelayGrantError::Malformed);
    }
    let mac_bytes = URL_SAFE_NO_PAD
        .decode(mac_b64)
        .map_err(|_| RelayGrantError::Malformed)?;
    if mac_bytes.len() != MAC_BYTES {
        return Err(RelayGrantError::Malformed);
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| RelayGrantError::Malformed)?;
    if payload_bytes.is_empty() || payload_bytes.len() > MAX_RELAY_GRANT_PAYLOAD_BYTES {
        return Err(RelayGrantError::TooLong);
    }

    let mut verifier = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
        .map_err(|_| RelayGrantError::InvalidSecret)?;
    verifier.update(RELAY_GRANT_DOMAIN);
    verifier.update(&payload_bytes);
    verifier
        .verify_slice(&mac_bytes)
        .map_err(|_| RelayGrantError::InvalidMac)?;

    let payload: RelayGrantPayload =
        serde_json::from_slice(&payload_bytes).map_err(|_| RelayGrantError::Malformed)?;
    if payload.v != RELAY_GRANT_VERSION {
        return Err(RelayGrantError::UnsupportedVersion);
    }
    if payload.exp == 0 || now_unix_secs > payload.exp {
        return Err(RelayGrantError::Expired);
    }
    let sub = match payload.sub.as_deref() {
        Some(raw) => {
            let key = parse_peer_id(raw).map_err(|_| RelayGrantError::Malformed)?;
            if key != *actual_peer_id {
                return Err(RelayGrantError::PeerMismatch);
            }
            Some(key)
        }
        None => {
            if payload.scope.requires_peer_binding() {
                return Err(RelayGrantError::MissingSubject);
            }
            None
        }
    };
    Ok(VerifiedRelayGrant {
        scope: payload.scope,
        sub,
        exp_unix_secs: payload.exp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceIdentity;

    const SECRET: &str = "maka-relay-root-secret-0123456789";

    fn raw_sign(secret: &str, payload: &[u8]) -> String {
        let tag = compute_mac(secret, payload).unwrap();
        format!(
            "{RELAY_GRANT_PREFIX}{}.{}",
            URL_SAFE_NO_PAD.encode(payload),
            URL_SAFE_NO_PAD.encode(tag),
        )
    }

    #[test]
    fn roundtrip_all_scopes_and_bearer_format() {
        let alice = DeviceIdentity::generate().unwrap().public_key();
        let bob = DeviceIdentity::generate().unwrap().public_key();
        for (scope, sub) in [
            (RelayGrantScope::ServerJoin, None),
            (RelayGrantScope::ServerJoin, Some(alice)),
            (RelayGrantScope::Fleet, Some(alice)),
            (RelayGrantScope::RoomInvite, None),
            (RelayGrantScope::RoomInvite, Some(alice)),
            (RelayGrantScope::RoomMember, Some(alice)),
        ] {
            let token = mint_relay_grant(SECRET, scope, sub, 2_000).unwrap();
            assert!(token.starts_with(RELAY_GRANT_PREFIX));
            assert!(
                valid_relay_bearer(&token),
                "token must be a valid HTTP Bearer"
            );
            let verified = verify_relay_grant(SECRET, &token, &alice, 2_000).unwrap();
            assert_eq!(
                verified,
                VerifiedRelayGrant {
                    scope,
                    sub,
                    exp_unix_secs: 2_000,
                }
            );
            if sub.is_some() {
                assert_eq!(
                    verify_relay_grant(SECRET, &token, &bob, 1_500),
                    Err(RelayGrantError::PeerMismatch)
                );
            } else {
                assert_eq!(
                    verify_relay_grant(SECRET, &token, &bob, 1_500)
                        .unwrap()
                        .scope,
                    scope
                );
            }
        }
    }

    #[test]
    fn enforces_peer_binding_and_expiry_boundaries() {
        let alice = DeviceIdentity::generate().unwrap().public_key();
        assert_eq!(
            mint_relay_grant(SECRET, RelayGrantScope::Fleet, None, 2_000),
            Err(RelayGrantError::MissingSubject)
        );
        assert_eq!(
            mint_relay_grant(SECRET, RelayGrantScope::RoomMember, None, 2_000),
            Err(RelayGrantError::MissingSubject)
        );
        assert_eq!(
            mint_relay_grant(SECRET, RelayGrantScope::RoomInvite, None, 0),
            Err(RelayGrantError::InvalidExpiry)
        );

        let forged_unbound_fleet = raw_sign(SECRET, br#"{"v":1,"scope":"fleet","exp":2000}"#);
        assert_eq!(
            verify_relay_grant(SECRET, &forged_unbound_fleet, &alice, 1_999),
            Err(RelayGrantError::MissingSubject)
        );

        let token = mint_relay_grant(SECRET, RelayGrantScope::Fleet, Some(alice), 2_000).unwrap();
        assert!(verify_relay_grant(SECRET, &token, &alice, 2_000).is_ok());
        assert_eq!(
            verify_relay_grant(SECRET, &token, &alice, 2_001),
            Err(RelayGrantError::Expired)
        );
    }

    #[test]
    fn rejects_tampering_wrong_secret_bad_version_unknown_fields_and_abuse_inputs() {
        let alice = DeviceIdentity::generate().unwrap().public_key();
        let token = mint_relay_grant(SECRET, RelayGrantScope::Fleet, Some(alice), 2_000).unwrap();
        let (head, mac) = token.rsplit_once('.').unwrap();

        let mut flipped_mac = mac.as_bytes().to_vec();
        flipped_mac[0] = if flipped_mac[0] == b'A' { b'B' } else { b'A' };
        let bad_mac = format!("{head}.{}", std::str::from_utf8(&flipped_mac).unwrap());
        assert_eq!(
            verify_relay_grant(SECRET, &bad_mac, &alice, 1_000),
            Err(RelayGrantError::InvalidMac)
        );

        let mut flipped_payload = head.as_bytes().to_vec();
        let idx = RELAY_GRANT_PREFIX.len();
        flipped_payload[idx] = if flipped_payload[idx] == b'e' {
            b'f'
        } else {
            b'e'
        };
        let bad_payload = format!("{}.{mac}", std::str::from_utf8(&flipped_payload).unwrap());
        assert!(matches!(
            verify_relay_grant(SECRET, &bad_payload, &alice, 1_000),
            Err(RelayGrantError::InvalidMac | RelayGrantError::Malformed)
        ));

        assert_eq!(
            verify_relay_grant("different-secret", &token, &alice, 1_000),
            Err(RelayGrantError::InvalidMac)
        );

        let v2 = raw_sign(SECRET, br#"{"v":2,"scope":"room_invite","exp":2000}"#);
        assert_eq!(
            verify_relay_grant(SECRET, &v2, &alice, 1_000),
            Err(RelayGrantError::UnsupportedVersion)
        );

        let extra_field = raw_sign(
            SECRET,
            br#"{"v":1,"scope":"room_invite","exp":2000,"extra":true}"#,
        );
        assert_eq!(
            verify_relay_grant(SECRET, &extra_field, &alice, 1_000),
            Err(RelayGrantError::Malformed)
        );

        let bad_sub = raw_sign(
            SECRET,
            br#"{"v":1,"scope":"fleet","sub":"not-a-peer-id","exp":2000}"#,
        );
        assert_eq!(
            verify_relay_grant(SECRET, &bad_sub, &alice, 1_000),
            Err(RelayGrantError::Malformed)
        );

        assert_eq!(
            verify_relay_grant(SECRET, &format!("{token}.extra"), &alice, 1_000),
            Err(RelayGrantError::Malformed)
        );
        assert_eq!(
            verify_relay_grant(SECRET, "mrg2.abc.def", &alice, 1_000),
            Err(RelayGrantError::Malformed)
        );
        assert_eq!(
            verify_relay_grant(
                SECRET,
                &format!(
                    "{RELAY_GRANT_PREFIX}{}.{}",
                    "a".repeat(MAX_RELAY_GRANT_BYTES),
                    mac
                ),
                &alice,
                1_000
            ),
            Err(RelayGrantError::TooLong)
        );
        assert_eq!(
            mint_relay_grant(
                "bad secret with space",
                RelayGrantScope::RoomInvite,
                None,
                2_000
            ),
            Err(RelayGrantError::InvalidSecret)
        );
        assert_eq!(
            format!("{:?}", RelaySecret::new(SECRET).unwrap()),
            "RelaySecret([REDACTED])"
        );
    }
}
