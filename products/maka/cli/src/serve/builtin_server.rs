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

use crate::server::{Membership, embedded_web_assets, enroll_builtin_local};
use maka_event_log::root::RootOwner;
use maka_host_runtime::{
    HostError,
    application::host::remote_access::{
        BuiltinServerBindMode, BuiltinServerConfig, BuiltinServerState, BuiltinServerStatus,
        ServerTrust,
    },
};
use maka_remote_pairing::DeviceIdentity;
use maka_remote_transport::{
    maka_server::{MakaServer, MakaServerConfig, WebGatewayLimits},
    server::{RelayTls, StagedTlsCommit},
};
use std::{
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const CONFIG_FILE: &str = "maka-server-builtin.json";
const STATE_SUBDIR: &str = "maka-server";
const ADMIN_TOKEN_FILE: &str = "builtin-admin.token";

pub(super) struct BuiltinRunning {
    server_cancel: CancellationToken,
    server_task: JoinHandle<Result<(), HostError>>,
    sync: Option<super::Running>,
}

impl BuiltinRunning {
    pub(super) async fn wait_server(
        &mut self,
    ) -> Result<Result<(), HostError>, tokio::task::JoinError> {
        (&mut self.server_task).await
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

pub(super) async fn load_config(root: &Path) -> Result<BuiltinServerConfig, HostError> {
    let path = root.join(CONFIG_FILE);
    match tokio::fs::read(&path).await {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BuiltinServerConfig::default()),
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

pub(super) fn validate_config(config: &mut BuiltinServerConfig) -> Result<(), String> {
    if config.api_port == 0 || config.relay_port == 0 {
        return Err("API and relay ports must be between 1 and 65535".into());
    }
    if config.api_port == config.relay_port {
        return Err("API and relay ports must be different".into());
    }
    if let Some(host) = config.advertise_host.as_mut() {
        let trimmed = host.trim();
        if trimmed.is_empty() {
            config.advertise_host = None;
        } else if trimmed.contains("://")
            || trimmed.contains('/')
            || trimmed.chars().any(char::is_whitespace)
        {
            return Err(
                "Advertise host must be a bare hostname or IP address without a scheme or port"
                    .into(),
            );
        } else {
            *host = trimmed.to_owned();
        }
    }
    Ok(())
}

pub(super) struct StartedBuiltin {
    pub(super) status: BuiltinServerStatus,
    pub(super) membership: Membership,
    pub(super) server_cancel: CancellationToken,
    pub(super) server_task: JoinHandle<Result<(), HostError>>,
    pub(super) staged_tls: Option<StagedTlsCommit>,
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
) -> Result<StartedBuiltin, HostError> {
    let state_dir = owner.canonical_path().join(STATE_SUBDIR);
    let admin_token = load_or_create_admin_token(&state_dir).await?;

    let (
        relay_http,
        relay_https,
        api_http,
        api_https,
        credentials,
        staged_tls,
        publish_pin,
        advertise_host,
        allow_insecure_http,
    ) = match config.bind_mode {
        BuiltinServerBindMode::LocalOnly => (
            Some(SocketAddr::from((Ipv4Addr::LOCALHOST, config.relay_port))),
            None,
            Some(SocketAddr::from((Ipv4Addr::LOCALHOST, config.api_port))),
            None,
            None,
            None,
            false,
            None,
            false,
        ),
        BuiltinServerBindMode::Network => {
            let advertise = config.advertise_host.clone().or_else(detect_lan_ipv4);
            if config.allow_insecure_http {
                (
                    Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.relay_port))),
                    None,
                    Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.api_port))),
                    None,
                    None,
                    None,
                    false,
                    advertise,
                    true,
                )
            } else {
                let mut sans = vec!["127.0.0.1".to_owned(), "localhost".to_owned()];
                if let Some(host) = &advertise
                    && !sans.iter().any(|existing| existing == host)
                {
                    sans.push(host.clone());
                }
                let (tls, staged) =
                    RelayTls::stage_self_signed_or_rotate(state_dir.clone(), sans).await?;
                (
                    None,
                    Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.relay_port))),
                    None,
                    Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, config.api_port))),
                    Some(tls),
                    staged,
                    true,
                    advertise,
                    false,
                )
            }
        }
    };

    let (server, ready) = MakaServer::bind(MakaServerConfig {
        state_dir,
        relay_http,
        relay_https,
        quic: None,
        api_http,
        api_https,
        advertise_host,
        credentials,
        publish_pin,
        relay_auth_token: None,
        admin_token: Some(admin_token.clone()),
        notify_webhook: None,
        limits: Default::default(),
        web_origins: Vec::new(),
        web_limits: WebGatewayLimits::default(),
        web_ui: Some(embedded_web_assets()),
        allow_insecure_http,
    })
    .await?;

    let trust = if publish_pin && ready.api_https_addr.is_some() {
        let mut pin = [0u8; 32];
        hex::decode_to_slice(
            ready
                .cert_sha256
                .as_deref()
                .ok_or("missing self-signed TLS fingerprint")?,
            &mut pin,
        )?;
        ServerTrust::LeafSha256(pin)
    } else {
        ServerTrust::System
    };

    // Connect the local Host over loopback to its own built-in server so sync works even if LAN IP changes.
    let local_api_url = if let Some(addr) = ready.api_https_addr {
        format!("https://127.0.0.1:{}", addr.port())
    } else if let Some(addr) = ready.api_http_addr {
        format!("http://127.0.0.1:{}", addr.port())
    } else {
        ready.server_url.clone()
    };

    let membership = match enroll_builtin_local(
        owner,
        identity,
        &server,
        &local_api_url,
        trust,
        allow_insecure_http,
    )
    .await
    {
        Ok(membership) => membership,
        Err(error) => {
            let _ = server.shutdown().await;
            return Err(error);
        }
    };

    let status = BuiltinServerStatus {
        config,
        state: BuiltinServerState::Running,
        web_url: ready.web_url.clone(),
        server_url: Some(ready.server_url.clone()),
        cert_sha256: ready.cert_sha256.clone(),
        admin_token: Some(admin_token),
        error: None,
        blocked_reason: None,
    };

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
        server_cancel,
        server_task,
        staged_tls,
    })
}

pub(super) fn into_running(
    server_cancel: CancellationToken,
    server_task: JoinHandle<Result<(), HostError>>,
    sync: Option<super::Running>,
) -> BuiltinRunning {
    BuiltinRunning {
        server_cancel,
        server_task,
        sync,
    }
}

async fn load_or_create_admin_token(state_dir: &Path) -> Result<String, HostError> {
    let dir: PathBuf = state_dir.to_owned();
    tokio::task::spawn_blocking(move || -> Result<String, HostError> {
        let dir = maka_event_log::root::prepare_directory(&dir)?;
        let path = dir.join(ADMIN_TOKEN_FILE);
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
                    return Ok(trimmed.to_owned());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let token = format!(
            "maka_adm_{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        write_private_atomic(&dir, ADMIN_TOKEN_FILE, token.as_bytes())?;
        Ok(token)
    })
    .await?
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

/// Best-effort local LAN IPv4 discovery (UDP route lookup, sends zero packets).
fn detect_lan_ipv4() -> Option<String> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(1, 1, 1, 1), 80)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}
