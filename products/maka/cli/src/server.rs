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

mod membership;
mod update;

pub(super) use membership::{
    BuiltinLocalEnrollment, Membership, RelayRefresh, RoamOutcome, enroll, enroll_builtin_local,
};

use clap::{Args, Subcommand, ValueEnum};
use maka_host_runtime::{
    HostError,
    application::host::remote_access::{JoinServer, ServerTrust},
};
use maka_remote_transport::{
    maka_server::WebGatewayLimits,
    maka_server::{
        ExcludeSessionRequest, HostMirrorPauseRequest, InviteRequest, InviteRole, MakaServer,
        MakaServerClient, MakaServerConfig, MirrorSessionCursor, MirrorSessionFilter,
        MirrorTranscriptCursor, PruneOrphansRequest, PublishConfig, RegisteredRootId,
        RestoreSessionRequest, SHARED_CONFIG_BYTES, ServerPeerId, SharedConfig,
        StoragePolicyPreviewRequest, StoragePolicyUpdateRequest, WebAsset,
    },
    server::RelayTls,
};
use serde_json::json;
use std::{net::SocketAddr, num::NonZeroUsize, path::PathBuf};
use tokio_util::sync::CancellationToken;

#[derive(Subcommand)]
pub(super) enum ServerCommand {
    /// Start the control API and the built-in relay.
    Up(Box<ServerUp>),
    /// Issue a time-limited invitation.
    Invite(CreateInvite),
    /// List or revoke registered Hosts.
    Hosts(Hosts),
    /// List or revoke enrolled devices.
    #[command(subcommand)]
    Devices(Devices),
    /// Publish or read portable shared configuration.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// List logical projects and their mirrored checkouts.
    Projects(DirectoryArgs),
    /// List mirrored conversations across Hosts.
    Sessions(MirrorSessionsArgs),
    /// Read a mirrored conversation, including when its Host is offline.
    Transcript {
        #[command(flatten)]
        connection: DirectoryArgs,
        root_id: RegisteredRootId,
        session_id: String,
        /// JSON nextCursor from a previous page.
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Search mirrored conversation titles and text across Hosts.
    Search {
        #[command(flatten)]
        connection: DirectoryArgs,
        query: String,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Inspect and clean up server mirror storage and retention policy.
    #[command(subcommand)]
    Storage(StorageCommand),
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub(super) struct Hosts {
    #[arg(long, requires = "token")]
    server: Option<String>,
    #[arg(long, requires = "server")]
    token: Option<String>,
    #[command(flatten)]
    trust: TrustArgs,
    #[command(subcommand)]
    command: Option<HostAction>,
}

#[derive(Subcommand)]
enum HostAction {
    Revoke {
        #[command(flatten)]
        directory: DirectoryArgs,
        #[arg(long)]
        root_id: RegisteredRootId,
        /// Also delete mirrored history for this computer from the server.
        #[arg(long)]
        purge_mirror: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum StorageCommand {
    /// Show mirror disk usage, per-computer breakdown, policy, and largest sessions.
    Status(DirectoryArgs),
    /// Update (or preview) global retention policy and prune matching idle sessions.
    Policy {
        #[command(flatten)]
        connection: DirectoryArgs,
        /// Retain sessions updated within the last N days (1-3650). Omit with --keep-forever to retain all.
        #[arg(long, conflicts_with = "keep_forever")]
        retention_days: Option<u32>,
        /// Retain sessions indefinitely.
        #[arg(long)]
        keep_forever: bool,
        /// Skip mirroring archived sessions and remove existing archived copies.
        #[arg(long, conflicts_with = "include_archived")]
        exclude_archived: bool,
        /// Include archived sessions in the mirror.
        #[arg(long, conflicts_with = "exclude_archived")]
        include_archived: bool,
        /// Preview matching sessions without modifying policy or deleting data.
        #[arg(long)]
        dry_run: bool,
        /// Skip database compaction (VACUUM) after pruning.
        #[arg(long)]
        no_compact: bool,
    },
    /// Pause mirroring for a computer and clear its mirrored history on the server.
    Pause {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        root_id: RegisteredRootId,
        /// Keep existing mirrored copies while pausing future updates.
        #[arg(long)]
        keep_existing: bool,
        #[arg(long)]
        no_compact: bool,
    },
    /// Resume mirroring for a paused computer.
    Resume {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        root_id: RegisteredRootId,
    },
    /// Delete mirrored history for a revoked, orphan, or paused computer.
    DeleteHost {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        root_id: RegisteredRootId,
        #[arg(long)]
        no_compact: bool,
    },
    /// Delete residual mirrored history for all revoked and orphan computers.
    PruneOrphans {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        no_compact: bool,
    },
    /// Remove a single session from the server mirror and exclude it from future mirroring.
    ExcludeSession {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        root_id: RegisteredRootId,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        no_compact: bool,
    },
    /// Restore mirroring for a previously excluded session.
    RestoreSession {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        root_id: RegisteredRootId,
        #[arg(long)]
        session_id: String,
    },
    /// Optimize search index and compact mirror.sqlite (VACUUM) to reclaim disk space.
    Compact(DirectoryArgs),
}

#[derive(Subcommand)]
pub(super) enum ConfigCommand {
    /// Publish a portable JSON snapshot if the server revision matches.
    Publish {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        expected_revision: u64,
        /// JSON shared configuration bundle.
        #[arg(long)]
        file: PathBuf,
    },
    /// Read the latest shared configuration.
    Show {
        #[command(flatten)]
        connection: DirectoryArgs,
        #[arg(long)]
        since_revision: Option<u64>,
    },
}

#[derive(Subcommand)]
pub(super) enum Devices {
    List(DirectoryArgs),
    Revoke {
        #[command(flatten)]
        directory: DirectoryArgs,
        #[arg(long, value_parser = parse_peer)]
        peer_id: ServerPeerId,
    },
}

fn parse_peer(value: &str) -> Result<ServerPeerId, maka_remote_pairing::PairingError> {
    value.to_owned().try_into()
}

#[derive(Args)]
pub(super) struct ServerUp {
    #[arg(long)]
    state_dir: PathBuf,
    /// External relay used for the native control API and peer connections.
    #[arg(long)]
    relay: Vec<String>,
    #[arg(long, requires = "relay")]
    relay_cert_sha256: Option<String>,
    /// Root Bearer secret for external --relay endpoints used to mint scoped peer grants.
    #[arg(
        long,
        requires = "relay",
        conflicts_with = "control_relay_auth_token_env"
    )]
    control_relay_auth_token: Option<String>,
    /// Environment variable containing the root Bearer secret for external --relay endpoints.
    #[arg(long, requires = "relay", conflicts_with = "control_relay_auth_token")]
    control_relay_auth_token_env: Option<String>,
    /// Plain HTTP relay listener.
    #[arg(long)]
    http: Option<SocketAddr>,
    /// HTTPS relay listener.
    #[arg(long)]
    https: Option<SocketAddr>,
    /// UDP listener for QUIC address discovery (defaults to port 7842 on the --https bind IP when --https is set, or an ephemeral port when --https uses :0).
    #[arg(long, requires = "https")]
    quic: Option<SocketAddr>,
    /// Disable default QUIC address discovery when --https is enabled.
    #[arg(long, conflicts_with = "quic")]
    no_quic: bool,
    /// Loopback HTTP control API listener. Defaults to the next port for HTTP-only.
    #[arg(long)]
    api_http: Option<SocketAddr>,
    /// HTTPS control API listener. Defaults to the next port when --https is used.
    #[arg(long)]
    api_https: Option<SocketAddr>,
    /// DNS name or IP to advertise, required for wildcard binds.
    #[arg(long)]
    advertise_host: Option<String>,
    #[arg(long, requires = "tls_key", conflicts_with = "self_signed")]
    tls_cert: Option<PathBuf>,
    #[arg(long, requires = "tls_cert", conflicts_with = "self_signed")]
    tls_key: Option<PathBuf>,
    /// Generate and retain a self-signed certificate in --state-dir.
    #[arg(long, requires = "tls_san")]
    self_signed: bool,
    #[arg(long, requires = "self_signed")]
    tls_san: Vec<String>,
    #[arg(long)]
    relay_auth_token: Option<String>,
    #[arg(long, conflicts_with = "admin_token_env")]
    admin_token: Option<String>,
    /// Environment variable containing the admin Bearer token.
    #[arg(long)]
    admin_token_env: Option<String>,
    /// Destination for JSON notification POSTs.
    #[arg(long)]
    notify_webhook: Option<reqwest::Url>,
    /// Serve the built-in Maka Web console and chat interface on this server.
    #[arg(long)]
    web: bool,
    /// Allow plaintext HTTP control API and Web Gateway on non-loopback addresses
    /// (for private encrypted networks such as Tailscale or WireGuard).
    #[arg(long)]
    allow_insecure_http: bool,
    /// Enable the HTTPS Web gateway and allow this browser Origin. Repeat to allow more.
    #[arg(long)]
    web_origin: Vec<String>,
    /// Maximum pending browser upgrades.
    #[arg(long)]
    web_handshakes: Option<NonZeroUsize>,
    /// Maximum live browser bridges.
    #[arg(long)]
    web_bridges: Option<NonZeroUsize>,
    /// Maximum outstanding browser tickets.
    #[arg(long)]
    web_tickets: Option<NonZeroUsize>,
    /// Maximum outstanding offers awaiting attach per Host.
    #[arg(long)]
    web_host_offers: Option<NonZeroUsize>,
    /// Also run the selected Host in this process.
    #[arg(long, requires = "root")]
    with_host: bool,
    #[arg(long, requires = "with_host")]
    root: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct CreateInvite {
    #[arg(long)]
    server: String,
    #[arg(long)]
    admin_token: String,
    #[arg(long, value_enum, default_value = "any")]
    role: Role,
    #[arg(long, default_value_t = 3600)]
    ttl_secs: u64,
    #[arg(long, default_value_t = 1)]
    max_uses: u32,
    #[arg(long)]
    label: Option<String>,
    /// Let this device revoke devices and update and restart the standalone Server.
    #[arg(long)]
    control: bool,
    #[command(flatten)]
    trust: TrustArgs,
}

#[derive(Clone, Copy, ValueEnum)]
enum Role {
    Host,
    Device,
    Any,
}

#[derive(Args)]
pub(super) struct DirectoryArgs {
    #[arg(long)]
    server: String,
    #[arg(long)]
    token: String,
    #[command(flatten)]
    trust: TrustArgs,
}

#[derive(Args)]
pub(super) struct MirrorSessionsArgs {
    #[command(flatten)]
    connection: DirectoryArgs,
    #[arg(long)]
    repo_identity: Option<String>,
    #[arg(long)]
    root_id: Option<RegisteredRootId>,
    #[arg(long)]
    limit: Option<u32>,
    /// JSON nextCursor from a previous page.
    #[arg(long)]
    cursor: Option<String>,
}

#[derive(Args)]
pub(super) struct HostJoin {
    #[arg(required_unless_present = "invite_link")]
    server_url: Option<String>,
    #[arg(long, conflicts_with_all=["server_url","token","token_stdin"])]
    invite_link: Option<String>,
    /// Additional Maka Server addresses (repeatable).
    #[arg(long = "alt-url")]
    server_urls: Vec<String>,
    /// Invitation token.
    #[arg(
        long,
        required_unless_present_any = ["token_stdin","invite_link"],
        conflicts_with = "token_stdin"
    )]
    token: Option<String>,
    /// Read the invitation token from stdin until EOF.
    #[arg(long)]
    pub(super) token_stdin: bool,
    #[command(flatten)]
    root: crate::args::Root,
    #[arg(long)]
    name: Option<String>,
    /// Keep this Host's projects and sessions out of the server mirror.
    #[arg(long)]
    no_mirror: bool,
    /// Disable automatic adoption of this server's shared configuration.
    #[arg(long)]
    no_config_sync: bool,
    #[command(flatten)]
    trust: TrustArgs,
}

#[derive(Args)]
struct TrustArgs {
    /// SHA-256 digest of the control API's TLS leaf (hex).
    #[arg(long, conflicts_with = "ca_der")]
    cert_sha256: Option<String>,
    /// Trust this CA certificate (DER) for the control API.
    #[arg(long)]
    ca_der: Option<PathBuf>,
    /// Allow plaintext HTTP to non-loopback servers (for private encrypted networks
    /// such as Tailscale or WireGuard).
    #[arg(long)]
    allow_insecure_http: bool,
}

impl TrustArgs {
    async fn read_server_trust(self) -> Result<(ServerTrust, bool), HostError> {
        let allow_insecure_http = self.allow_insecure_http;
        let trust = if let Some(pin) = self.cert_sha256 {
            let mut bytes = [0; 32];
            hex::decode_to_slice(pin, &mut bytes)?;
            ServerTrust::LeafSha256(bytes)
        } else if let Some(path) = self.ca_der {
            ServerTrust::CaDer(crate::serve::remote_access::read_ca(path).await?)
        } else {
            ServerTrust::System
        };
        Ok((trust, allow_insecure_http))
    }

    async fn client(self, server_url: &str) -> Result<MakaServerClient, HostError> {
        let (trust, allow_insecure_http) = self.read_server_trust().await?;
        MakaServerClient::new_with_insecure_http(
            server_url,
            membership::tls_trust(&trust),
            allow_insecure_http,
        )
    }
}

impl ServerCommand {
    pub async fn run(self) -> Result<(), HostError> {
        match self {
            Self::Up(args) => args.run().await,
            Self::Config(ConfigCommand::Publish {
                connection,
                expected_revision,
                file,
            }) => {
                use tokio::io::AsyncReadExt;
                let client = connection.trust.client(&connection.server).await?;
                let mut data = Vec::new();
                tokio::fs::File::open(file)
                    .await?
                    .take((SHARED_CONFIG_BYTES + 1) as u64)
                    .read_to_end(&mut data)
                    .await?;
                if data.len() > SHARED_CONFIG_BYTES {
                    return Err("shared configuration exceeds maximum size".into());
                }
                let config: SharedConfig = serde_json::from_slice(&data)?;
                let result = client
                    .publish_config(
                        &connection.token,
                        &PublishConfig {
                            expected_revision,
                            config,
                        },
                    )
                    .await?;
                println!("{}", serde_json::to_string(&result)?);
                Ok(())
            }
            Self::Config(ConfigCommand::Show {
                connection,
                since_revision,
            }) => {
                let client = connection.trust.client(&connection.server).await?;
                let result = client
                    .latest_config(&connection.token, since_revision)
                    .await?;
                println!("{}", serde_json::to_string(&result)?);
                Ok(())
            }
            Self::Invite(args) => {
                let (trust, allow_insecure_http) = args.trust.read_server_trust().await?;
                let client = MakaServerClient::new_with_insecure_http(
                    &args.server,
                    membership::tls_trust(&trust),
                    allow_insecure_http,
                )?;
                let mut invite = client
                    .invite(
                        &args.admin_token,
                        &InviteRequest {
                            role: match args.role {
                                Role::Host => InviteRole::Host,
                                Role::Device => InviteRole::Device,
                                Role::Any => InviteRole::Any,
                            },
                            label: args.label,
                            ttl_secs: args.ttl_secs,
                            max_uses: args.max_uses,
                            control: args.control,
                        },
                    )
                    .await?;
                let admin_pin = match trust {
                    ServerTrust::LeafSha256(bytes) => Some(hex::encode(bytes)),
                    ServerTrust::CaDer(ca_der) => {
                        let leaf =
                            MakaServerClient::ca_verified_leaf_sha256(&invite.server_url, ca_der)
                                .await?;
                        invite.cert_sha256 = Some(hex::encode(leaf));
                        None
                    }
                    ServerTrust::System => None,
                };
                let mut link = reqwest::Url::parse("maka://server/v1")?;
                {
                    let mut query = link.query_pairs_mut();
                    query.append_pair("url", &invite.server_url);
                    for alt in &invite.server_urls {
                        if alt != &invite.server_url {
                            query.append_pair("alt", alt);
                        }
                    }
                    query.append_pair("invite", &invite.token);
                    if let Some(pin) = admin_pin.as_ref().or(invite.cert_sha256.as_ref()) {
                        query.append_pair("pin", pin);
                    }
                }
                if let Some(profile) = &invite.profile {
                    profile.append_to(&mut link)?;
                }
                #[derive(serde::Serialize)]
                #[serde(rename_all = "camelCase")]
                struct InviteOutput {
                    #[serde(flatten)]
                    invite: maka_remote_transport::maka_server::Invite,
                    invite_link: String,
                }
                println!(
                    "{}",
                    serde_json::to_string(&InviteOutput {
                        invite,
                        invite_link: link.into(),
                    })?
                );
                Ok(())
            }
            Self::Hosts(Hosts {
                command:
                    Some(HostAction::Revoke {
                        directory: args,
                        root_id,
                        purge_mirror,
                    }),
                ..
            }) => {
                let client = args.trust.client(&args.server).await?;
                println!(
                    "{}",
                    serde_json::to_string(
                        &client
                            .revoke_host_with_options(&args.token, root_id, purge_mirror)
                            .await?
                    )?
                );
                Ok(())
            }
            Self::Hosts(Hosts {
                server,
                token,
                trust,
                command: None,
            }) => {
                let (server, token) = server
                    .zip(token)
                    .ok_or("listing Hosts requires --server and --token")?;
                let client = trust.client(&server).await?;
                let directory = client.directory(&token).await?;
                println!(
                    "{}",
                    json!({"hosts": directory.hosts, "revokedHosts": directory.revoked_hosts, "directoryRevision": directory.directory_revision})
                );
                Ok(())
            }
            Self::Devices(Devices::List(args)) => {
                let client = args.trust.client(&args.server).await?;
                let directory = client.directory(&args.token).await?;
                println!(
                    "{}",
                    json!({
                        "authorizedDevices": directory.devices,
                        "revokedPeers": directory.revoked_peers,
                        "directoryRevision": directory.directory_revision,
                    })
                );
                Ok(())
            }
            Self::Devices(Devices::Revoke {
                directory: args,
                peer_id,
            }) => {
                let client = args.trust.client(&args.server).await?;
                println!(
                    "{}",
                    serde_json::to_string(&client.revoke(&args.token, peer_id).await?)?
                );
                Ok(())
            }
            Self::Projects(args) => {
                let client = args.trust.client(&args.server).await?;
                println!(
                    "{}",
                    serde_json::to_string(&client.mirror_projects(&args.token).await?)?
                );
                Ok(())
            }
            Self::Sessions(args) => {
                let connection = args.connection;
                let client = connection.trust.client(&connection.server).await?;
                let filter = MirrorSessionFilter {
                    repo_identity: args.repo_identity,
                    root_id: args.root_id,
                    limit: args.limit,
                    cursor: args
                        .cursor
                        .as_deref()
                        .map(serde_json::from_str::<MirrorSessionCursor>)
                        .transpose()?,
                };
                println!(
                    "{}",
                    serde_json::to_string(
                        &client.mirror_sessions(&connection.token, &filter).await?
                    )?
                );
                Ok(())
            }
            Self::Transcript {
                connection,
                root_id,
                session_id,
                cursor,
                limit,
            } => {
                let client = connection.trust.client(&connection.server).await?;
                let cursor = cursor
                    .as_deref()
                    .map(serde_json::from_str::<MirrorTranscriptCursor>)
                    .transpose()?;
                println!(
                    "{}",
                    serde_json::to_string(
                        &client
                            .mirror_transcript(
                                &connection.token,
                                &root_id,
                                &session_id,
                                cursor.as_ref(),
                                limit
                            )
                            .await?
                    )?
                );
                Ok(())
            }
            Self::Search {
                connection,
                query,
                limit,
            } => {
                let client = connection.trust.client(&connection.server).await?;
                println!(
                    "{}",
                    serde_json::to_string(
                        &client
                            .mirror_search(&connection.token, &query, limit)
                            .await?
                    )?
                );
                Ok(())
            }
            Self::Storage(cmd) => match cmd {
                StorageCommand::Status(args) => {
                    let client = args.trust.client(&args.server).await?;
                    println!(
                        "{}",
                        serde_json::to_string(&client.storage_overview(&args.token).await?)?
                    );
                    Ok(())
                }
                StorageCommand::Policy {
                    connection,
                    retention_days,
                    keep_forever,
                    exclude_archived,
                    include_archived,
                    dry_run,
                    no_compact,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let preserve_retention = !keep_forever && retention_days.is_none();
                    let days = if keep_forever { None } else { retention_days };
                    let exclude_archived = if exclude_archived {
                        Some(true)
                    } else if include_archived {
                        Some(false)
                    } else {
                        None
                    };
                    if dry_run {
                        let out = client
                            .storage_policy_preview(
                                &connection.token,
                                &StoragePolicyPreviewRequest {
                                    retention_days: days,
                                    preserve_retention,
                                    exclude_archived,
                                },
                            )
                            .await?;
                        println!("{}", serde_json::to_string(&out)?);
                    } else {
                        let out = client
                            .storage_update_policy(
                                &connection.token,
                                &StoragePolicyUpdateRequest {
                                    retention_days: days,
                                    preserve_retention,
                                    exclude_archived,
                                    compact: !no_compact,
                                },
                            )
                            .await?;
                        println!("{}", serde_json::to_string(&out)?);
                    }
                    Ok(())
                }
                StorageCommand::Pause {
                    connection,
                    root_id,
                    keep_existing,
                    no_compact,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let out = client
                        .storage_set_host_pause(
                            &connection.token,
                            &root_id,
                            &HostMirrorPauseRequest {
                                paused: true,
                                purge_existing: !keep_existing,
                                compact: !no_compact,
                            },
                        )
                        .await?;
                    println!("{}", serde_json::to_string(&out)?);
                    Ok(())
                }
                StorageCommand::Resume {
                    connection,
                    root_id,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let out = client
                        .storage_set_host_pause(
                            &connection.token,
                            &root_id,
                            &HostMirrorPauseRequest {
                                paused: false,
                                purge_existing: false,
                                compact: false,
                            },
                        )
                        .await?;
                    println!("{}", serde_json::to_string(&out)?);
                    Ok(())
                }
                StorageCommand::DeleteHost {
                    connection,
                    root_id,
                    no_compact,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let out = client
                        .storage_delete_host(&connection.token, &root_id, !no_compact)
                        .await?;
                    println!("{}", serde_json::to_string(&out)?);
                    Ok(())
                }
                StorageCommand::PruneOrphans {
                    connection,
                    no_compact,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let out = client
                        .storage_prune_orphans(
                            &connection.token,
                            &PruneOrphansRequest {
                                compact: !no_compact,
                            },
                        )
                        .await?;
                    println!("{}", serde_json::to_string(&out)?);
                    Ok(())
                }
                StorageCommand::ExcludeSession {
                    connection,
                    root_id,
                    session_id,
                    no_compact,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let out = client
                        .storage_exclude_session(
                            &connection.token,
                            &ExcludeSessionRequest {
                                root_id,
                                session_id,
                                compact: !no_compact,
                            },
                        )
                        .await?;
                    println!("{}", serde_json::to_string(&out)?);
                    Ok(())
                }
                StorageCommand::RestoreSession {
                    connection,
                    root_id,
                    session_id,
                } => {
                    let client = connection.trust.client(&connection.server).await?;
                    let out = client
                        .storage_restore_session(
                            &connection.token,
                            &RestoreSessionRequest {
                                root_id,
                                session_id,
                            },
                        )
                        .await?;
                    println!("{}", serde_json::to_string(&out)?);
                    Ok(())
                }
                StorageCommand::Compact(args) => {
                    let client = args.trust.client(&args.server).await?;
                    println!(
                        "{}",
                        serde_json::to_string(&client.storage_compact(&args.token).await?)?
                    );
                    Ok(())
                }
            },
        }
    }
}

impl ServerUp {
    fn effective_quic(&self) -> Option<SocketAddr> {
        crate::relay::resolve_quic_addr(self.https, self.quic, self.no_quic)
    }

    async fn run(mut self) -> Result<(), HostError> {
        if self.http.is_none() && self.https.is_none() {
            self.http = Some(([127, 0, 0, 1], 3340).into());
        }
        if self.api_http.is_none() && self.api_https.is_none() {
            if let Some(relay) = self.https {
                self.api_https = Some(adjacent(relay)?);
            } else if let Some(relay) = self.http {
                let mut api = adjacent(relay)?;
                if !self.allow_insecure_http && !api.ip().is_loopback() {
                    api.set_ip(if api.is_ipv4() {
                        std::net::Ipv4Addr::LOCALHOST.into()
                    } else {
                        std::net::Ipv6Addr::LOCALHOST.into()
                    });
                }
                self.api_http = Some(api);
            }
        }
        self.quic = self.effective_quic();

        let cancel = CancellationToken::new();
        let _signals = crate::signals::watch(cancel.clone())?;
        let (updates, handoff) = update::configure(&self).await?;
        let host = match self.root {
            Some(path) => Some(crate::serve::open_owner(&path, None).await?),
            None => None,
        };
        let credentials = match (self.self_signed, self.tls_cert.zip(self.tls_key)) {
            (true, _) => {
                Some(RelayTls::persistent_self_signed(self.state_dir.clone(), self.tls_san).await?)
            }
            (false, Some((cert, key))) => Some(RelayTls::from_pem(
                &tokio::fs::read(cert).await?,
                &tokio::fs::read(key).await?,
            )?),
            (false, None) => None,
        };
        let admin_token =
            match self.admin_token_env {
                Some(name) => Some(std::env::var(&name).map_err(|error| {
                    format!("cannot read admin Bearer token from {name}: {error}")
                })?),
                None => self.admin_token,
            };
        let defaults = WebGatewayLimits::default();
        let web_limits = WebGatewayLimits {
            handshakes: self.web_handshakes.unwrap_or(defaults.handshakes),
            bridges: self.web_bridges.unwrap_or(defaults.bridges),
            tickets: self.web_tickets.unwrap_or(defaults.tickets),
            host_offers: self.web_host_offers.unwrap_or(defaults.host_offers),
        };
        let control_relay_auth_token = match self.control_relay_auth_token_env {
            Some(name) => Some(std::env::var(&name).map_err(|error| {
                format!("cannot read control relay Bearer token from {name}: {error}")
            })?),
            None => self.control_relay_auth_token,
        };
        let relays = self
            .relay
            .into_iter()
            .map(|url| {
                maka_remote_transport::Relay::new(
                    &maka_remote_pairing::RelayEndpoint {
                        url,
                        quic_port: None,
                        cert_sha256: self.relay_cert_sha256.clone(),
                    },
                    None,
                    control_relay_auth_token.clone(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let options = MakaServerConfig {
            state_dir: self.state_dir,
            relay_http: self.http,
            relay_https: self.https,
            quic: self.quic,
            api_http: self.api_http,
            api_https: self.api_https,
            advertise_host: self.advertise_host,
            extra_advertise_hosts: Vec::new(),
            credentials,
            publish_pin: self.self_signed,
            relay_auth_token: self.relay_auth_token,
            admin_token,
            notify_webhook: self.notify_webhook,
            limits: Default::default(),
            web_origins: self.web_origin,
            web_limits,
            version: maka_updater::BuildInfo::current().version,
            updates,
            web_ui: self.web.then(embedded_web_assets),
            allow_insecure_http: self.allow_insecure_http,
        };
        let (server, ready) = MakaServer::bind_with_control_relays(options, &relays).await?;
        let initialize_host = async {
            let mut event = serde_json::to_value(&ready)?;
            event["kind"] = "ready".into();
            println!("{event}");
            if let Some(owner) = host {
                let trust = if self.self_signed && ready.api_https_addr.is_some() {
                    let mut pin = [0; 32];
                    hex::decode_to_slice(
                        ready
                            .cert_sha256
                            .as_deref()
                            .expect("self-signed API TLS pin"),
                        &mut pin,
                    )?;
                    ServerTrust::LeafSha256(pin)
                } else {
                    ServerTrust::System
                };
                Ok(Some(
                    membership::join_local(
                        owner,
                        &server,
                        &ready.server_url,
                        trust,
                        self.allow_insecure_http,
                    )
                    .await?,
                ))
            } else {
                Ok(None)
            }
        }
        .await;
        let host = match initialize_host {
            Ok(host) => host,
            Err(error) => return Err::<(), HostError>(error).and(server.shutdown().await),
        };
        let control = run_server(server, &cancel, handoff);
        let Some(owner) = host else {
            return control.await;
        };
        let serving = crate::serve::run_owned(owner, None, None, None, cancel.clone());
        tokio::pin!(serving, control);
        tokio::select! {
            result = &mut serving => {
                cancel.cancel();
                result.and(control.await)
            }
            result = &mut control => {
                if !cancel.is_cancelled() {
                    match &result {
                        Ok(()) => log::warn!("Maka Server stopped while the local Host was serving"),
                        Err(error) => log::warn!("Maka Server stopped while the local Host was serving: {error}"),
                    }
                }
                result.and(serving.await)
            }
        }
    }
}

pub(crate) fn embedded_web_assets() -> &'static [WebAsset] {
    static ASSETS: std::sync::LazyLock<Vec<WebAsset>> = std::sync::LazyLock::new(|| {
        maka_server_web::ASSETS
            .iter()
            .map(|asset| WebAsset {
                path: asset.path,
                content_type: asset.content_type,
                bytes: asset.bytes,
                gzipped: asset.gzipped,
                immutable: asset.immutable,
            })
            .collect()
    });
    ASSETS.as_slice()
}

async fn run_server(
    mut server: MakaServer,
    cancel: &CancellationToken,
    mut handoff: tokio::sync::mpsc::Receiver<update::Handoff>,
) -> Result<(), HostError> {
    let result = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break Ok(None),
            result = server.join() => break result.map(|()| None),
            Some(request) = handoff.recv() => {
                if let Some(command) = request.install().await {
                    break Ok(Some(command));
                }
            }
        }
    };
    let shutdown = server.shutdown().await;
    let command = result?;
    shutdown?;
    if let Some(command) = command
        && !cancel.is_cancelled()
    {
        update::restart(command).await?;
    }
    Ok(())
}

fn adjacent(mut address: SocketAddr) -> Result<SocketAddr, HostError> {
    if address.port() != 0 {
        address.set_port(
            address
                .port()
                .checked_add(1)
                .ok_or("set an explicit API listener when the relay uses port 65535")?,
        );
    }
    Ok(address)
}

impl HostJoin {
    pub async fn run(self) -> Result<(), HostError> {
        use crate::host_client::HostClient;
        use std::io::ErrorKind;

        let mut trust = self.trust;
        let (server_url, server_urls, invite) = if let Some(uri) = self.invite_link {
            let link = maka_remote_transport::ServerInvitation::parse(&uri)?;
            trust.cert_sha256 = link.cert_sha256;
            (link.server_url, link.server_urls, link.token)
        } else {
            (
                self.server_url.expect("required by clap"),
                self.server_urls,
                match self.token {
                    Some(token) => token,
                    None => read_join_token().await?,
                },
            )
        };
        let (trust, allow_insecure_http) = trust.read_server_trust().await?;
        let request = JoinServer {
            server_url,
            server_urls,
            invite,
            name: self.name,
            trust,
            no_mirror: self.no_mirror,
            no_config_sync: self.no_config_sync,
            allow_insecure_http,
            companion_device: None,
        };
        let path = &self.root.root;
        let unavailable = |error: &HostError, kinds: &[ErrorKind]| {
            error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| kinds.contains(&error.kind()))
        };
        let result = match HostClient::connect(path, None).await {
            Ok(host) => host.join_server(request).await?,
            Err(error)
                if unavailable(&error, &[ErrorKind::NotFound, ErrorKind::ConnectionRefused]) =>
            {
                match crate::serve::open_owner(path, None).await {
                    Ok(owner) => membership::join(owner, request).await?,
                    // A Host may publish its registration between discovery and leasing.
                    Err(error) if unavailable(&error, &[ErrorKind::WouldBlock]) => {
                        HostClient::connect(path, None)
                            .await?
                            .join_server(request)
                            .await?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        println!("{}", serde_json::to_string(&result)?);
        Ok(())
    }
}

pub(super) async fn read_join_token() -> Result<String, HostError> {
    use std::io::Read;

    const MAX_BYTES: u64 = 4096;
    tokio::task::spawn_blocking(|| {
        let mut input = String::new();
        std::io::stdin()
            .lock()
            .take(MAX_BYTES + 1)
            .read_to_string(&mut input)?;
        if input.len() as u64 > MAX_BYTES {
            return Err("stdin invitation token exceeds 4096 bytes".into());
        }
        let token = input.trim();
        if !maka_remote_pairing::valid_relay_bearer(token) {
            return Err("stdin must contain one valid invitation token".into());
        }
        Ok(token.to_owned())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::ServerUp;
    use clap::{Parser, error::ErrorKind};
    use std::net::SocketAddr;

    #[derive(Parser)]
    struct TestServerUp {
        #[command(flatten)]
        up: ServerUp,
    }

    fn parse_server_up_quic(args: &[&str]) -> Result<Option<SocketAddr>, ErrorKind> {
        let base = ["--state-dir", "state"];
        let cli_result = crate::args::Cli::try_parse_from(
            ["maka", "server", "up"]
                .into_iter()
                .chain(base)
                .chain(args.iter().copied()),
        );
        let parsed = TestServerUp::try_parse_from(
            ["up"].into_iter().chain(base).chain(args.iter().copied()),
        );
        match (cli_result, parsed) {
            (Ok(_), Ok(test)) => Ok(test.up.effective_quic()),
            (Err(cli_err), Err(test_err)) => {
                assert_eq!(cli_err.kind(), test_err.kind());
                Err(cli_err.kind())
            }
            (cli, test) => panic!(
                "Cli and TestServerUp parse results diverged: cli={:?}, test={:?}",
                cli.err(),
                test.err()
            ),
        }
    }

    #[test]
    fn server_up_quic_defaults_and_overrides() {
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "0.0.0.0:443",
                "--self-signed",
                "--tls-san",
                "server.example"
            ]),
            Ok(Some("0.0.0.0:7842".parse().unwrap()))
        );
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "[::]:443",
                "--self-signed",
                "--tls-san",
                "server.example"
            ]),
            Ok(Some("[::]:7842".parse().unwrap()))
        );
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "[fe80::1%3]:443",
                "--self-signed",
                "--tls-san",
                "server.example"
            ]),
            Ok(Some("[fe80::1%3]:7842".parse().unwrap()))
        );
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "127.0.0.1:0",
                "--self-signed",
                "--tls-san",
                "127.0.0.1"
            ]),
            Ok(Some("127.0.0.1:0".parse().unwrap()))
        );
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "0.0.0.0:443",
                "--no-quic",
                "--self-signed",
                "--tls-san",
                "server.example"
            ]),
            Ok(None)
        );
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "0.0.0.0:443",
                "--quic",
                "0.0.0.0:8443",
                "--self-signed",
                "--tls-san",
                "server.example"
            ]),
            Ok(Some("0.0.0.0:8443".parse().unwrap()))
        );
        assert_eq!(
            parse_server_up_quic(&[
                "--https",
                "0.0.0.0:443",
                "--quic",
                "0.0.0.0:8443",
                "--no-quic",
                "--self-signed",
                "--tls-san",
                "server.example"
            ]),
            Err(ErrorKind::ArgumentConflict)
        );
        assert_eq!(
            parse_server_up_quic(&["--http", "127.0.0.1:3340"]),
            Ok(None)
        );
        assert_eq!(parse_server_up_quic(&[]), Ok(None));
    }

    #[test]
    fn host_join_requires_exactly_one_token_source() {
        let args = [
            "maka",
            "host",
            "join",
            "https://example.com",
            "--root",
            "root",
        ];
        for (flags, error) in [
            (&[][..], Some(ErrorKind::MissingRequiredArgument)),
            (&["--token", "invite"], None),
            (&["--token-stdin"], None),
            (
                &["--token", "invite", "--token-stdin"],
                Some(ErrorKind::ArgumentConflict),
            ),
        ] {
            let result =
                crate::args::Cli::try_parse_from(args.into_iter().chain(flags.iter().copied()));
            assert_eq!(result.err().map(|error| error.kind()), error);
        }
    }
}
