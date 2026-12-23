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
    args::{OptionalRoot, OutputMode, root_flag_suffix},
    host_client::HostClient,
};
use clap::{ArgGroup, Args, Subcommand};
pub(super) use maka_host_runtime::application::host::Pairing;
use maka_host_runtime::{
    HostError,
    application::host::{HostPeerAccess, PeerId, PeerPairingInvite, PeerPairingOptions},
};
use std::{fmt::Write as _, path::Path};

#[derive(Subcommand)]
pub(super) enum Access {
    /// Print short-lived remote application pairing JSON, including its secret credential.
    Prepare(Prepare),
    /// Print a signed, one-time native pairing URI. Share it only with the intended recipient.
    Invite(Invite),
    /// List authorized native peers.
    Peers(Peers),
    /// Revoke a credential or native peer and disconnect its sessions.
    Revoke(Revoke),
}

#[derive(Args)]
pub(super) struct Prepare {
    #[command(flatten)]
    root: OptionalRoot,
    #[arg(long)]
    principal: String,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(super) struct Peers {
    #[command(flatten)]
    root: OptionalRoot,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
#[command(group(ArgGroup::new("target").required(true).args(["credential_id", "peer_id"])))]
pub(super) struct Revoke {
    #[command(flatten)]
    root: OptionalRoot,
    #[arg(long)]
    credential_id: Option<String>,
    #[arg(long)]
    peer_id: Option<String>,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

impl Access {
    pub async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        match self {
            Self::Prepare(args) => args.run(stdout_tty).await,
            Self::Invite(args) => args.run(stdout_tty).await,
            Self::Peers(args) => args.run(stdout_tty).await,
            Self::Revoke(args) => args.run(stdout_tty).await,
        }
    }
}

impl Peers {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let root = self.root.resolve().await?;
        let client = HostClient::connect(&root, None).await?;
        let peers = client.list_peer_access().await?;
        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::to_string(&peers)?);
        } else {
            print!("{}", format_peers_human(&peers));
        }
        Ok(())
    }
}

impl Prepare {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let principal = pairing_input(self.principal)?;
        let root = self.root.resolve().await?;
        let mut client = HostClient::connect(&root, None).await?;
        let pairing = prepare(&mut client, principal).await?;
        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::to_string(&pairing)?);
        } else {
            print!("{}", format_prepare_human(&pairing));
        }
        Ok(())
    }
}

pub(super) fn pairing_input(principal: String) -> Result<String, HostError> {
    if principal.is_empty()
        || principal.len() > 128
        || !principal
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
    {
        return Err("principal must contain 1–128 ASCII letters, digits, or _ . : -".into());
    }
    Ok(principal)
}

pub(super) async fn prepare(
    client: &mut HostClient,
    principal: String,
) -> Result<Pairing, HostError> {
    client.prepare_access(principal).await
}

impl Revoke {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let root = self.root.resolve().await?;
        let client = HostClient::connect(&root, None).await?;
        let revoked = match (self.credential_id, self.peer_id) {
            (Some(id), None) => client.revoke_access(id).await?,
            (None, Some(id)) => client.revoke_peer_access(&PeerId::new(id)?).await?,
            _ => unreachable!("clap requires exactly one revoke target"),
        };
        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::json!({"revoked": revoked}));
        } else if revoked {
            println!("Revoked access and disconnected active sessions.");
        } else {
            println!("No matching credential or native peer was found.");
        }
        Ok(())
    }
}

#[derive(Args)]
pub(super) struct Invite {
    #[command(flatten)]
    root: OptionalRoot,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    ttl_secs: Option<u64>,
    /// Public name in the invite (defaults to the local hostname).
    #[arg(long)]
    host_name: Option<String>,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

impl Invite {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let explicit_root = self.root.root.as_deref();
        let root = self.root.resolve().await?;
        let client = HostClient::connect(&root, None).await?;
        let ttl_secs = self.ttl_secs.unwrap_or(300);
        let invite = client
            .prepare_peer_pairing(PeerPairingOptions {
                host_name: self
                    .host_name
                    .unwrap_or_else(maka_remote_pairing::default_host_name),
                label: self.label,
                ttl_secs: self.ttl_secs,
            })
            .await
            .map_err(|err| enrich_no_relay_invite_error(err, explicit_root))?;
        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::to_string(&invite)?);
        } else {
            print!("{}", format_invite_human(&invite, ttl_secs, explicit_root));
        }
        Ok(())
    }
}

fn enrich_no_relay_invite_error(error: HostError, explicit_root: Option<&Path>) -> HostError {
    let message = error.to_string();
    if !message.contains("no active native relay routes") {
        return error;
    }
    let root_flag = root_flag_suffix(explicit_root);
    format!(
        "{message}.
         Personal pairing invites require an active Public Relay connection.
         Configure a Public Relay and wait for it to connect:
           maka host relay set <RELAY_URL>{root_flag}
           maka host relay show{root_flag}
         To connect via a Maka Server fleet instead of personal pairing:
           maka host join --invite-link '<INVITE_LINK>'{root_flag}"
    )
    .into()
}

fn format_invite_human(
    invite: &PeerPairingInvite,
    ttl_secs: u64,
    explicit_root: Option<&Path>,
) -> String {
    let mut out = String::new();
    let root_flag = root_flag_suffix(explicit_root);
    let _ = writeln!(out, "Pairing invite ready (valid for {ttl_secs}s)");
    let _ = writeln!(out, "  Invite URI:    {}", invite.uri);
    let _ = writeln!(out, "  Host Peer ID:  {}", invite.host_peer_id);
    if !invite.relays.is_empty() {
        let relays: Vec<&str> = invite.relays.iter().map(|r| r.url.as_str()).collect();
        let _ = writeln!(out, "  Relays:        {}", relays.join(", "));
    }
    let _ = writeln!(
        out,
        "Paste this URI in Maka Desktop or iOS -> Remote Access -> Pair a computer."
    );
    let _ = writeln!(
        out,
        "Verify the 6-digit code before confirming (run 'maka host relay show{root_flag}' on a supervised Host to view it)."
    );
    out
}

fn format_peers_human(peers: &[HostPeerAccess]) -> String {
    let mut out = String::new();
    if peers.is_empty() {
        let _ = writeln!(out, "No authorized native peers.");
        return out;
    }
    let _ = writeln!(out, "Authorized native peers ({}):", peers.len());
    for peer in peers {
        let label = if peer.label.is_empty() {
            "(unlabeled)"
        } else {
            peer.label.as_str()
        };
        let last = peer.last_active_at.as_deref().unwrap_or("never");
        let _ = writeln!(
            out,
            "  - {}  label={}  created={}  lastActive={}",
            peer.peer_id, label, peer.created_at, last
        );
    }
    out
}

fn format_prepare_human(pairing: &Pairing) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Remote application credential ready");
    let _ = writeln!(out, "  Root ID:        {}", pairing.root_id);
    let _ = writeln!(out, "  Credential ID:  {}", pairing.credential_id);
    let _ = writeln!(out, "  Secret:         {}", pairing.credential);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_remote_pairing::RelayEndpoint;

    #[test]
    fn no_relay_error_preserves_marker_and_prints_guidance() {
        let err = enrich_no_relay_invite_error(
            "running Host has no active native relay routes; connect it to a native relay before issuing an invite".into(),
            Some(Path::new("/tmp/custom-root")),
        );
        let text = err.to_string();
        assert!(text.contains("no active native relay routes"));
        assert!(text.contains("maka host relay set <RELAY_URL> --root '/tmp/custom-root'"));
        assert!(text.contains("instead of personal pairing"));
        assert!(
            text.contains("maka host join --invite-link '<INVITE_LINK>' --root '/tmp/custom-root'")
        );
    }

    #[test]
    fn invite_human_output_includes_uri_and_sas_hint() {
        let rendered = format_invite_human(
            &PeerPairingInvite {
                uri: "maka://pair/v1?ticket=abc".into(),
                host_peer_id: "peer-host".into(),
                root_id: "root-1".into(),
                invite_id: "inv-1".into(),
                expires_at_ms: 12345,
                relays: vec![RelayEndpoint {
                    url: "https://relay.example.com".into(),
                    quic_port: None,
                    cert_sha256: None,
                }],
            },
            300,
            None,
        );
        assert!(rendered.contains("maka://pair/v1?ticket=abc"));
        assert!(rendered.contains("maka host relay show"));
    }
}
