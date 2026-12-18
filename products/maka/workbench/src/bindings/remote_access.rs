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

use super::{ApplicationClient, ApplicationHost, Owner, execute};
use maka_app_client::ServerEnrollment;
use maka_host_runtime::application::host::{
    PeerPairingOptions, default_host_name,
    protocol::{Request, Response},
    remote_access::{
        BuiltinServerBlockedReason, BuiltinServerConfig, BuiltinServerInvite,
        BuiltinServerInviteRequest, BuiltinServerInviteRole, BuiltinServerState,
        BuiltinServerStatus, JoinServer, RemoteAccessStatus, RemoteAccessUpdate, ServerTrust,
    },
};
use nsh_core::{JsonValue, prelude::Instance};
use serde::{Deserialize, Serialize};
use serde_json::{json, to_value};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopRemoteAccessStatus {
    #[serde(flatten)]
    status: RemoteAccessStatus,
    local_computer_name: String,
}

pub(super) enum Action {
    Status {
        invite_id: Option<String>,
    },
    Pair,
    List,
    Revoke(String),
    SetServerDeviceAccess {
        roster_id: uuid::Uuid,
        peer_id: String,
        allowed: bool,
    },
    Update(RemoteAccessUpdate),
    BuiltinServerStatus,
    BuiltinServerInvite(BuiltinServerInviteRequest),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JoinMakaServerInput {
    server_url: String,
    #[serde(default)]
    server_urls: Vec<String>,
    invite_token: String,
    #[serde(default)]
    cert_sha256: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default = "default_true")]
    expose_as_host: bool,
    #[serde(default)]
    no_mirror: bool,
    #[serde(default)]
    no_config_sync: bool,
    #[serde(default)]
    allow_insecure_http: bool,
}

fn default_true() -> bool {
    true
}

pub(super) fn parse_server_scope(raw: &str) -> Result<maka_app_client::ServerScope, String> {
    match raw {
        "builtin" => Ok(maka_app_client::ServerScope::Builtin),
        "external" => Ok(maka_app_client::ServerScope::External),
        _ => Err(format!("invalid Maka Server scope: {raw}")),
    }
}

pub(super) async fn builtin_status(owner: &Owner) -> Result<BuiltinServerStatus, String> {
    match owner
        .client()
        .local_owner_control(Request::BuiltinServerStatus)
        .await?
    {
        Response::BuiltinServerStatus(value) => value,
        _ => Err("unexpected built-in server status response".into()),
    }
}

pub(super) async fn mint_builtin_invite(
    owner: &Owner,
    request: BuiltinServerInviteRequest,
) -> Result<BuiltinServerInvite, String> {
    match owner
        .client()
        .local_owner_control(Request::BuiltinServerInvite(request))
        .await?
    {
        Response::BuiltinServerInvited(value) => value,
        _ => Err("unexpected built-in server invite response".into()),
    }
}

/// Keep Desktop's ephemeral FleetClient connection aligned with the local Built-in Maka Server.
/// Never touches persisted external `server.json` on disk.
pub(super) async fn sync_builtin_fleet(owner: &Owner) -> Result<(), String> {
    let status = builtin_status(owner).await?;
    if status.state != BuiltinServerState::Running {
        let _ = owner.fleet.disconnect_builtin_server().await;
        return Ok(());
    }
    attach_builtin_fleet(owner, &status).await
}

pub(super) async fn attach_builtin_fleet(
    owner: &Owner,
    status: &BuiltinServerStatus,
) -> Result<(), String> {
    let instance_id = status
        .instance_id
        .clone()
        .ok_or("built-in Maka Server status is missing an instance identifier")?;
    let status_connect_url = status
        .local_api_url
        .as_deref()
        .or(status.server_url.as_deref())
        .ok_or("built-in Maka Server is running without an API URL")?;
    match owner
        .fleet
        .builtin_attach_state(&instance_id, status_connect_url)
    {
        maka_app_client::BuiltinAttachState::Attached => return Ok(()),
        maka_app_client::BuiltinAttachState::Rejected(reason) => return Err(reason),
        maka_app_client::BuiltinAttachState::Detached => {}
    }
    // Fence the invite request to expected_instance_id and take ALL enrollment parameters
    // (instance_id, URL, pin, allow_insecure_http, token) atomically from that single response
    // so an instance switch between status and invite can never cross-wire credentials.
    let invite = mint_builtin_invite(
        owner,
        BuiltinServerInviteRequest {
            role: BuiltinServerInviteRole::Device,
            label: Some(default_host_name()),
            ttl_secs: 60,
            max_uses: 1,
            control: true,
            expected_instance_id: Some(instance_id),
        },
    )
    .await?;
    let (connect_url, cert_sha256) = if let Some(local_api) = invite.local_api_url {
        (local_api, None)
    } else {
        (invite.server_url, invite.cert_sha256)
    };
    owner
        .fleet
        .connect_builtin_server(
            invite.instance_id,
            ServerEnrollment {
                server_url: connect_url,
                server_urls: Vec::new(),
                invite_token: invite.token,
                cert_sha256,
                device_name: default_host_name(),
                allow_insecure_http: invite.allow_insecure_http,
            },
        )
        .await
}

pub(super) async fn update_builtin_server(
    this: Instance<ApplicationHost>,
    config: JsonValue,
) -> Result<JsonValue, String> {
    let parsed: BuiltinServerConfig =
        serde_json::from_value(config).map_err(|_| "invalid built-in Maka Server settings")?;
    let owner = this
        .with(|host| matches!(host.client, ApplicationClient::Root).then(|| host.owner.clone()))
        .ok_or("Remote Access requires the desktop's local Host")?;
    drop(this);
    let client = owner.client().clone();
    execute(owner.clone(), async move {
        let response = client
            .local_owner_control(Request::UpdateBuiltinServer(parsed))
            .await?;
        let status = match response {
            Response::BuiltinServerUpdated(value) => value?,
            _ => return Err("unexpected built-in server response".into()),
        };
        // Always drop any prior ephemeral attachment when the built-in server configuration
        // is updated so switching state_dir on the same port cannot reuse stale credentials.
        let _ = owner.fleet.disconnect_builtin_server().await;
        let _ = sync_builtin_fleet(&owner).await;
        let _ = owner.fleet.refresh_directory().await;
        to_value(status).map_err(|error| error.to_string())
    })
    .await
}

pub(super) async fn builtin_server_invite(
    this: Instance<ApplicationHost>,
    request: JsonValue,
) -> Result<JsonValue, String> {
    let parsed: BuiltinServerInviteRequest =
        serde_json::from_value(request).map_err(|_| "invalid built-in server invite request")?;
    control(this, Action::BuiltinServerInvite(parsed)).await
}

pub(super) async fn join_maka_server(
    this: Instance<ApplicationHost>,
    input: JsonValue,
) -> Result<JsonValue, String> {
    let parsed: JoinMakaServerInput =
        serde_json::from_value(input).map_err(|_| "invalid Maka Server join request")?;
    let owner = this
        .with(|host| matches!(host.client, ApplicationClient::Root).then(|| host.owner.clone()))
        .ok_or("Remote Access requires the desktop's local Host")?;
    drop(this);
    execute(owner.clone(), async move {
        let display_name = parsed
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(default_host_name);
        if parsed.expose_as_host {
            let trust = match parsed
                .cert_sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(pin) => ServerTrust::LeafSha256(decode_sha256_pin(pin)?),
                None => ServerTrust::System,
            };
            let companion = owner
                .fleet
                .prepare_companion_device_join(&parsed.invite_token, Some(display_name.clone()))
                .await?;
            let response = owner
                .client()
                .local_owner_control(Request::JoinServer(JoinServer {
                    server_url: parsed.server_url.clone(),
                    server_urls: parsed.server_urls.clone(),
                    invite: parsed.invite_token.clone(),
                    name: Some(display_name),
                    trust,
                    no_mirror: parsed.no_mirror,
                    no_config_sync: parsed.no_config_sync,
                    allow_insecure_http: parsed.allow_insecure_http,
                    companion_device: Some(companion),
                }))
                .await?;
            let joined = match response {
                Response::ServerJoined(value) => value?,
                _ => return Err("unexpected Maka Server join response".into()),
            };
            let mut client_attached = false;
            if let Some(device_token) = joined.device_token.clone() {
                owner
                    .fleet
                    .adopt_server_membership(
                        joined.server_url.clone(),
                        joined.server_urls.clone(),
                        parsed.cert_sha256.clone(),
                        device_token,
                        parsed.allow_insecure_http,
                    )
                    .await?;
                let _ = owner.fleet.refresh_directory().await;
                client_attached = true;
            }
            Ok(json!({
                "joined": joined,
                "clientAttached": client_attached,
            }))
        } else {
            owner
                .fleet
                .enroll_server(ServerEnrollment {
                    server_url: parsed.server_url,
                    server_urls: parsed.server_urls,
                    invite_token: parsed.invite_token,
                    cert_sha256: parsed.cert_sha256,
                    device_name: display_name,
                    allow_insecure_http: parsed.allow_insecure_http,
                })
                .await?;
            let _ = owner.fleet.refresh_directory().await;
            Ok(json!({
                "joined": null,
                "clientAttached": true,
            }))
        }
    })
    .await
}

pub(super) async fn leave_maka_server(this: Instance<ApplicationHost>) -> Result<(), String> {
    let owner = this
        .with(|host| matches!(host.client, ApplicationClient::Root).then(|| host.owner.clone()))
        .ok_or("Remote Access requires the desktop's local Host")?;
    drop(this);
    execute(owner.clone(), async move {
        let remote_status = match owner
            .client()
            .local_owner_control(Request::RemoteAccessStatus { invite_id: None })
            .await?
        {
            Response::RemoteAccessStatus(value) => value?,
            _ => return Err("unexpected Remote Access status response".into()),
        };
        let builtin_status = match owner
            .client()
            .local_owner_control(Request::BuiltinServerStatus)
            .await?
        {
            Response::BuiltinServerStatus(value) => value?,
            _ => return Err("unexpected built-in server status response".into()),
        };
        let needs_host_leave = remote_status.external_server.is_some()
            || builtin_status.blocked_reason == Some(BuiltinServerBlockedReason::InvalidMembership);
        if needs_host_leave {
            match owner
                .client()
                .local_owner_control(Request::LeaveServer)
                .await?
            {
                Response::ServerLeft(value) => value?,
                _ => return Err("unexpected Maka Server leave response".into()),
            }
        }
        owner.fleet.leave_server().await?;
        Ok(())
    })
    .await
}

pub(super) async fn update(
    this: Instance<ApplicationHost>,
    mut config: JsonValue,
    tokens: Vec<Option<String>>,
) -> Result<JsonValue, String> {
    let relays = config["relays"]
        .as_array_mut()
        .ok_or("missing relay configuration")?;
    if relays.len() != tokens.len() {
        return Err("relay credential inputs do not match relays".into());
    }
    for (relay, token) in relays.iter_mut().zip(tokens) {
        let auth = relay
            .get_mut("auth")
            .and_then(JsonValue::as_object_mut)
            .ok_or("missing relay credential action")?;
        if auth.contains_key("token") {
            return Err("relay credentials must use the private input".into());
        }
        match (auth.get("kind").and_then(JsonValue::as_str), token) {
            (Some("replace"), Some(token)) => {
                auth.insert("token".into(), token.into());
            }
            (Some("keep" | "clear"), None) => {}
            _ => return Err("invalid relay credential action".into()),
        }
    }
    let update = serde_json::from_value(config).map_err(|_| "invalid remote access settings")?;
    control(this, Action::Update(update)).await
}

pub(super) async fn control(
    this: Instance<ApplicationHost>,
    action: Action,
) -> Result<JsonValue, String> {
    let owner = this
        .with(|host| matches!(host.client, ApplicationClient::Root).then(|| host.owner.clone()))
        .ok_or("Remote Access requires the desktop's local Host")?;
    drop(this);
    let client = owner.client().clone();
    execute(owner, async move {
        let request = match action {
            Action::Status { invite_id } => Request::RemoteAccessStatus { invite_id },
            Action::Pair => Request::PreparePeerPairing(PeerPairingOptions {
                host_name: default_host_name(),
                label: None,
                ttl_secs: None,
            }),
            Action::List => Request::ListPeerPairings,
            Action::Revoke(peer_id) => Request::RevokePeerAccess { peer_id },
            Action::SetServerDeviceAccess {
                roster_id,
                peer_id,
                allowed,
            } => Request::SetServerDeviceAccess {
                roster_id,
                peer_id,
                allowed,
            },
            Action::Update(update) => Request::UpdateRemoteAccess(update),
            Action::BuiltinServerStatus => Request::BuiltinServerStatus,
            Action::BuiltinServerInvite(req) => Request::BuiltinServerInvite(req),
        };
        let response = client.local_owner_control(request).await?;
        match response {
            Response::RemoteAccessStatus(value) => to_value(DesktopRemoteAccessStatus {
                status: value?,
                local_computer_name: default_host_name(),
            }),
            Response::RemoteAccessUpdated(value) => to_value(value?),
            Response::BuiltinServerStatus(value) | Response::BuiltinServerUpdated(value) => {
                to_value(value?)
            }
            Response::BuiltinServerInvited(value) => to_value(value?),
            Response::PeerPairingInvite(value) => to_value(value?),
            Response::PeerAccess(value) => to_value(
                value?
                    .into_iter()
                    .map(|peer| {
                        json!({
                            "peerId": peer.peer_id,
                            "label": peer.label,
                            "createdAt": peer.created_at,
                            "lastActiveAt": peer.last_active_at,
                        })
                    })
                    .collect::<Vec<_>>(),
            ),
            Response::Revoked(value) => to_value(value?),
            Response::ServerDeviceAccessSet(value) => to_value(value?),
            _ => return Err("unexpected Host remote access response".into()),
        }
        .map_err(|error| error.to_string())
    })
    .await
}

fn decode_sha256_pin(pin: &str) -> Result<[u8; 32], String> {
    let bytes = pin.as_bytes();
    if bytes.len() != 64 {
        return Err("invalid Maka Server certificate SHA-256 pin".into());
    }
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut out = [0u8; 32];
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = hex_val(chunk[0]).ok_or("invalid Maka Server certificate SHA-256 pin")?;
        let lo = hex_val(chunk[1]).ok_or("invalid Maka Server certificate SHA-256 pin")?;
        out[idx] = (hi << 4) | lo;
    }
    Ok(out)
}

pub(super) fn project_host_build(entry: &mut JsonValue, capabilities: &[String]) {
    let fact = |prefix: &str| {
        capabilities
            .iter()
            .find_map(|cap| cap.strip_prefix(prefix).filter(|value| !value.is_empty()))
    };
    entry["version"] = json!(fact("maka-version:"));
    entry["contractMismatch"] = fact("agent-contract:")
        .is_some_and(|digest| digest != maka_agent_api::CONTRACT_DIGEST.as_str())
        .into();
}

#[test]
fn directory_distinguishes_missing_build_facts_from_different_contracts() {
    for (facts, version, mismatch) in [
        (vec!["native-peer".to_owned()], None, false),
        (
            vec!["maka-version:".into(), "agent-contract:".into()],
            None,
            false,
        ),
        (
            vec![
                "maka-version:1.0".into(),
                format!("agent-contract:{}", *maka_agent_api::CONTRACT_DIGEST),
            ],
            Some("1.0"),
            false,
        ),
        (
            vec!["maka-version:2.0".into(), "agent-contract:other".into()],
            Some("2.0"),
            true,
        ),
    ] {
        let mut entry = json!({});
        project_host_build(&mut entry, &facts);
        assert_eq!(
            entry,
            json!({"version":version, "contractMismatch":mismatch})
        );
    }
}
