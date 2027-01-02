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

use super::super::Result;
use super::super::transport::{Catalogue, HostEndpoint};
use maka_plugin_core::{composition::InstanceId, deployment::DeploymentRef};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Persisted trusted-local Host publication authority.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Configuration {
    PublicHost {
        endpoints: BTreeMap<String, HostEndpoint>,
        /// Endpoint names whose method sets follow the product's service contracts.
        /// An absent/empty set leaves every endpoint explicitly caller-owned.
        #[serde(
            default,
            rename = "productMethods",
            skip_serializing_if = "BTreeSet::is_empty"
        )]
        product_methods: BTreeSet<String>,
    },
}
impl Configuration {
    pub fn validate(&self) -> Result<()> {
        let Self::PublicHost {
            endpoints,
            product_methods,
        } = self;
        if endpoints.is_empty() || endpoints.keys().any(|name| name.is_empty()) {
            return Err("invalid public Host endpoint configuration".into());
        }
        if product_methods
            .iter()
            .any(|name| !endpoints.contains_key(name))
        {
            return Err("product-managed Host endpoint is missing".into());
        }
        for endpoint in endpoints.values() {
            endpoint.validate()?;
        }
        Ok(())
    }

    /// Product-owned snapshots must resolve the full current service contract.
    /// Explicit restrictions or rebinding must declare caller ownership.
    pub(super) fn validate_product_methods(
        &self,
        previous: &Self,
        resolved: &super::super::transport::Endpoints,
    ) -> Result<()> {
        let Self::PublicHost {
            endpoints,
            product_methods,
            ..
        } = self;
        let Self::PublicHost {
            endpoints: previous,
            product_methods: previous_owned,
            ..
        } = previous;
        for name in product_methods {
            let after = endpoints
                .get(name)
                .ok_or("product-managed Host endpoint is missing")?;
            if previous_owned.contains(name)
                && previous.get(name).is_some_and(|before| {
                    before.consumer != after.consumer || before.import != after.import
                })
            {
                return Err("product-managed Host endpoint binding changed; clear its product method ownership before rebinding".into());
            }
            let methods = resolved.authorized_methods(name)?;
            // Ownership follows the consumer's authorized contract surface, not
            // differences from an older snapshot: contracts may remove methods too.
            if !after.grant.methods.iter().eq(methods.iter()) {
                return Err("product-managed Host endpoint methods differ from the current service contract; clear its product method ownership for an explicit grant".into());
            }
        }
        Ok(())
    }
}

pub const VERSION: u32 = 1;

/// Current live authority and the committed source witness for its next CAS.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    /// The current committed head, not a claim that this incarnation adopted it.
    pub source: DeploymentRef,
    pub configuration: Configuration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorized_methods: Option<BTreeMap<String, BTreeSet<String>>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    pub version: u32,
    pub epoch: Option<Uuid>,
    #[serde(default)]
    pub client_instance: Option<String>,
    pub request: Request,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Connect,
    ConnectInternal,
    ConnectUi {
        owner: Uuid,
        source: DeploymentRef,
        instance: InstanceId,
    },
    /// Trusted current-account launcher approval; remote principals cannot use it.
    ConnectPeer {
        source: DeploymentRef,
        consumers: BTreeSet<InstanceId>,
        endpoints: BTreeMap<String, HostEndpoint>,
    },
    Call {
        session: Uuid,
    },
    Status,
    /// Trusted current-account owner only; read-only active-work idle check.
    IdleStatus {
        #[serde(default)]
        allow_observations: bool,
    },
    /// Trusted current-account owner only; remote and external UI peers cannot read it.
    Publication {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_authorized_methods: bool,
    },
    Quit {
        session: Uuid,
        #[serde(default)]
        ephemeral_only: bool,
    },
    CloseSession {
        session: Uuid,
    },
    /// Current-account owner only. Source/packages remain a separate CAS operation.
    Configure {
        source: DeploymentRef,
        previous: Configuration,
        configuration: Configuration,
    },
    Retire {
        #[serde(default)]
        interrupt: bool,
        #[serde(default)]
        allow_idle_connections: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refuse_active_sessions: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_observations: bool,
    },
    PrepareAccess {
        principal: String,
    },
    RevokeAccess {
        credential: String,
    },
    RequestComputerPermission {
        grant: maka_agent_facts::interaction::SystemPermissionGrant,
    },
    RemoteAccessStatus {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite_id: Option<String>,
    },
    UpdateRemoteAccess(super::remote_access::RemoteAccessUpdate),
    UpdateRemoteAccessWithReceipt(super::remote_access::RemoteAccessUpdate),
    JoinServer(super::remote_access::JoinServer),
    LeaveServer,
    LeaveServerWithReceipt,
    BuiltinServerStatus,
    UpdateBuiltinServer(super::remote_access::BuiltinServerConfig),
    BuiltinServerInvite(super::remote_access::BuiltinServerInviteRequest),
    PreparePeerPairing(super::PeerPairingOptions),
    ListPeerPairings,
    ListPeerAccess,
    HostUpdate {
        request: super::update::Request,
    },
    RevokePeerAccess {
        peer_id: String,
    },
    CanManageHost,
    SetHostAdmin {
        roster_id: Uuid,
        peer_id: String,
        enabled: bool,
    },
    SetServerDeviceAccess {
        roster_id: Uuid,
        peer_id: String,
        allowed: bool,
    },
    PeerPairingInfo,
    RedeemPeerPairing {
        invite_secret: String,
        device_label: Option<String>,
    },
    // Older Hosts must reject this name rather than dispatch unchecked finalization.
    FinalizeAccessForRoot {
        expected_root_id: String,
    },
    /// Trusted current-account owner only; binds a co-located Host peer tunnel (e.g. Windows <-> WSL).
    AttachLocalPeer {
        root_id: String,
        name: String,
        initiator: bool,
    },
    /// Authenticated peer Root opens a bidirectional channel registered by a native plugin.
    OpenRootStream {
        channel: String,
    },
    /// Trusted current-account owner only; streams authorized inbound peer IDs so the
    /// local desktop FleetClient can clear backoff and re-probe immediately.
    WatchInboundPeers,
}
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Response {
    Connected(Connected),
    Accepted,
    Epochs(Result<BTreeMap<String, Option<Uuid>>>),
    Captured(Result<Catalogue>),
    Refreshed(Result<Catalogue>),
    Approved {
        source: DeploymentRef,
        result: Result<()>,
    },
    Status(Status),
    Idle(Result<bool>),
    Publication(Result<Publication>),
    Configured(Result<()>),
    Retired(Result<bool>),
    Closed,
    PeerAccessRevoked,
    Pairing(Result<super::Pairing>),
    Revoked(Result<bool>),
    CanManageHost(bool),
    ServerDeviceAccessSet(Result<()>),
    HostUpdate(Result<super::update::Status>),
    ComputerPermissionRequested(Result<()>),
    RemoteAccessStatus(Result<Box<super::remote_access::RemoteAccessStatus>>),
    RemoteAccessUpdated(Result<super::remote_access::RemoteAccessConfig>),
    RemoteAccessUpdatedReceipt(Result<super::remote_access::RemoteAccessUpdateReceipt>),
    ServerJoined(Result<super::remote_access::JoinedServer>),
    ServerLeft(Result<()>),
    ServerLeftReceipt(Result<super::remote_access::LeftServer>),
    BuiltinServerStatus(Result<super::remote_access::BuiltinServerStatus>),
    BuiltinServerUpdated(Result<super::remote_access::BuiltinServerStatus>),
    BuiltinServerInvited(Result<super::remote_access::BuiltinServerInvite>),
    PeerPairingInvite(Result<super::PeerPairingInvite>),
    PeerAccess(Result<Vec<super::HostPeerAccess>>),
    PeerPairingInfo(Option<maka_remote_pairing::HostPlatform>),
    PeerPairingReceipt(Result<super::PeerPairingReceipt>),
    Finalized(Result<()>),
    LocalPeerAttached,
    RootStream(Result<String>),
    InboundPeerConnected {
        peer_id: String,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionControl {
    Close,
    Epochs,
    Capture,
    Refresh,
    Approve {
        source: DeploymentRef,
        consumers: BTreeSet<InstanceId>,
        retain: BTreeSet<u64>,
        captured: Option<Catalogue>,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connected {
    pub version: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub update_supported: bool,
    pub epoch: Uuid,
    pub session: Uuid,
    pub source: DeploymentRef,
    pub consumers: BTreeMap<String, InstanceId>,
    pub catalogue: Catalogue,
    pub ui: Option<UiConnection>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConnection {
    pub instance: InstanceId,
    pub imports: BTreeMap<String, Vec<String>>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub root_id: String,
    pub version: u32,
    pub pid: std::num::NonZeroU32,
    pub generation: Option<String>,
    pub lifecycle_mode: LifecycleMode,
    pub epoch: Uuid,
    pub source: DeploymentRef,
    pub closing: bool,
    pub closed: bool,
    pub cleanup_error: Option<String>,
    pub sessions: usize,
    /// Observation only; idle retirement also fences native background producers.
    pub active_calls: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleMode {
    Service,
    Ephemeral,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::host::remote_access::{
        CliOverrides, LeftServer, RemoteAccessConfig, RemoteAccessUpdateReceipt,
    };

    #[test]
    fn legacy_remote_access_and_leave_wire_shapes_remain_unchanged() {
        let legacy_left = Response::ServerLeft(Ok(()));
        let left_value = serde_json::to_value(&legacy_left).unwrap();
        assert_eq!(
            left_value,
            serde_json::json!({"kind": "server_left", "value": {"Ok": null}})
        );
        let decoded_left: Response =
            serde_json::from_str(r#"{"kind":"server_left","value":{"Ok":null}}"#).unwrap();
        assert!(matches!(decoded_left, Response::ServerLeft(Ok(()))));

        let legacy_updated = Response::RemoteAccessUpdated(Ok(RemoteAccessConfig {
            enabled: true,
            relay_only: false,
            relays: Vec::new(),
        }));
        let value = serde_json::to_value(&legacy_updated).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "remote_access_updated",
                "value": {
                    "Ok": {
                        "enabled": true,
                        "relayOnly": false,
                        "relays": []
                    }
                }
            })
        );
        let decoded_updated: Response = serde_json::from_value(value).unwrap();
        assert!(matches!(
            decoded_updated,
            Response::RemoteAccessUpdated(Ok(RemoteAccessConfig {
                enabled: true,
                relay_only: false,
                ..
            }))
        ));
    }

    #[test]
    fn receipt_variants_round_trip_without_colliding_with_legacy_variants() {
        let req_leave: Request =
            serde_json::from_str(&serde_json::to_string(&Request::LeaveServerWithReceipt).unwrap())
                .unwrap();
        assert!(matches!(req_leave, Request::LeaveServerWithReceipt));

        let resp_leave = Response::ServerLeftReceipt(Ok(LeftServer {
            left: true,
            server_url: Some("https://server.example".into()),
        }));
        let decoded_leave: Response =
            serde_json::from_str(&serde_json::to_string(&resp_leave).unwrap()).unwrap();
        assert!(matches!(
            decoded_leave,
            Response::ServerLeftReceipt(Ok(LeftServer { left: true, .. }))
        ));

        let resp_update = Response::RemoteAccessUpdatedReceipt(Ok(RemoteAccessUpdateReceipt {
            config: RemoteAccessConfig {
                enabled: true,
                relay_only: true,
                relays: Vec::new(),
            },
            applied_live: false,
            cli_overrides: Some(CliOverrides {
                relays: true,
                relay_only: false,
            }),
        }));
        let decoded_update: Response =
            serde_json::from_str(&serde_json::to_string(&resp_update).unwrap()).unwrap();
        assert!(matches!(
            decoded_update,
            Response::RemoteAccessUpdatedReceipt(Ok(RemoteAccessUpdateReceipt {
                applied_live: false,
                cli_overrides: Some(CliOverrides {
                    relays: true,
                    relay_only: false,
                }),
                ..
            }))
        ));
    }
}
