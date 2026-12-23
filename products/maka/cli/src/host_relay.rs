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
    host_client::{HostClient, HostTarget},
    serve::remote_access::read_ca,
};
use clap::{Args, Subcommand};
use maka_config::ConfigurationStore;
use maka_host_runtime::{
    HostError,
    application::host::remote_access::{
        CliOverrides, ConnectionStatus, RelayAuthUpdate, RemoteAccessConfig, RemoteAccessStatus,
        RemoteAccessUpdate, RemoteRelayUpdate, SasNotice,
    },
};
use maka_remote_pairing::RelayEndpoint;
use maka_remote_transport::Relay;
use serde::Serialize;
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Subcommand)]
pub(super) enum HostRelay {
    /// Show persistent Public Relay configuration and live connection state when the Host is running.
    Show(Show),
    /// Configure and persist one or more Public Relay URLs for this State Root.
    Set(Set),
    /// Disable and clear persistent Public Relay configuration and saved relay Bearer tokens.
    Clear(Clear),
}

#[derive(Args)]
pub(super) struct Show {
    #[command(flatten)]
    root: OptionalRoot,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(super) struct Set {
    /// Public Relay URL (pass multiple URLs for failover; modifiers require a single URL).
    #[arg(required = true)]
    url: Vec<String>,
    #[command(flatten)]
    root: OptionalRoot,
    /// Disable direct IP transports and always route through the relay.
    #[arg(long)]
    relay_only: bool,
    /// Override the relay's QUIC UDP port.
    #[arg(long)]
    quic_port: Option<u16>,
    /// Pin the relay's TLS leaf certificate SHA-256 (64 hex characters).
    #[arg(long, conflicts_with = "ca_der")]
    cert_sha256: Option<String>,
    /// Trust this DER-encoded CA certificate for the relay.
    #[arg(long, conflicts_with = "cert_sha256")]
    ca_der: Option<PathBuf>,
    /// Bearer token for authenticating with the relay.
    #[arg(long, conflicts_with_all = ["auth_token_env", "clear_auth_token"])]
    auth_token: Option<String>,
    /// Environment variable containing the relay Bearer token.
    #[arg(long, conflicts_with_all = ["auth_token", "clear_auth_token"])]
    auth_token_env: Option<String>,
    /// Remove any previously stored Bearer token for this relay URL.
    #[arg(long)]
    clear_auth_token: bool,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(super) struct Clear {
    #[command(flatten)]
    root: OptionalRoot,
    /// Print raw JSON even in an interactive terminal.
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RelayShowOutput {
    #[serde(flatten)]
    config: RemoteAccessConfig,
    host_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<ConnectionStatus>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    connected_relays: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cli_overrides: Option<CliOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sas: Option<SasNotice>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RelayMutationOutput {
    #[serde(flatten)]
    config: RemoteAccessConfig,
    host_running: bool,
    applied_live: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cli_overrides: Option<CliOverrides>,
}

impl HostRelay {
    pub async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        match self {
            Self::Show(args) => args.run(stdout_tty).await,
            Self::Set(args) => args.run(stdout_tty).await,
            Self::Clear(args) => args.run(stdout_tty).await,
        }
    }
}

fn now_ms() -> Result<u64, HostError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock precedes Unix epoch")?;
    u64::try_from(elapsed.as_millis()).map_err(|_| "system clock overflows milliseconds".into())
}

fn from_live_status(status: RemoteAccessStatus) -> RelayShowOutput {
    let cli_overrides = (status.cli_overrides.relays || status.cli_overrides.relay_only)
        .then_some(status.cli_overrides);
    RelayShowOutput {
        config: status.config,
        host_running: true,
        status: Some(status.status),
        connected_relays: status.connected_relays,
        error: status.error,
        cli_overrides,
        sas: status.sas,
    }
}

impl Show {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let explicit_root = self.root.root.as_deref();
        let path = self.root.resolve().await?;
        let output = match HostClient::resolve_target(&path, false).await? {
            HostTarget::Live(host) => from_live_status(host.remote_access_status(None).await?),
            HostTarget::Offline(owner) => {
                let store = ConfigurationStore::for_root(Arc::new(owner)).await?;
                RelayShowOutput {
                    config: store.remote_access_config().await?,
                    host_running: false,
                    status: None,
                    connected_relays: Vec::new(),
                    error: None,
                    cli_overrides: None,
                    sas: None,
                }
            }
        };
        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::to_string(&output)?);
        } else {
            print!("{}", format_show_human(&output, explicit_root));
        }
        Ok(())
    }
}

impl Set {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        if self.url.len() > 1
            && (self.quic_port.is_some()
                || self.cert_sha256.is_some()
                || self.ca_der.is_some()
                || self.auth_token.is_some()
                || self.auth_token_env.is_some()
                || self.clear_auth_token)
        {
            return Err(
                "relay TLS, QUIC port and Bearer options require a single relay URL".into(),
            );
        }
        let token = crate::relay::bearer(self.auth_token, self.auth_token_env)?;
        let (ca_path, ca_bytes) = match self.ca_der {
            Some(path) => {
                let bytes = read_ca(path.clone()).await?;
                // Canonicalize before persisting so supervised services with a different cwd resolve it.
                let canonical =
                    tokio::task::spawn_blocking(move || std::fs::canonicalize(path)).await??;
                (Some(canonical), Some(bytes))
            }
            None => (None, None),
        };

        let mut relays = Vec::with_capacity(self.url.len());
        for url in self.url {
            let endpoint = RelayEndpoint {
                url,
                quic_port: self.quic_port,
                cert_sha256: self.cert_sha256.clone(),
            };
            // Validate URL, CA DER certificate trust, and Bearer rules before persisting or IPC.
            Relay::new(&endpoint, ca_bytes.clone(), token.clone())?;
            let auth = if let Some(secret) = &token {
                RelayAuthUpdate::Replace(secret.clone())
            } else if self.clear_auth_token {
                RelayAuthUpdate::Clear
            } else {
                RelayAuthUpdate::Keep
            };
            relays.push(RemoteRelayUpdate {
                endpoint,
                ca_der_path: ca_path.clone(),
                auth,
            });
        }
        let update = RemoteAccessUpdate {
            enabled: true,
            relay_only: self.relay_only,
            relays,
        };

        let explicit_root = self.root.root.as_deref();
        let path = self.root.resolve().await?;
        let output = match HostClient::resolve_target(&path, true).await? {
            HostTarget::Live(host) => apply_live(&host, update).await?,
            HostTarget::Offline(owner) => {
                let store = ConfigurationStore::for_root(Arc::new(owner)).await?;
                let config = store.update_remote_access(update, now_ms()?).await?;
                RelayMutationOutput {
                    config,
                    host_running: false,
                    applied_live: false,
                    cli_overrides: None,
                }
            }
        };

        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::to_string(&output)?);
        } else {
            print!("{}", format_set_human(&output, explicit_root));
        }
        Ok(())
    }
}

impl Clear {
    async fn run(self, stdout_tty: bool) -> Result<(), HostError> {
        let update = RemoteAccessUpdate {
            enabled: false,
            relay_only: false,
            relays: Vec::new(),
        };
        let explicit_root = self.root.root.as_deref();
        let path = self.root.resolve().await?;
        let output = match HostClient::resolve_target(&path, false).await? {
            HostTarget::Live(host) => apply_live(&host, update).await?,
            HostTarget::Offline(owner) => {
                let store = ConfigurationStore::for_root(Arc::new(owner)).await?;
                let config = store.update_remote_access(update, now_ms()?).await?;
                RelayMutationOutput {
                    config,
                    host_running: false,
                    applied_live: false,
                    cli_overrides: None,
                }
            }
        };

        if OutputMode::resolve(self.json, stdout_tty) == OutputMode::Json {
            println!("{}", serde_json::to_string(&output)?);
        } else {
            print!("{}", format_clear_human(&output, explicit_root));
        }
        Ok(())
    }
}

async fn apply_live(
    host: &HostClient,
    update: RemoteAccessUpdate,
) -> Result<RelayMutationOutput, HostError> {
    let receipt = host.update_remote_access(update).await?;
    Ok(RelayMutationOutput {
        config: receipt.config,
        host_running: true,
        applied_live: receipt.applied_live,
        cli_overrides: receipt.cli_overrides,
    })
}

fn format_show_human(output: &RelayShowOutput, explicit_root: Option<&Path>) -> String {
    let mut out = String::new();
    let root_flag = root_flag_suffix(explicit_root);
    let state = if output.config.enabled {
        if output.config.relay_only {
            "enabled (relay-only)"
        } else {
            "enabled"
        }
    } else {
        "disabled"
    };
    let _ = writeln!(out, "Public Relay: {state}");
    if output.config.relays.is_empty() {
        let _ = writeln!(out, "  Relays: none");
    } else {
        let _ = writeln!(out, "  Relays:");
        for relay in &output.config.relays {
            let _ = write!(out, "    - {}", relay.endpoint.url);
            if let Some(port) = relay.endpoint.quic_port {
                let _ = write!(out, " (quic:{port})");
            }
            if let Some(pin) = &relay.endpoint.cert_sha256 {
                let short = &pin[..pin.len().min(12)];
                let _ = write!(out, " [pin:{short}...]");
            } else if let Some(ca) = &relay.ca_der_path {
                let _ = write!(out, " [ca:{}]", ca.display());
            }
            if relay.has_auth_token {
                let _ = write!(out, " [bearer]");
            }
            let _ = writeln!(out);
        }
    }
    if output.host_running {
        let status = match output.status {
            Some(ConnectionStatus::Connected) => "connected",
            Some(ConnectionStatus::Starting) => "starting",
            Some(ConnectionStatus::Disabled) => "disabled",
            Some(ConnectionStatus::Error) => "error",
            None => "running",
        };
        let _ = writeln!(out, "  Host:   running ({status})");
        if !output.connected_relays.is_empty() {
            let _ = writeln!(out, "  Active: {}", output.connected_relays.join(", "));
        }
        if let Some(error) = &output.error {
            let _ = writeln!(out, "  Error:  {error}");
        }
        if let Some(overrides) = output.cli_overrides
            && overrides.relays
        {
            let _ = writeln!(
                out,
                "  Note:   running Host uses --relay CLI flags; restart without --relay to apply saved relays"
            );
        }
        if let Some(sas) = &output.sas {
            let _ = writeln!(
                out,
                "  Pairing verification code: {} (peer {})",
                sas.sas, sas.peer_id
            );
        }
    } else {
        let _ = writeln!(
            out,
            "  Host:   stopped (saved settings take effect on next Host start)"
        );
    }
    if !output.config.enabled {
        let _ = writeln!(
            out,
            "Configure one with: maka host relay set <RELAY_URL>{root_flag}"
        );
    }
    out
}

fn format_set_human(output: &RelayMutationOutput, explicit_root: Option<&Path>) -> String {
    let mut out = String::new();
    let root_flag = root_flag_suffix(explicit_root);
    let urls: Vec<&str> = output
        .config
        .relays
        .iter()
        .map(|relay| relay.endpoint.url.as_str())
        .collect();
    let mode = if output.config.relay_only {
        " (relay-only)"
    } else {
        ""
    };
    let _ = writeln!(out, "Saved Public Relay{mode}: {}", urls.join(", "));
    if output.host_running {
        if output.applied_live {
            let _ = writeln!(out, "Applied to running Host.");
            let _ = writeln!(
                out,
                "Next: wait for 'maka host relay show{root_flag}' to report connected, then run 'maka host access invite{root_flag}'"
            );
        } else if output.cli_overrides.is_some_and(|o| o.relays) {
            let _ = writeln!(
                out,
                "Saved to disk, but the running Host was started with --relay CLI flags."
            );
            let _ = writeln!(
                out,
                "Restart the Host without --relay flags for saved relays to take effect."
            );
        } else {
            let _ = writeln!(
                out,
                "Saved to disk, but the running Host is not actively syncing remote transport (for example, invalid Maka Server membership)."
            );
            let _ = writeln!(
                out,
                "Run 'maka host leave{root_flag}' or restart the Host for saved relays to take effect."
            );
        }
    } else {
        let _ = writeln!(
            out,
            "Saved to disk; will activate the next time the Host starts (e.g. maka host setup --mode supervised{root_flag})."
        );
    }
    out
}

fn format_clear_human(output: &RelayMutationOutput, explicit_root: Option<&Path>) -> String {
    let mut out = String::new();
    let root_flag = root_flag_suffix(explicit_root);
    let _ = writeln!(out, "Cleared persistent Public Relay configuration.");
    if output.host_running {
        if output.applied_live {
            let _ = writeln!(out, "Applied to running Host.");
        } else if output.cli_overrides.is_some_and(|o| o.relays) {
            let _ = writeln!(
                out,
                "Cleared on disk; restart the Host without --relay CLI flags to stop CLI-configured relays."
            );
        } else {
            let _ = writeln!(
                out,
                "Cleared on disk, but the running Host is not actively syncing remote transport; run 'maka host leave{root_flag}' or restart the Host."
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_config::remote_access::RemoteRelayConfig;

    #[test]
    fn human_show_formats_relays_and_active_sas() {
        let rendered = format_show_human(
            &RelayShowOutput {
                config: RemoteAccessConfig {
                    enabled: true,
                    relay_only: true,
                    relays: vec![RemoteRelayConfig {
                        endpoint: RelayEndpoint {
                            url: "https://relay.example.com".into(),
                            quic_port: Some(7842),
                            cert_sha256: Some("a".repeat(64)),
                        },
                        ca_der_path: None,
                        has_auth_token: true,
                    }],
                },
                host_running: true,
                status: Some(ConnectionStatus::Connected),
                connected_relays: vec!["https://relay.example.com".into()],
                error: None,
                cli_overrides: None,
                sas: Some(SasNotice {
                    peer_id: "peer-123".into(),
                    sas: "482-910".into(),
                    at: 1,
                }),
            },
            None,
        );
        assert!(rendered.contains("enabled (relay-only)"));
        assert!(rendered.contains("https://relay.example.com (quic:7842)"));
        assert!(rendered.contains("[bearer]"));
        assert!(rendered.contains("482-910"));
    }

    #[test]
    fn human_set_mentions_cli_override_and_preserves_explicit_root() {
        let rendered = format_set_human(
            &RelayMutationOutput {
                config: RemoteAccessConfig {
                    enabled: true,
                    relay_only: false,
                    relays: vec![RemoteRelayConfig {
                        endpoint: RelayEndpoint {
                            url: "https://relay.example.com".into(),
                            quic_port: None,
                            cert_sha256: None,
                        },
                        ca_der_path: None,
                        has_auth_token: false,
                    }],
                },
                host_running: true,
                applied_live: false,
                cli_overrides: Some(CliOverrides {
                    relays: true,
                    relay_only: false,
                }),
            },
            Some(Path::new("/tmp/my root")),
        );
        assert!(rendered.contains("--relay CLI flags"));

        let inactive_sync = format_set_human(
            &RelayMutationOutput {
                config: RemoteAccessConfig {
                    enabled: true,
                    relay_only: false,
                    relays: vec![RemoteRelayConfig {
                        endpoint: RelayEndpoint {
                            url: "https://relay.example.com".into(),
                            quic_port: None,
                            cert_sha256: None,
                        },
                        ca_der_path: None,
                        has_auth_token: false,
                    }],
                },
                host_running: true,
                applied_live: false,
                cli_overrides: None,
            },
            Some(Path::new("/tmp/my root")),
        );
        assert!(inactive_sync.contains("not actively syncing"));
        assert!(inactive_sync.contains("maka host leave --root '/tmp/my root'"));

        let live = format_set_human(
            &RelayMutationOutput {
                config: RemoteAccessConfig {
                    enabled: true,
                    relay_only: false,
                    relays: vec![RemoteRelayConfig {
                        endpoint: RelayEndpoint {
                            url: "https://relay.example.com".into(),
                            quic_port: None,
                            cert_sha256: None,
                        },
                        ca_der_path: None,
                        has_auth_token: false,
                    }],
                },
                host_running: true,
                applied_live: true,
                cli_overrides: None,
            },
            Some(Path::new("/tmp/my root")),
        );
        assert!(live.contains("--root '/tmp/my root'"));
    }

    #[test]
    fn relay_new_rejects_invalid_ca_der_before_persisting() {
        let endpoint = RelayEndpoint {
            url: "https://relay.example.com".into(),
            quic_port: None,
            cert_sha256: None,
        };
        let err = Relay::new(&endpoint, Some(b"not-a-valid-der-cert".to_vec()), None)
            .err()
            .expect("invalid DER CA bytes must be rejected");
        assert!(
            err.to_string().contains("invalid relay CA certificate"),
            "{err}"
        );
    }
}
