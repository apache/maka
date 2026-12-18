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

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{RegisteredRootId, ServerPeerId};

pub(in crate::maka_server) const WEB_HOST_CONTROL_PATH: &str = "/api/v1/web/hosts/control";
pub(in crate::maka_server) const WEB_TICKET_PATH: &str = "/api/v1/web/ticket";
pub(in crate::maka_server) const WEB_HOST_STREAM_PATH: &str = "/api/v1/web/hosts/stream";
pub(in crate::maka_server) const WEB_HOST_UPGRADE: &str = "maka-host-stream";
pub const WEB_ADMIN_PEER: &str = "maka-server-web-admin";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebTicketRequest {
    pub root_id: RegisteredRootId,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WebTicket {
    Ready {
        ticket: String,
        expires_in_secs: u64,
        websocket_path: String,
    },
    HostOffline {
        mirror_path: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "code",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum WebControl {
    HostOffline {
        mirror_path: String,
    },
    HostRevoked {
        mirror_path: String,
    },
    StreamClosed {
        mirror_path: String,
        ticket_path: String,
    },
}

pub(in crate::maka_server) fn mirror_path(root: &RegisteredRootId) -> String {
    format!("/api/v1/mirror/sessions?root_id={}", root.as_str())
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WebPrincipal {
    Admin,
    Device { peer_id: ServerPeerId },
}

impl WebPrincipal {
    pub fn peer_id(&self) -> &str {
        match self {
            Self::Admin => WEB_ADMIN_PEER,
            Self::Device { peer_id } => peer_id.as_str(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebStreamOffer {
    pub id: Uuid,
    pub principal: WebPrincipal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallerRole {
    Admin,
    Control,
    Device,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebServerInfo {
    pub version: String,
    pub mode: ServerMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerMode {
    Builtin,
    Development,
    Standalone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmI {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<WebServerInfo>,
    pub role: CallerRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<ServerPeerId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub server_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cert_sha256: Option<String>,
    pub web_gateway: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct WebAsset {
    pub path: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
    pub gzipped: bool,
    pub immutable: bool,
}
