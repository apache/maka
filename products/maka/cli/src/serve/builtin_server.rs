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

use crate::server::{
    BuiltinLocalEnrollment, Membership, embedded_web_assets, enroll_builtin_local,
};
use maka_event_log::root::RootOwner;
use maka_host_runtime::{
    HostError,
    application::host::remote_access::{
        BuiltinServerAddress, BuiltinServerAddressKind, BuiltinServerBindMode, BuiltinServerConfig,
        BuiltinServerInvite, BuiltinServerInviteRequest, BuiltinServerInviteRole,
        BuiltinServerState, BuiltinServerStatus, ServerTrust,
    },
};
use maka_remote_pairing::DeviceIdentity;
use maka_remote_transport::{
    maka_server::{
        InviteRequest, InviteRole, MakaServer, MakaServerConfig, MakaServerInviter, ServerUpdates,
        WebGatewayLimits,
    },
    network::{
        DetectedHostAddress, ServerAddressKind, classify_ip, detect_reachable_addresses,
        validate_advertised_host,
    },
    server::{RelayTls, StagedTlsCommit},
};
use std::{
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const CONFIG_FILE: &str = "maka-server-builtin.json";
const DEFAULT_BUILTIN_QUIC_PORT: u16 = crate::relay::DEFAULT_QUIC_PORT;
pub(super) const STATE_SUBDIR: &str = "maka-server";
const ADMIN_TOKEN_FILE: &str = "builtin-admin.token";

pub(super) struct BuiltinServerHandle {
    server_cancel: CancellationToken,
    server_task: JoinHandle<Result<(), HostError>>,
    inviter: MakaServerInviter,
    instance_id: String,
    local_api_url: Option<String>,
    local_web_url: Option<String>,
    allow_insecure_http: bool,
}

impl BuiltinServerHandle {
    pub(super) fn into_running(self, sync: Option<super::Running>) -> BuiltinRunning {
        BuiltinRunning {
            server_cancel: self.server_cancel,
            server_task: self.server_task,
            inviter: self.inviter,
            instance_id: self.instance_id,
            local_api_url: self.local_api_url,
            local_web_url: self.local_web_url,
            allow_insecure_http: self.allow_insecure_http,
            sync,
        }
    }

    pub(super) async fn stop(self) -> Result<(), HostError> {
        self.into_running(None).stop().await
    }
}

pub(super) struct BuiltinRunning {
    server_cancel: CancellationToken,
    server_task: JoinHandle<Result<(), HostError>>,
    inviter: MakaServerInviter,
    instance_id: String,
    local_api_url: Option<String>,
    local_web_url: Option<String>,
    allow_insecure_http: bool,
    sync: Option<super::Running>,
}

impl BuiltinRunning {
    pub(super) async fn wait_server(
        &mut self,
    ) -> Result<Result<(), HostError>, tokio::task::JoinError> {
        (&mut self.server_task).await
    }

    pub(super) async fn create_invite(
        &self,
        request: BuiltinServerInviteRequest,
    ) -> Result<BuiltinServerInvite, HostError> {
        if let Some(expected) = request.expected_instance_id.as_deref()
            && expected != self.instance_id
        {
            return Err(
                "built-in Maka Server instance changed before the invitation was minted".into(),
            );
        }
        let role = match request.role {
            BuiltinServerInviteRole::Host => InviteRole::Host,
            BuiltinServerInviteRole::Device => InviteRole::Device,
            BuiltinServerInviteRole::Any => InviteRole::Any,
        };
        let invite = self
            .inviter
            .create_invite(InviteRequest {
                role,
                label: request.label,
                ttl_secs: request.ttl_secs,
                max_uses: request.max_uses,
                control: request.control,
            })
            .await?;
        let mut link = reqwest::Url::parse("maka://server/v1")?;
        {
            let mut pairs = link.query_pairs_mut();
            pairs.append_pair("url", &invite.server_url);
            for alt in &invite.server_urls {
                if alt != &invite.server_url {
                    pairs.append_pair("alt", alt);
                }
            }
            pairs.append_pair("invite", &invite.token);
            if let Some(pin) = invite.cert_sha256.as_deref() {
                pairs.append_pair("pin", pin);
            }
            pairs.append_pair(
                "role",
                match request.role {
                    BuiltinServerInviteRole::Host => "host",
                    BuiltinServerInviteRole::Device => "device",
                    BuiltinServerInviteRole::Any => "any",
                },
            );
        }
        if let Some(profile) = &invite.profile {
            profile.append_to(&mut link)?;
        }
        let cli_command = match request.role {
            BuiltinServerInviteRole::Host | BuiltinServerInviteRole::Any
                if invite.profile.is_some() =>
            {
                let mut cmd = format!(
                    "maka host join --invite-link {}",
                    shell_quote(link.as_str())
                );
                if self.allow_insecure_http && invite.server_url.starts_with("http://") {
                    cmd.push_str(" --allow-insecure-http");
                }
                Some(cmd)
            }
            BuiltinServerInviteRole::Host | BuiltinServerInviteRole::Any => {
                let mut parts = vec![
                    "maka host join".to_owned(),
                    shell_quote(&invite.server_url),
                    "--token".to_owned(),
                    shell_quote(&invite.token),
                ];
                if let Some(pin) = invite.cert_sha256.as_deref() {
                    parts.push("--cert-sha256".to_owned());
                    parts.push(shell_quote(pin));
                }
                if self.allow_insecure_http && invite.server_url.starts_with("http://") {
                    parts.push("--allow-insecure-http".to_owned());
                }
                Some(parts.join(" "))
            }
            BuiltinServerInviteRole::Device => None,
        };
        Ok(BuiltinServerInvite {
            instance_id: self.instance_id.clone(),
            server_url: invite.server_url,
            server_urls: invite.server_urls,
            local_api_url: self.local_api_url.clone(),
            local_web_url: self.local_web_url.clone(),
            allow_insecure_http: self.allow_insecure_http,
            token: invite.token,
            cert_sha256: invite.cert_sha256,
            role: request.role,
            control: request.control,
            expires_at_ms: invite.expires_at_ms,
            max_uses: invite.max_uses,
            invite_uri: link.into(),
            cli_command,
        })
    }

    pub(super) async fn stop_sync_only(self) {
        if let Some(sync) = self.sync {
            let _ = sync.stop().await;
        }
    }

    pub(super) async fn stop(self) -> Result<(), HostError> {
        if let Some(sync) = self.sync {
            let _ = sync.stop().await;
        }
        self.server_cancel.cancel();
        match self.server_task.await {
            Ok(result) => result,
            Err(error) if error.is_cancelled() => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn shell_quote(value: &str) -> String {
    if value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
    {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

pub(super) async fn load_config(root: &Path) -> Result<BuiltinServerConfig, HostError> {
    let path = root.join(CONFIG_FILE);
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mut config: BuiltinServerConfig = serde_json::from_slice(&bytes)?;
            // Upgrade forward: clear any legacy saved wildcard advertise_host (0.0.0.0 / ::)
            // so existing installs auto-heal onto detected reachable addresses instead of failing.
            if let Some(host) = config.advertise_host.as_deref()
                && host
                    .trim()
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_unspecified())
            {
                log::warn!(
                    "Clearing unroutable wildcard advertise_host '{host}' from saved built-in server config"
                );
                config.advertise_host = None;
            }
            Ok(config)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BuiltinServerConfig {
            quic_port: Some(DEFAULT_BUILTIN_QUIC_PORT),
            ..BuiltinServerConfig::default()
        }),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn save_config(
    owner: Arc<RootOwner>,
    config: &BuiltinServerConfig,
) -> Result<(), HostError> {
    save_config_with_dir_sync(owner, config, sync_directory).await
}

pub(super) async fn save_config_with_dir_sync<F>(
    owner: Arc<RootOwner>,
    config: &BuiltinServerConfig,
    dir_sync: F,
) -> Result<(), HostError>
where
    F: FnOnce(&Path) -> io::Result<()> + Send + 'static,
{
    let data = serde_json::to_vec_pretty(config)?;
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        owner.validate_current()?;
        write_private_atomic_with_dir_sync(owner.canonical_path(), CONFIG_FILE, &data, dir_sync)
    })
    .await??;
    Ok(())
}

fn clean_opt(slot: &mut Option<String>) {
    if let Some(value) = slot.as_mut() {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            *slot = None;
        } else {
            *value = trimmed.to_owned();
        }
    }
}

fn effective_bind_ip(config: &BuiltinServerConfig) -> Result<IpAddr, String> {
    match config.bind_mode {
        BuiltinServerBindMode::LocalOnly => Ok(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        BuiltinServerBindMode::Network => Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        BuiltinServerBindMode::Custom => {
            let raw = config
                .bind_ip
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Custom bind mode requires a valid IP address".to_owned())?;
            raw.parse::<IpAddr>()
                .map_err(|_| format!("Invalid bind IP address: {raw}"))
        }
    }
}

fn uses_https(config: &BuiltinServerConfig, bind_ip: IpAddr) -> bool {
    if config.bind_mode == BuiltinServerBindMode::LocalOnly {
        return false;
    }
    let has_custom_tls = config.tls_cert_path.is_some() || config.tls_key_path.is_some();
    if bind_ip.is_loopback() {
        has_custom_tls && !config.allow_insecure_http
    } else {
        !config.allow_insecure_http
    }
}

pub(super) fn uses_https_for_config(config: &BuiltinServerConfig) -> bool {
    effective_bind_ip(config).is_ok_and(|bind_ip| uses_https(config, bind_ip))
}

pub(super) fn validate_config(config: &mut BuiltinServerConfig) -> Result<(), String> {
    if config.api_port == 0 || config.relay_port == 0 {
        return Err("API and relay ports must be between 1 and 65535".into());
    }
    if config.api_port == config.relay_port {
        return Err("API and relay ports must be different".into());
    }
    clean_opt(&mut config.bind_ip);
    if config.bind_mode != BuiltinServerBindMode::Custom {
        config.bind_ip = None;
    }
    let bind_ip = effective_bind_ip(config)?;

    clean_opt(&mut config.advertise_host);
    if let Some(host) = config.advertise_host.as_deref() {
        let validated = validate_advertised_host(host)?;
        config.advertise_host = Some(validated);
    }
    let mut clean_extra_hosts = Vec::with_capacity(config.extra_hosts.len());
    for raw in &config.extra_hosts {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let validated = validate_advertised_host(trimmed)?;
        if !clean_extra_hosts
            .iter()
            .any(|existing| existing == &validated)
        {
            clean_extra_hosts.push(validated);
        }
    }
    config.extra_hosts = clean_extra_hosts;

    clean_opt(&mut config.tls_cert_path);
    clean_opt(&mut config.tls_key_path);
    if config.bind_mode == BuiltinServerBindMode::LocalOnly {
        if config.tls_cert_path.is_some() || config.tls_key_path.is_some() {
            return Err("Custom TLS certificates require Network or Custom bind mode".into());
        }
        config.allow_insecure_http = false;
    }
    if config.tls_cert_path.is_some() != config.tls_key_path.is_some() {
        return Err("Custom TLS requires both a certificate path and a private key path".into());
    }
    if let Some(path) = &config.tls_cert_path
        && !Path::new(path).is_absolute()
    {
        return Err("TLS certificate path must be an absolute file path".into());
    }
    if let Some(path) = &config.tls_key_path
        && !Path::new(path).is_absolute()
    {
        return Err("TLS private key path must be an absolute file path".into());
    }
    if config.allow_insecure_http && config.tls_cert_path.is_some() {
        return Err("Plain HTTP cannot be combined with a custom TLS certificate".into());
    }

    let mut clean_sans = Vec::with_capacity(config.tls_sans.len());
    for raw in &config.tls_sans {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains("://")
            || trimmed.contains('/')
            || trimmed.chars().any(char::is_whitespace)
        {
            return Err(format!(
                "Invalid TLS SAN entry '{trimmed}': use a bare hostname or IP address"
            ));
        }
        if !clean_sans.iter().any(|existing| existing == trimmed) {
            clean_sans.push(trimmed.to_owned());
        }
    }
    config.tls_sans = clean_sans;

    let mut clean_origins = Vec::with_capacity(config.web_origins.len());
    for raw in &config.web_origins {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|_| format!("Invalid web origin URL: {trimmed}"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(format!(
                "Web origin must be an http:// or https:// origin: {trimmed}"
            ));
        }
        let origin = parsed.origin().ascii_serialization();
        if origin != trimmed {
            return Err(format!(
                "Web origin must not include a path, query, fragment, or userinfo: {trimmed}"
            ));
        }
        if !clean_origins.iter().any(|existing| existing == &origin) {
            clean_origins.push(origin);
        }
    }
    config.web_origins = clean_origins;

    clean_opt(&mut config.relay_auth_token);
    config.relay_auth_token_clear = false;
    clean_opt(&mut config.notify_webhook);
    if let Some(webhook) = &config.notify_webhook {
        let parsed = reqwest::Url::parse(webhook).map_err(|_| {
            "Notification webhook must be a valid http:// or https:// URL".to_owned()
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err("Notification webhook must use http:// or https://".into());
        }
    }
    clean_opt(&mut config.state_dir);
    if let Some(dir) = &config.state_dir
        && !Path::new(dir).is_absolute()
    {
        return Err("Custom state directory must be an absolute path".into());
    }

    let https = uses_https(config, bind_ip);
    if https {
        let explicit_primary = config
            .advertise_host
            .as_deref()
            .or_else(|| config.extra_hosts.first().map(String::as_str));
        let explicit_primary_is_ipv6 = explicit_primary.is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_ipv6())
        });
        let has_https_compatible_explicit = config
            .advertise_host
            .iter()
            .chain(config.extra_hosts.iter())
            .any(|host| {
                !host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_ipv6())
            });
        if explicit_primary_is_ipv6 || (bind_ip.is_ipv6() && !has_https_compatible_explicit) {
            return Err(
                "HTTPS built-in server on IPv6 requires a DNS advertise hostname (IPv6 literals are not supported in HTTPS relay endpoints)"
                    .into(),
            );
        }
    }
    if let Some(port) = config.quic_port {
        if port == 0 {
            return Err("QUIC UDP port must be between 1 and 65535".into());
        }
        if !https {
            return Err("QUIC address discovery requires HTTPS to be enabled".into());
        }
    }
    if let Some(token) = &config.relay_auth_token {
        if !https {
            return Err("Relay auth token requires HTTPS to be enabled".into());
        }
        if !maka_remote_pairing::valid_relay_bearer(token) {
            return Err(
                "Relay auth token must use valid bearer token characters without whitespace or control characters"
                    .into(),
            );
        }
    }

    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

pub(super) fn is_own_relay_url(
    config: &BuiltinServerConfig,
    host_entries: &[(String, BuiltinServerAddressKind)],
    url: &str,
) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if parsed.port_or_known_default() != Some(config.relay_port) {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.trim_matches(['[', ']'])) else {
        return false;
    };
    if is_loopback_host(host) {
        return true;
    }
    let matches_opt = |value: Option<&str>| {
        value
            .map(|item| item.trim().trim_matches(['[', ']']))
            .is_some_and(|item| item.eq_ignore_ascii_case(host))
    };
    matches_opt(config.bind_ip.as_deref())
        || matches_opt(config.advertise_host.as_deref())
        || config.extra_hosts.iter().any(|item| {
            item.trim()
                .trim_matches(['[', ']'])
                .eq_ignore_ascii_case(host)
        })
        || host_entries
            .iter()
            .any(|(entry, _)| entry.trim_matches(['[', ']']).eq_ignore_ascii_case(host))
}

pub(super) fn is_own_relay_with_addresses(
    config: &BuiltinServerConfig,
    addresses: &[BuiltinServerAddress],
    detected: &[String],
    url: &str,
) -> bool {
    let mut entries: Vec<(String, BuiltinServerAddressKind)> = addresses
        .iter()
        .map(|addr| (addr.host.clone(), addr.kind))
        .collect();
    entries.extend(
        detected
            .iter()
            .map(|host| (host.clone(), BuiltinServerAddressKind::Lan)),
    );
    is_own_relay_url(config, &entries, url)
}

pub(super) async fn detected_network_addresses(config: &BuiltinServerConfig) -> Vec<String> {
    if effective_bind_ip(config).is_ok_and(|ip| ip.is_unspecified()) {
        tokio::task::spawn_blocking(detect_reachable_addresses)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|addr| addr.host)
            .collect()
    } else {
        Vec::new()
    }
}

pub(super) struct StartedBuiltin {
    pub(super) status: BuiltinServerStatus,
    pub(super) membership: Membership,
    pub(super) handle: BuiltinServerHandle,
    pub(super) staged_tls: Option<StagedTlsCommit>,
    pub(super) canonical_state_dir: PathBuf,
}

/// Starts the built-in Maka Server in-process and enrolls the local Host so
/// this computer immediately appears online in its own Web UI and iOS app.
/// Any newly generated/rotated TLS certificate is staged in memory until the
/// caller commits it after binding and persisting configuration succeed.
pub(super) async fn start(
    owner: &Arc<RootOwner>,
    identity: &DeviceIdentity,
    config: BuiltinServerConfig,
    stop: &CancellationToken,
    relays: &[maka_remote_transport::Relay],
) -> Result<StartedBuiltin, HostError> {
    let (raw_state_dir, is_custom_state_dir) = match config.state_dir.as_deref() {
        Some(custom) => (PathBuf::from(custom), true),
        None => (owner.canonical_path().join(STATE_SUBDIR), false),
    };
    let (state_dir, admin_token) =
        prepare_state_dir_and_admin_token(&raw_state_dir, is_custom_state_dir).await?;
    let bind_ip = effective_bind_ip(&config).map_err(HostError::from)?;
    let https = uses_https(&config, bind_ip);
    let detected = if bind_ip.is_unspecified() {
        tokio::task::spawn_blocking(detect_reachable_addresses)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let local_only = config.bind_mode == BuiltinServerBindMode::LocalOnly;
    let mut host_entries = resolve_host_entries(&config, bind_ip, https, &detected);

    let (
        relay_http,
        relay_https,
        quic,
        api_http,
        api_https,
        credentials,
        staged_tls,
        publish_pin,
        allow_insecure_http,
        active_cert_sans,
    ) = if https {
        let (tls, active_sans, staged, publish_pin) = match (
            &config.tls_cert_path,
            &config.tls_key_path,
        ) {
            (Some(cert_path), Some(key_path)) => {
                let cert_path = PathBuf::from(cert_path);
                let key_path = PathBuf::from(key_path);
                let tls = tokio::task::spawn_blocking(move || -> Result<RelayTls, HostError> {
                    let cert = std::fs::read(&cert_path)?;
                    let key = std::fs::read(&key_path)?;
                    RelayTls::from_pem(&cert, &key)
                })
                .await??;
                tls.verify_leaf_currently_valid()?;
                let covered: Vec<String> = host_entries
                    .iter()
                    .filter(|(host, _)| tls.leaf_covers_host(host))
                    .map(|(host, _)| host.clone())
                    .collect();
                if !local_only && covered.is_empty() {
                    return Err(
                            "Custom TLS certificate SANs do not cover any configured or detected server address"
                                .into(),
                        );
                }
                (tls, Some(covered), None, false)
            }
            _ => {
                let mut required_sans = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
                let push_unique = |list: &mut Vec<String>, value: &str| {
                    if !list.iter().any(|existing| existing == value) {
                        list.push(value.to_owned());
                    }
                };
                if bind_ip.is_ipv6() {
                    push_unique(&mut required_sans, "::1");
                }
                if !bind_ip.is_unspecified() && !bind_ip.is_ipv6() {
                    push_unique(&mut required_sans, &bind_ip.to_string());
                }
                if let Some(host) = config.advertise_host.as_deref() {
                    push_unique(&mut required_sans, host);
                }
                for extra in &config.extra_hosts {
                    push_unique(&mut required_sans, extra);
                }
                for extra in &config.tls_sans {
                    push_unique(&mut required_sans, extra);
                }
                let mut desired_sans = required_sans.clone();
                for (host, _) in &host_entries {
                    push_unique(&mut desired_sans, host);
                }
                // Ensure an existing cert still covers at least one currently reachable host;
                // if DHCP changed the only LAN IP so none are covered, stage a rotation instead
                // of advertising a primary HTTPS URL that fails hostname verification.
                let any_of_sans: Vec<String> =
                    host_entries.iter().map(|(h, _)| h.clone()).collect();
                let (tls, active_sans, staged) = RelayTls::stage_self_signed_covering(
                    state_dir.clone(),
                    required_sans,
                    any_of_sans,
                    desired_sans,
                )
                .await?;
                (tls, Some(active_sans), staged, true)
            }
        };
        (
            // Mount a loopback-only HTTP relay listener alongside external HTTPS on the same
            // RelayServer instance so the local Desktop and local Host never hairpin through
            // external VPN/NAT interfaces or fail custom-PEM SAN checks.
            Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            Some(SocketAddr::from((bind_ip, config.relay_port))),
            config
                .quic_port
                .map(|port| SocketAddr::from((bind_ip, port))),
            // Also bind an ephemeral loopback-only HTTP listener (:0 isolates each instance
            // into a fresh browser origin) so local Desktop Web UI clicks and local FleetClient
            // attachment work with zero browser cert warnings while external URLs, invitations,
            // and relays stay HTTPS.
            Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            Some(SocketAddr::from((bind_ip, config.api_port))),
            Some(tls),
            staged,
            publish_pin,
            false,
            active_sans,
        )
    } else {
        let insecure = !local_only && config.allow_insecure_http;
        (
            Some(SocketAddr::from((bind_ip, config.relay_port))),
            None,
            None,
            Some(SocketAddr::from((bind_ip, config.api_port))),
            None,
            None,
            None,
            false,
            insecure,
            None,
        )
    };
    if let Some(active_sans) = active_cert_sans.as_deref() {
        host_entries.retain(|(host, _)| active_sans.iter().any(|san| san == host));
    }
    let advertise_host = if local_only {
        config.advertise_host.clone()
    } else {
        host_entries.first().map(|(h, _)| h.clone())
    };
    let extra_advertise_hosts: Vec<String> = if local_only {
        Vec::new()
    } else {
        host_entries
            .iter()
            .skip(1)
            .map(|(h, _)| h.clone())
            .collect()
    };

    let notify_webhook = config
        .notify_webhook
        .as_deref()
        .map(reqwest::Url::parse)
        .transpose()?;

    let config_sync_key = format!("builtin:{}", state_dir.display());
    let options = MakaServerConfig {
        state_dir: state_dir.clone(),
        relay_http,
        relay_https,
        quic,
        api_http,
        api_https,
        advertise_host: advertise_host.clone(),
        extra_advertise_hosts,
        credentials,
        publish_pin,
        relay_auth_token: config.relay_auth_token.clone(),
        admin_token: Some(admin_token.clone()),
        notify_webhook,
        limits: Default::default(),
        web_origins: config.web_origins.clone(),
        web_limits: WebGatewayLimits::default(),
        version: maka_updater::BuildInfo::current().version,
        updates: ServerUpdates::Builtin,
        web_ui: config.web_enabled.then(embedded_web_assets),
        allow_insecure_http,
    };
    let mut own_host_entries = host_entries.clone();
    own_host_entries.extend(
        detected
            .iter()
            .map(|addr| (addr.host.clone(), BuiltinServerAddressKind::Lan)),
    );
    let public_relays: Vec<maka_remote_transport::Relay> = relays
        .iter()
        .filter(|relay| {
            if is_own_relay_url(&config, &own_host_entries, relay.url()) {
                log::warn!(
                    "ignoring public relay {} because it points to the built-in Maka Server's own relay",
                    relay.url()
                );
                false
            } else {
                true
            }
        })
        .cloned()
        .collect();
    let control_relays: Vec<maka_remote_transport::Relay> = public_relays
        .iter()
        .filter(|relay| relay.supports_control_grants())
        .cloned()
        .collect();
    let (server, ready) = MakaServer::bind_with_control_relays(options, &control_relays).await?;

    // Connect the local Host over the server's loopback HTTP API listener (always bound on
    // 127.0.0.1:0 in HTTPS mode, or the local bind address in HTTP mode) so local sync survives
    // LAN/VPN IP changes, custom PEM SANs, and userspace VPN hairpin blackholes, and receives
    // the server's loopback relay route on every heartbeat.
    let local_loopback_api_url = ready.api_http_addr.map(|addr| {
        let connect_ip = if addr.ip().is_unspecified() {
            if addr.ip().is_ipv6() {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            } else {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            }
        } else {
            addr.ip()
        };
        format!("http://{}/", SocketAddr::new(connect_ip, addr.port()))
    });
    let (local_api_url, local_override, trust) = if let Some(url) = local_loopback_api_url.clone() {
        (url, None, ServerTrust::System)
    } else {
        let trust = if ready.api_https_addr.is_some() {
            let mut pin = [0u8; 32];
            hex::decode_to_slice(
                ready
                    .cert_sha256
                    .as_deref()
                    .ok_or("missing HTTPS TLS fingerprint")?,
                &mut pin,
            )?;
            ServerTrust::LeafSha256(pin)
        } else {
            ServerTrust::System
        };
        (ready.server_url.clone(), None, trust)
    };

    let mut membership = match enroll_builtin_local(
        owner,
        identity,
        &server,
        BuiltinLocalEnrollment {
            server_url: local_api_url,
            local_override,
            config_sync_key,
            trust,
            allow_insecure_http,
            no_mirror: !config.mirror_enabled,
        },
    )
    .await
    {
        Ok(membership) => membership,
        Err(error) => {
            let _ = server.shutdown().await;
            return Err(error);
        }
    };
    membership.builtin_public_relays = public_relays;
    if let Some(http_addr) = ready.relay_http_addr
        && ready.relay_https_addr.is_some()
        && !ready.relay_urls.is_empty()
    {
        membership.builtin_local_relay_url = Some(format!("http://{http_addr}/"));
        membership.builtin_room_relays = ready.relay_urls.clone();
        membership.builtin_room_relays_authenticated = config.relay_auth_token.is_some();
    }

    // Verify the local Host can reach the bound loopback API before committing configuration.
    let probe_result = match membership.client_for_host(identity).await {
        Ok(client) => client.health().await.map(|_| ()),
        Err(error) => Err(error),
    };
    if let Err(error) = probe_result {
        let _ = server.shutdown().await;
        return Err(format!(
            "Built-in server started but local Host health check failed (check TLS certificate SANs and advertise host): {error}"
        )
        .into());
    }

    let local_web_url = config
        .web_enabled
        .then(|| local_loopback_api_url.clone())
        .flatten();
    let reachable_addresses: Vec<BuiltinServerAddress> = ready
        .server_urls
        .iter()
        .filter_map(|url| {
            let parsed = reqwest::Url::parse(url).ok()?;
            let host = parsed.host_str()?.trim_matches(['[', ']']).to_owned();
            let kind = host_entries
                .iter()
                .find(|(h, _)| h == &host)
                .map(|(_, kind)| *kind)
                .unwrap_or(BuiltinServerAddressKind::Lan);
            Some(BuiltinServerAddress {
                host,
                url: url.clone(),
                kind,
            })
        })
        .collect();
    let has_relay_auth_token = config.relay_auth_token.is_some();
    let instance_id = uuid::Uuid::new_v4().to_string();
    let mut config = config;
    if let Some(addr) = ready.api_https_addr.or(ready.api_http_addr) {
        config.api_port = addr.port();
    }
    if let Some(addr) = ready.relay_https_addr.or(ready.relay_http_addr) {
        config.relay_port = addr.port();
    }
    let status = BuiltinServerStatus {
        config,
        has_relay_auth_token,
        state: BuiltinServerState::Running,
        web_url: ready.web_url.clone(),
        local_web_url: local_web_url.clone(),
        local_api_url: local_loopback_api_url.clone(),
        server_url: Some(ready.server_url.clone()),
        reachable_addresses,
        cert_sha256: ready.cert_sha256.clone(),
        admin_token: Some(admin_token),
        error: None,
        blocked_reason: None,
        instance_id: Some(instance_id.clone()),
    };

    let inviter = server.inviter();
    let server_cancel = stop.child_token();
    let task_cancel = server_cancel.clone();
    let server_task = tokio::spawn(async move {
        let mut server = server;
        let run = tokio::select! {
            biased;
            () = task_cancel.cancelled() => Ok(()),
            result = server.join() => result,
        };
        let shutdown = server.shutdown().await;
        run.and(shutdown)
    });

    Ok(StartedBuiltin {
        status,
        membership,
        handle: BuiltinServerHandle {
            server_cancel,
            server_task,
            inviter,
            instance_id,
            local_api_url: local_loopback_api_url,
            local_web_url,
            allow_insecure_http,
        },
        staged_tls,
        canonical_state_dir: state_dir,
    })
}

async fn prepare_state_dir_and_admin_token(
    state_dir: &Path,
    is_custom: bool,
) -> Result<(PathBuf, String), HostError> {
    let dir: PathBuf = state_dir.to_owned();
    tokio::task::spawn_blocking(move || -> Result<(PathBuf, String), HostError> {
        if is_custom && !dir.is_absolute() {
            return Err("Custom state directory must be an absolute path".into());
        }
        let canonical = prepare_private_state_dir(&dir, is_custom)?;
        let path = canonical.join(ADMIN_TOKEN_FILE);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err("builtin-admin.token must be a regular file".into());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if meta.permissions().mode() & 0o077 != 0 {
                        return Err(
                            "builtin-admin.token contains a secret and must be owner-only (0600)"
                                .into(),
                        );
                    }
                }
                let raw = std::fs::read_to_string(&path)?;
                let trimmed = raw.trim();
                if trimmed.len() >= 32 {
                    return Ok((canonical, trimmed.to_owned()));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if canonical.join("server.sqlite").exists() {
                    return Err(
                        "Selected state directory already contains a standalone Maka Server database (server.sqlite) without a built-in server token; choose a separate directory to avoid overwriting its admin credentials"
                            .into(),
                    );
                }
            }
            Err(error) => return Err(error.into()),
        }
        let token = format!(
            "maka_adm_{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        write_private_atomic(&canonical, ADMIN_TOKEN_FILE, token.as_bytes())?;
        Ok((canonical, token))
    })
    .await?
}

fn prepare_private_state_dir(dir: &Path, is_custom: bool) -> Result<PathBuf, HostError> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(
                    "Built-in server state directory must be a regular directory (not a symlink)"
                        .into(),
                );
            }
            if is_custom {
                // Verify owner and owner-only permissions/DACL on both Unix and Windows without
                // modifying the ACL/mode of an existing user-chosen directory.
                maka_event_log::root::verify_existing_private_directory(dir).map_err(|error| {
                    format!(
                        "Existing custom state directory must be private to this account: {error}"
                    )
                })?;
            } else {
                // Default <root>/maka-server directory is owned by this Root; ensure private ACL/mode.
                maka_event_log::root::create_private_directory(dir)?;
            }
            Ok(dir.canonicalize()?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            maka_event_log::root::create_private_directory(dir)?;
            Ok(dir.canonicalize()?)
        }
        Err(error) => Err(error.into()),
    }
}

fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn write_private_atomic(dir: &Path, filename: &str, data: &[u8]) -> io::Result<()> {
    write_private_atomic_with_dir_sync(dir, filename, data, sync_directory)
}

fn write_private_atomic_with_dir_sync<F>(
    dir: &Path,
    filename: &str,
    data: &[u8],
    dir_sync: F,
) -> io::Result<()>
where
    F: FnOnce(&Path) -> io::Result<()>,
{
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(filename)).map_err(|err| err.error)?;
    dir_sync(dir)?;
    Ok(())
}

// Build unified ordered reachable hosts: explicit user hosts first (preserving configured
// primary), then derived NIC or custom bind addresses when permitted, deduplicated.
// Raw IPv6 literals are omitted in HTTPS mode while upstream iroh-relay rejects bracketed
// IPv6 ServerName values (DNS hostnames with IPv6 AAAA records work over the dual-stack
// listener, and plaintext HTTP mode supports raw IPv6 literals directly).
fn resolve_host_entries(
    config: &BuiltinServerConfig,
    bind_ip: IpAddr,
    https: bool,
    detected: &[DetectedHostAddress],
) -> Vec<(String, BuiltinServerAddressKind)> {
    let local_only = config.bind_mode == BuiltinServerBindMode::LocalOnly;
    let mut host_entries: Vec<(String, BuiltinServerAddressKind)> = Vec::new();
    let mut push_host = |raw: &str, default_kind: BuiltinServerAddressKind| {
        let Ok(host) = validate_advertised_host(raw) else {
            return;
        };
        if https && host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6()) {
            return;
        }
        if !host_entries.iter().any(|(existing, _)| existing == &host) {
            let kind = match host.parse::<IpAddr>() {
                Ok(ip) => match classify_ip(ip, None) {
                    ServerAddressKind::Lan => BuiltinServerAddressKind::Lan,
                    ServerAddressKind::Vpn => BuiltinServerAddressKind::Vpn,
                    ServerAddressKind::Public => BuiltinServerAddressKind::Public,
                    ServerAddressKind::Custom => BuiltinServerAddressKind::Custom,
                },
                Err(_) => default_kind,
            };
            host_entries.push((host, kind));
        }
    };
    if let Some(primary) = config.advertise_host.as_deref() {
        push_host(primary, BuiltinServerAddressKind::Custom);
    }
    let has_explicit_hosts = config.advertise_host.is_some() || !config.extra_hosts.is_empty();
    if !local_only {
        for extra in &config.extra_hosts {
            push_host(extra, BuiltinServerAddressKind::Custom);
        }
        // In plaintext HTTP mode, respect explicit user-configured hosts (e.g. encrypted VPN
        // routes) instead of auto-appending derived NIC or bind IPs that could win endpoint
        // races and carry Bearer tokens over plain LAN.
        let should_append_derived_hosts = https || !has_explicit_hosts;
        if bind_ip.is_unspecified() {
            if should_append_derived_hosts {
                for addr in detected {
                    if https && addr.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6()) {
                        continue;
                    }
                    let kind = match addr.kind {
                        ServerAddressKind::Lan => BuiltinServerAddressKind::Lan,
                        ServerAddressKind::Vpn => BuiltinServerAddressKind::Vpn,
                        ServerAddressKind::Public => BuiltinServerAddressKind::Public,
                        ServerAddressKind::Custom => BuiltinServerAddressKind::Custom,
                    };
                    if !host_entries
                        .iter()
                        .any(|(existing, _)| existing == &addr.host)
                    {
                        host_entries.push((addr.host.clone(), kind));
                    }
                }
            }
            if host_entries.is_empty() {
                host_entries.push((
                    Ipv4Addr::LOCALHOST.to_string(),
                    BuiltinServerAddressKind::Lan,
                ));
            }
        } else if should_append_derived_hosts && (!bind_ip.is_loopback() || !has_explicit_hosts) {
            push_host(&bind_ip.to_string(), BuiltinServerAddressKind::Lan);
        }
    }
    host_entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_custom_bind_does_not_append_lan_ip_when_explicit_hosts_exist() {
        let mut config = BuiltinServerConfig {
            bind_mode: BuiltinServerBindMode::Custom,
            bind_ip: Some("192.168.1.50".into()),
            allow_insecure_http: true,
            extra_hosts: vec!["vpn.maka.internal".into()],
            ..Default::default()
        };
        let bind_ip: IpAddr = "192.168.1.50".parse().unwrap();

        let entries = resolve_host_entries(&config, bind_ip, false, &[]);
        let hosts: Vec<&str> = entries.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(hosts, vec!["vpn.maka.internal"]);

        config.extra_hosts.clear();
        let default_entries = resolve_host_entries(&config, bind_ip, false, &[]);
        let default_hosts: Vec<&str> = default_entries.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(default_hosts, vec!["192.168.1.50"]);
    }

    #[test]
    fn custom_loopback_preserves_explicit_extra_hosts_without_appending_loopback() {
        let config = BuiltinServerConfig {
            bind_mode: BuiltinServerBindMode::Custom,
            bind_ip: Some("127.0.0.1".into()),
            extra_hosts: vec!["proxy.maka.example".into()],
            ..Default::default()
        };
        let bind_ip: IpAddr = "127.0.0.1".parse().unwrap();

        let entries = resolve_host_entries(&config, bind_ip, true, &[]);
        let hosts: Vec<&str> = entries.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(hosts, vec!["proxy.maka.example"]);
    }

    #[tokio::test]
    async fn load_config_defaults_quic_port_only_when_missing_on_disk() {
        let dir = tempfile::TempDir::new().unwrap();
        let fresh = load_config(dir.path()).await.unwrap();
        assert!(!fresh.enabled);
        assert_eq!(fresh.quic_port, Some(DEFAULT_BUILTIN_QUIC_PORT));

        let stopped_without_quic = BuiltinServerConfig {
            enabled: false,
            quic_port: None,
            ..Default::default()
        };
        std::fs::write(
            dir.path().join(CONFIG_FILE),
            serde_json::to_vec(&stopped_without_quic).unwrap(),
        )
        .unwrap();
        let reloaded = load_config(dir.path()).await.unwrap();
        assert!(!reloaded.enabled);
        assert_eq!(reloaded.quic_port, None);
    }
}
