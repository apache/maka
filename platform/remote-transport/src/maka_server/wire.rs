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

use crate::Result;
use maka_remote_pairing::{DeviceIdentity, RelayEndpoint, parse_peer_id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub use maka_remote_pairing::directory::{
    RegisteredRootId, RevokedHost, RevokedPeer, ServerDeviceEntry, ServerDeviceRole,
    ServerDirectorySnapshot, ServerHostEntry, ServerPeerId,
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InviteRole {
    Host,
    Device,
    Any,
}

impl InviteRole {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Device => "device",
            Self::Any => "any",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InviteRequest {
    pub role: InviteRole,
    pub label: Option<String>,
    pub ttl_secs: u64,
    pub max_uses: u32,
    /// Admin grants enrolled devices permission to revoke directory peers.
    #[serde(default)]
    pub control: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    #[serde(flatten)]
    pub profile: Option<crate::ServerProfile>,
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    pub token: String,
    pub cert_sha256: Option<String>,
    pub role: InviteRole,
    pub expires_at_ms: u64,
    pub max_uses: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub ok: bool,
    pub directory_revision: u64,
    pub relay_urls: Vec<RelayEndpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostJoinRequest {
    pub root_id: RegisteredRootId,
    pub peer_id: ServerPeerId,
    pub display_name: String,
    pub proof: String,
    /// Optional companion Desktop client enrolled atomically in the same transaction
    /// using a distinct Ed25519 key pair while consuming the invite once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceJoinRequest>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
/// The consumed invitation determines the enrolled role.
pub struct DeviceJoinRequest {
    pub peer_id: ServerPeerId,
    pub display_name: String,
    pub proof: String,
}

pub(super) enum Enrollment<'a> {
    Host(&'a RegisteredRootId),
    Device,
}

impl Enrollment<'_> {
    fn payload(&self, invite: &str) -> Vec<u8> {
        match self {
            Self::Host(root) => format!("host\n{}\n{invite}", root.as_str()).into_bytes(),
            Self::Device => format!("device\n{invite}").into_bytes(),
        }
    }

    pub(super) fn proof(&self, identity: &DeviceIdentity, invite: &str) -> String {
        hex::encode(identity.sign_enrollment(&self.payload(invite)))
    }

    /// A signed enrollment can be retried after a lost response without consuming
    /// another invite use. Neither the proof nor the resulting Bearer is stored.
    pub(super) fn token(&self, peer: &ServerPeerId, invite: &str, proof: &str) -> Result<String> {
        let mut signature = [0; 64];
        hex::decode_to_slice(proof, &mut signature)?;
        parse_peer_id(peer.as_str())?.verify_enrollment(&self.payload(invite), &signature)?;
        let mut hash = Sha256::new();
        hash.update(b"maka.server.member-token.v1\0");
        hash.update(signature);
        hash.update(invite.as_bytes());
        Ok(format!("maka_member_{}", hex::encode(hash.finalize())))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostJoined {
    pub host_token: String,
    pub directory: ServerDirectorySnapshot,
    pub relay_urls: Vec<RelayEndpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceJoined>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceJoined {
    pub device_token: String,
    pub directory: ServerDirectorySnapshot,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeartbeatRequest {
    pub relay_urls: Vec<RelayEndpoint>,
    pub capabilities: Vec<String>,
    /// If supplied, only membership changes after this revision are returned.
    pub since_revision: Option<u64>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DirectoryUpdateKind {
    Snapshot,
    Delta,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heartbeat {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web_gateway: bool,
    pub update_kind: DirectoryUpdateKind,
    pub directory_revision: u64,
    pub relay_urls: Vec<RelayEndpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_urls: Vec<String>,
    pub relay_auth_token: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub relay_grants: std::collections::BTreeMap<String, String>,
    pub revoked_peers: Vec<RevokedPeer>,
    pub revoked_hosts: Vec<RevokedHost>,
    pub authorized_hosts: Vec<ServerPeerId>,
    pub authorized_devices: Vec<ServerDeviceEntry>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckHostDeviceRequest {
    pub root_id: RegisteredRootId,
    pub host_peer_id: ServerPeerId,
    pub device_peer_id: ServerPeerId,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevokeDeviceRequest {
    pub peer_id: ServerPeerId,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevokeHostRequest {
    pub root_id: RegisteredRootId,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub purge_mirror: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Revoked {
    pub directory_revision: u64,
    pub revoked: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Notification {
    pub title: String,
    pub message: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostRelayGrantRequest {
    pub scope: maka_remote_pairing::RelayGrantScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<ServerPeerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRelayGrantResponse {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub relay_grants: BTreeMap<String, String>,
}

mod mirror;
pub(super) use mirror::MIRROR_PUSH_BYTES;
pub use mirror::*;

mod config;
pub(super) use config::MAX_CONFIG_REVISION;
pub use config::*;

mod storage;
pub use storage::*;

mod web;
pub use web::*;
pub(super) use web::{WEB_HOST_CONTROL_PATH, WEB_HOST_STREAM_PATH, WEB_HOST_UPGRADE};
