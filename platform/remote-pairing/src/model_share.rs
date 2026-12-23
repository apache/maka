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
    DeviceIdentity, PairingError, has_control_characters, parse_peer_id, room_invite::RoomRoutes,
    validate_pairing_name,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

const PREFIX: &str = "maka://model/v1?payload=";
const DOMAIN: &[u8] = b"maka.model.share.v1\0";
const MAX_NOTE_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScopeSelectionMode {
    None,
    All,
    Selected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelShareScopeSummary {
    pub models_mode: ScopeSelectionMode,
    pub connection_count: u32,
    pub model_count: u32,
    pub external_mode: ScopeSelectionMode,
    pub external_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelShareGrant {
    pub provider_name: String,
    pub note: String,
    pub scope_summary: ModelShareScopeSummary,
    pub grant_expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_used: u64,
}

pub fn validate_share_note(note: &str) -> Result<&str, PairingError> {
    let trimmed = note.trim();
    if trimmed.len() > MAX_NOTE_BYTES || has_control_characters(trimmed) {
        return Err(PairingError::Field("note"));
    }
    Ok(trimmed)
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelShareInvite {
    pub share_id: String,
    pub provider_name: String,
    pub provider_root_id: String,
    pub provider_peer_id: String,
    pub redeem_secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub scope_summary: ModelShareScopeSummary,
    pub routes: RoomRoutes,
    pub invite_expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_used: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl fmt::Debug for ModelShareInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelShareInvite")
            .field("share_id", &self.share_id)
            .field("provider_root_id", &self.provider_root_id)
            .field("invite_expires_at_ms", &self.invite_expires_at_ms)
            .finish_non_exhaustive()
    }
}

impl ModelShareInvite {
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        identity: &DeviceIdentity,
        share_id: Option<String>,
        provider_name: String,
        provider_root_id: String,
        note: Option<String>,
        scope_summary: ModelShareScopeSummary,
        routes: RoomRoutes,
        invite_expires_at_ms: u64,
        grant_expires_at_ms: Option<u64>,
        token_limit: Option<u64>,
        tokens_used: u64,
        now_ms: u64,
    ) -> Result<(Self, String), PairingError> {
        let mut random = [0u8; 48];
        getrandom::fill(&mut random).map_err(PairingError::Random)?;
        let share_id = share_id.unwrap_or_else(|| hex::encode(&random[..16]));
        let note = match note {
            Some(raw) => {
                let trimmed = validate_share_note(&raw)?;
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
            None => None,
        };
        let invite = Self {
            share_id,
            provider_name,
            provider_root_id,
            provider_peer_id: identity.public_key().to_string(),
            redeem_secret: hex::encode(&random[16..]),
            note,
            scope_summary,
            routes,
            invite_expires_at_ms,
            grant_expires_at_ms,
            token_limit,
            tokens_used,
        };
        invite.validate(Some(now_ms))?;
        let payload = serde_json::to_vec(&invite)?;
        let signature = identity.sign(DOMAIN, &payload);
        let encoded = URL_SAFE_NO_PAD.encode([signature.as_slice(), &payload].concat());
        Ok((invite, format!("{PREFIX}{encoded}")))
    }

    pub fn parse(uri: &str, now_ms: u64) -> Result<Self, PairingError> {
        let invite = Self::parse_allow_expired(uri)?;
        if invite.invite_expires_at_ms <= now_ms {
            return Err(PairingError::Expired);
        }
        if invite.grant_expires_at_ms.is_some_and(|exp| exp <= now_ms) {
            return Err(PairingError::Expired);
        }
        Ok(invite)
    }

    /// Verify signature and structural validity without rejecting expired invites,
    /// used for offline local preview before redemption.
    pub fn parse_allow_expired(uri: &str) -> Result<Self, PairingError> {
        let encoded = uri.trim().strip_prefix(PREFIX).ok_or(PairingError::Uri)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| PairingError::Uri)?;
        let (signature, payload) = bytes.split_first_chunk().ok_or(PairingError::Signature)?;
        let invite: Self = serde_json::from_slice(payload)?;
        parse_peer_id(&invite.provider_peer_id)?.verify(DOMAIN, payload, signature)?;
        invite.validate(None)?;
        Ok(invite)
    }

    pub fn secret_hash(&self) -> [u8; 32] {
        Sha256::digest(self.redeem_secret.as_bytes()).into()
    }

    pub fn is_expired_at(&self, now_ms: u64) -> bool {
        self.invite_expires_at_ms <= now_ms
            || self.grant_expires_at_ms.is_some_and(|exp| exp <= now_ms)
    }

    fn validate(&self, now_ms: Option<u64>) -> Result<(), PairingError> {
        use PairingError::Field;
        if let Some(now_ms) = now_ms {
            if self.invite_expires_at_ms <= now_ms {
                return Err(PairingError::Expired);
            }
            if self.grant_expires_at_ms.is_some_and(|exp| exp <= now_ms) {
                return Err(PairingError::Expired);
            }
        }
        if self.invite_expires_at_ms == 0 {
            return Err(Field("inviteExpiresAtMs"));
        }
        if self.grant_expires_at_ms == Some(0) {
            return Err(Field("grantExpiresAtMs"));
        }
        if self.token_limit == Some(0) {
            return Err(Field("tokenLimit"));
        }
        if self.provider_root_id.is_empty()
            || !self
                .provider_root_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err(Field("providerRootId"));
        }
        if validate_pairing_name(&self.provider_name) != Ok(self.provider_name.as_str()) {
            return Err(Field("providerName"));
        }
        if let Some(note) = &self.note {
            let trimmed = validate_share_note(note)?;
            if trimmed.is_empty() || trimmed != note {
                return Err(Field("note"));
            }
        }
        hex::decode_to_slice(&self.share_id, &mut [0u8; 16]).map_err(|_| Field("shareId"))?;
        hex::decode_to_slice(&self.redeem_secret, &mut [0u8; 32])
            .map_err(|_| Field("redeemSecret"))?;
        self.routes.validate_invite()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RelayEndpoint, RelayGrantScope, RelaySecret, room_invite::RoomRelayRoute};

    #[test]
    fn issue_parse_and_domain_separation() {
        let id = DeviceIdentity::generate().unwrap();
        let secret = RelaySecret::new("test-relay-root-secret-0123456789").unwrap();
        let grant = secret
            .mint_grant(RelayGrantScope::RoomInvite, None, 200)
            .unwrap();
        let routes = RoomRoutes {
            relays: vec![RoomRelayRoute {
                endpoint: RelayEndpoint {
                    url: "https://relay.example.com".into(),
                    quic_port: Some(7840),
                    cert_sha256: None,
                },
                relay_grant: Some(grant),
            }],
            direct_addrs: vec!["127.0.0.1:4242".parse().unwrap()],
        };
        let summary = ModelShareScopeSummary {
            models_mode: ScopeSelectionMode::Selected,
            connection_count: 1,
            model_count: 2,
            external_mode: ScopeSelectionMode::None,
            external_count: 0,
        };
        let (issued, uri) = ModelShareInvite::issue(
            &id,
            None,
            "Provider Mac".into(),
            "aa".repeat(32),
            Some("  for team  ".into()),
            summary.clone(),
            routes,
            200_000,
            Some(500_000),
            Some(500_000_000),
            123,
            100_000,
        )
        .unwrap();
        assert!(uri.starts_with(PREFIX));
        assert_eq!(issued.note.as_deref(), Some("for team"));

        let parsed = ModelShareInvite::parse(&uri, 150_000).unwrap();
        assert_eq!(parsed.share_id, issued.share_id);
        assert_eq!(parsed.secret_hash(), issued.secret_hash());
        assert_eq!(parsed.scope_summary, summary);
        assert_eq!(
            (parsed.token_limit, parsed.tokens_used),
            (Some(500_000_000), 123)
        );
        let mut legacy = serde_json::to_value(&parsed).unwrap();
        legacy.as_object_mut().unwrap().remove("tokenLimit");
        legacy.as_object_mut().unwrap().remove("tokensUsed");
        let decoded: ModelShareInvite = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!((decoded.token_limit, decoded.tokens_used), (None, 0));
        assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);

        assert!(matches!(
            ModelShareInvite::parse(&uri, 200_000),
            Err(PairingError::Expired)
        ));
        let preview = ModelShareInvite::parse_allow_expired(&uri).unwrap();
        assert!(preview.is_expired_at(200_000));
        assert!(crate::room_invite::RoomInvite::parse(&uri, 150_000).is_err());
    }

    #[test]
    fn rejects_member_scoped_relay_grant_in_invite() {
        let id = DeviceIdentity::generate().unwrap();
        let guest = DeviceIdentity::generate().unwrap();
        let secret = RelaySecret::new("test-relay-root-secret-0123456789").unwrap();
        let bad_grant = secret
            .mint_grant(RelayGrantScope::RoomMember, Some(guest.public_key()), 200)
            .unwrap();
        let routes = RoomRoutes {
            relays: vec![RoomRelayRoute {
                endpoint: RelayEndpoint {
                    url: "https://relay.example.com".into(),
                    quic_port: None,
                    cert_sha256: None,
                },
                relay_grant: Some(bad_grant),
            }],
            direct_addrs: Vec::new(),
        };
        let summary = ModelShareScopeSummary {
            models_mode: ScopeSelectionMode::All,
            connection_count: 0,
            model_count: 0,
            external_mode: ScopeSelectionMode::None,
            external_count: 0,
        };
        let err = ModelShareInvite::issue(
            &id,
            None,
            "Provider".into(),
            "bb".repeat(32),
            None,
            summary,
            routes,
            200_000,
            None,
            None,
            0,
            100_000,
        )
        .unwrap_err();
        assert!(matches!(err, PairingError::Field("relay.relayGrant")));
    }
}
