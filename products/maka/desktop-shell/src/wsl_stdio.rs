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

//! Windows-side `WslProvider` implementation backed by `maka-wsl-bridge`
//! stdio yamux tunneling and `maka-updater::wsl` on-demand runtime provisioning.

use maka_app_client::{
    BoxFuture, WslConnectOptions, WslConnection, WslDistroEntry, WslProgress, WslProvider,
};
use maka_host_runtime::{
    application::host::{Channel, Client as HostClient, OpenChannel, default_host_name, discovery},
    ipc,
};
use maka_wsl_bridge::{HELPER, Ready};
use std::{
    fmt, io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Child,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

const STDERR_LIMIT: usize = 2048;

/// Strip valid Windows verbatim disk (`\\?\C:\...`) and verbatim UNC
/// (`\\?\UNC\server\share...`) prefixes so WSL's `/p` `WSLENV` path translator
/// (`UtilTranslatePathList`) can translate the path. Other NT device/volume
/// paths (`\\?\Volume{...}`, `\\?\GLOBALROOT\...`) are returned unchanged.
fn wsl_launcher_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            return PathBuf::from(rest);
        }
        if bytes
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"UNC\"))
        {
            let tail = &rest[4..];
            if let Some((server, share_rest)) = tail.split_once('\\')
                && !server.is_empty()
                && !share_rest.is_empty()
                && !share_rest.starts_with('\\')
            {
                return PathBuf::from(format!(r"\\{tail}"));
            }
        }
    }
    path.to_path_buf()
}

/// Appends `entry` (e.g. `MAKA_CUA_WINDOWS_EXECUTABLE/p`) to a Windows
/// `WSLENV` list so `wsl.exe` translates and forwards the path using the distro's
/// actual `automount.root` configuration.
fn append_wslenv_to(existing: &str, entry: &str) -> String {
    let var_name = entry.split('/').next().unwrap_or(entry);
    let mut parts: Vec<&str> = existing
        .split(':')
        .filter(|item| {
            !item.is_empty()
                && item
                    .split('/')
                    .next()
                    .is_none_or(|name| !name.eq_ignore_ascii_case(var_name))
        })
        .collect();
    parts.push(entry);
    parts.join(":")
}

fn append_wslenv(entry: &str) -> String {
    let existing = std::env::var("WSLENV").unwrap_or_default();
    append_wslenv_to(&existing, entry)
}
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy)]
enum ConnectPhase {
    Bootstrap,
    RootIdentity,
    Anchor,
    Workbench,
    Handoff,
    HandoffAck,
}

impl ConnectPhase {
    fn failure(self, reason: impl fmt::Display) -> String {
        let phase = match self {
            Self::Bootstrap => "bootstrap (waiting for Ready)",
            Self::RootIdentity => "Root identity",
            Self::Anchor => "Host anchor",
            Self::Workbench => "workbench admission",
            Self::Handoff => "residency handoff",
            Self::HandoffAck => "residency handoff ACK",
        };
        format!("WSL connection failed during {phase}: {reason}")
    }

    async fn before<T, E: fmt::Display>(
        self,
        deadline: Instant,
        step: impl std::future::Future<Output = Result<T, E>>,
    ) -> Result<T, String> {
        timeout_at(deadline, step)
            .await
            .map_err(|_| self.failure("timed out"))?
            .map_err(|error| self.failure(error))
    }
}

async fn stderr_tail(mut stderr: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut tail = Vec::with_capacity(STDERR_LIMIT);
    let mut chunk = [0; 1024];
    loop {
        let read = stderr.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        let trim = (tail.len() + read).saturating_sub(STDERR_LIMIT);
        tail.drain(..trim);
        tail.extend_from_slice(&chunk[..read]);
    }
    Ok(String::from_utf8_lossy(&tail)
        .trim()
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect())
}

pub(crate) struct DesktopWslProvider {
    local_root: PathBuf,
    windows_launcher: PathBuf,
    client_dir: PathBuf,
    override_distro: Option<String>,
    override_maka: Option<String>,
    override_root: Option<String>,
}

impl DesktopWslProvider {
    pub(crate) fn new(local_root: PathBuf, windows_launcher: PathBuf) -> Self {
        let client_dir = local_root.join("clients").join("wsl");
        let override_distro = std::env::var("MAKA_DESKTOP_WSL_DISTRO")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let override_maka = std::env::var("MAKA_DESKTOP_WSL_MAKA")
            .ok()
            .filter(|v| v.starts_with('/'));
        let override_root = std::env::var("MAKA_DESKTOP_WSL_ROOT")
            .ok()
            .filter(|v| v.starts_with('/'));
        Self {
            local_root,
            windows_launcher,
            client_dir,
            override_distro,
            override_maka,
            override_root,
        }
    }
}

impl WslProvider for DesktopWslProvider {
    fn discover(&self) -> BoxFuture<'_, maka_app_client::Result<Vec<WslDistroEntry>>> {
        Box::pin(async move {
            let distros = maka_wsl_bridge::distro::discover_distros().await?;
            Ok(distros
                .into_iter()
                .map(|d| WslDistroEntry {
                    name: d.name,
                    wsl_version: d.wsl_version,
                    is_default: d.is_default,
                })
                .collect())
        })
    }

    fn connect(
        &self,
        distro: String,
        options: WslConnectOptions,
        on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
    ) -> BoxFuture<'_, maka_app_client::Result<WslConnection>> {
        Box::pin(async move {
            on_progress(WslProgress::Probing);
            let (static_settings, network_policy) =
                crate::bootstrap_snapshot::load_bootstrap_snapshot(&self.local_root).await?;

            // Scope CLI launch overrides strictly to the distro they were launched for.
            let is_launch_target = self.override_distro.as_deref() == Some(distro.as_str());
            let override_maka = is_launch_target
                .then(|| self.override_maka.clone())
                .flatten();
            let override_root = options.override_root.or_else(|| {
                is_launch_target
                    .then(|| self.override_root.clone())
                    .flatten()
            });

            let info = maka_updater::BuildInfo::current();
            let cache_dir = self.client_dir.join("downloads");
            let progress_cb = Arc::clone(&on_progress);
            let provisioned = maka_updater::wsl::provision_wsl_runtime(
                &distro,
                &info,
                network_policy.as_ref(),
                &cache_dir,
                override_maka.as_deref(),
                override_root.as_deref(),
                move |event| match event {
                    maka_updater::wsl::WslProvisionEvent::Downloading(p) => {
                        progress_cb(WslProgress::Downloading {
                            received: p.received,
                            total: p.total,
                        });
                    }
                    maka_updater::wsl::WslProvisionEvent::Installing => {
                        progress_cb(WslProgress::Installing);
                    }
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            let executable = provisioned.executable;
            let wsl_root = override_root.unwrap_or(provisioned.default_root);

            if !provisioned.root_initialized {
                if !options.allow_bootstrap {
                    return Err(format!(
                        "WSL State Root '{wsl_root}' in '{distro}' is not initialized; re-activate explicitly"
                    ));
                }
                on_progress(WslProgress::Bootstrapping);
                maka_updater::wsl::bootstrap_wsl_root(
                    &distro,
                    &executable,
                    &wsl_root,
                    &static_settings,
                )
                .await
                .map_err(|e| e.to_string())?;
            }

            on_progress(WslProgress::Connecting);
            let launch = maka_wsl_bridge::distro::WslLaunchEnv::resolve().await?;
            // Pin CWD to native Linux $HOME so Explorer/Start Menu Windows CWDs
            // (e.g. C:\Windows\System32) do not break Linux Host startup under DrvFs.
            let mut cmd = launch.tokio_command();
            cmd.arg("--distribution")
                .arg(&distro)
                .arg("--cd")
                .arg("~")
                .arg("--exec")
                .arg(&executable)
                .arg(HELPER)
                .arg(&wsl_root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .kill_on_drop(true);
            // Let WSL's /p WSLENV translation convert the Windows launcher path using the
            // distro's actual /etc/wsl.conf automount.root instead of assuming /mnt/<drive>.
            cmd.env(
                "MAKA_CUA_WINDOWS_EXECUTABLE",
                wsl_launcher_path(&self.windows_launcher),
            );
            cmd.env("WSLENV", append_wslenv("MAKA_CUA_WINDOWS_EXECUTABLE/p"));
            let mut child = cmd
                .spawn()
                .map_err(|error| format!("start WSL stdio helper: {error}"))?;
            let pipes = tokio::io::join(
                child.stdout.take().expect("piped WSL stdout"),
                child.stdin.take().expect("piped WSL stdin"),
            );
            let (opener, drive) = maka_wsl_bridge::client(pipes);
            let driver = tokio::spawn(async move {
                if let Err(error) = drive.await {
                    eprintln!("WSL stdio bridge: {error}");
                }
            });
            let peer_opener = opener.clone();
            let mut bridge = Bridge {
                stderr: Some(tokio::spawn(stderr_tail(
                    child.stderr.take().expect("piped WSL stderr"),
                ))),
                child,
                driver: Some(driver),
                monitor: None,
                peer_link: None,
            };

            let deadline = Instant::now() + Duration::from_secs(120);
            let admitted = async {
                let (mut bootstrap, ready) = ConnectPhase::Bootstrap
                    .before(deadline, async {
                        let mut stream = opener.open().await?;
                        let ready = Ready::receive(&mut stream).await?;
                        Ok::<_, io::Error>((stream, ready))
                    })
                    .await?;
                if ready.root.len() != 64
                    || !ready.root.bytes().all(|byte| byte.is_ascii_hexdigit())
                    || ready.epoch.is_nil()
                {
                    return Err(ConnectPhase::RootIdentity.failure("changed or invalid"));
                }
                let root_id: maka_app_client::RootId = ready
                    .root
                    .parse()
                    .map_err(|e| ConnectPhase::RootIdentity.failure(e))?;
                let open: OpenChannel = Arc::new(move || {
                    let opener = opener.clone();
                    Box::pin(async move {
                        opener
                            .open()
                            .await
                            .map(|stream| Box::new(stream) as Channel)
                    })
                });
                let host = ConnectPhase::Anchor
                    .before(
                        deadline,
                        HostClient::connect_on(open, Some(ready.epoch), None),
                    )
                    .await?;
                let endpoints: Vec<String> = host.catalogue().epochs().into_keys().collect();
                let (client, _dir) = ConnectPhase::Workbench
                    .before(
                        deadline,
                        maka_workbench::host::admit_in(
                            host,
                            &ready.root,
                            self.client_dir.join(&ready.root),
                            "desktop",
                        ),
                    )
                    .await?;
                ConnectPhase::Handoff
                    .before(deadline, async {
                        bootstrap.write_u8(1).await?;
                        bootstrap.shutdown().await
                    })
                    .await?;
                if ConnectPhase::HandoffAck
                    .before(deadline, bootstrap.read_u8())
                    .await?
                    != 1
                {
                    return Err(ConnectPhase::HandoffAck.failure("expected acknowledgement byte 1"));
                }
                Ok::<_, String>((
                    root_id,
                    ready.root,
                    ready.epoch,
                    client,
                    endpoints,
                    bootstrap,
                ))
            }
            .await;

            match admitted {
                Ok((root_id, wsl_root_id, wsl_epoch, client, endpoints, mut lifetime)) => {
                    match timeout(
                        Duration::from_secs(5),
                        bind_colocated_peer(
                            &self.local_root,
                            &wsl_root_id,
                            wsl_epoch,
                            &distro,
                            &peer_opener,
                        ),
                    )
                    .await
                    {
                        Ok(Ok((mut win_peer, mut wsl_peer))) => {
                            bridge.peer_link = Some(tokio::spawn(async move {
                                let _ = tokio::io::copy_bidirectional(&mut win_peer, &mut wsl_peer)
                                    .await;
                            }));
                        }
                        Ok(Err(error)) => {
                            eprintln!("WSL co-located peer link ({distro}): {error}");
                        }
                        Err(_) => {
                            eprintln!("WSL co-located peer link ({distro}): timed out");
                        }
                    }
                    let (done, disconnected) = oneshot::channel();
                    bridge.monitor = Some(tokio::spawn(async move {
                        let _ = lifetime.read_u8().await;
                        let _ = done.send(());
                    }));
                    let close: maka_app_client::CloseFuture =
                        Box::new(move || Box::pin(async move { bridge.close().await }));
                    Ok(WslConnection {
                        root_id,
                        client,
                        admission: Uuid::new_v4().to_string(),
                        endpoints,
                        disconnected,
                        close,
                    })
                }
                Err(error) => Err(bridge.failure(error).await),
            }
        })
    }
}

async fn bind_colocated_peer(
    windows_root: &Path,
    wsl_root_id: &str,
    wsl_epoch: Uuid,
    distro: &str,
    wsl_opener: &maka_wsl_bridge::Opener,
) -> Result<(Channel, Channel), String> {
    let read_root = windows_root.to_path_buf();
    let win_discovery = tokio::task::spawn_blocking(move || discovery::read(&read_root))
        .await
        .map_err(|error| format!("join Windows Host discovery read: {error}"))?
        .map_err(|error| format!("read Windows Host discovery: {error}"))?;
    if win_discovery.root_id == wsl_root_id {
        return Err("Windows and WSL resolved to the same Root ID".into());
    }
    let win_stream = ipc::connect(&win_discovery.endpoint)
        .await
        .map_err(|error| format!("connect Windows Host IPC: {error}"))?;
    let wsl_stream = wsl_opener
        .open()
        .await
        .map_err(|error| format!("open WSL peer channel: {error}"))?;
    let win_name = default_host_name();
    let (win_peer, wsl_peer) = tokio::try_join!(
        HostClient::attach_local_peer(
            win_stream,
            Some(win_discovery.host_epoch),
            wsl_root_id.to_owned(),
            distro.to_owned(),
            true,
        ),
        HostClient::attach_local_peer(
            wsl_stream,
            Some(wsl_epoch),
            win_discovery.root_id,
            win_name,
            false,
        ),
    )?;
    Ok((win_peer, wsl_peer))
}

struct Bridge {
    child: Child,
    stderr: Option<JoinHandle<io::Result<String>>>,
    driver: Option<JoinHandle<()>>,
    monitor: Option<JoinHandle<()>>,
    peer_link: Option<JoinHandle<()>>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(peer_link) = self.peer_link.take() {
            peer_link.abort();
        }
        if let Some(monitor) = self.monitor.take() {
            monitor.abort();
        }
        if let Some(driver) = self.driver.take() {
            driver.abort();
        }
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
    }
}

impl Bridge {
    async fn close(self) {
        if let Some(stderr) = self.finish().await {
            eprintln!("{stderr}");
        }
    }

    async fn failure(self, mut error: String) -> String {
        if let Some(stderr) = self.finish().await {
            error.push_str("\nWSL helper stderr:\n");
            error.push_str(&stderr);
        }
        error
    }

    async fn finish(mut self) -> Option<String> {
        if let Some(peer_link) = self.peer_link.take() {
            peer_link.abort();
            let _ = peer_link.await;
        }
        if let Some(monitor) = self.monitor.take() {
            monitor.abort();
            let _ = monitor.await;
        }
        if let Some(driver) = self.driver.take() {
            driver.abort();
            let _ = driver.await;
        }
        match timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => eprintln!("wait for WSL stdio helper: {error}"),
            Err(_) => {
                if let Err(error) = self.child.kill().await {
                    eprintln!("stop WSL stdio helper: {error}");
                }
            }
        }
        let stderr = self.stderr.as_mut().expect("WSL helper stderr reader");
        match timeout(Duration::from_secs(1), stderr).await {
            Ok(Ok(Ok(tail))) => return (!tail.is_empty()).then_some(tail),
            Ok(Ok(Err(error))) => eprintln!("read WSL stdio helper stderr: {error}"),
            Ok(Err(error)) => eprintln!("WSL stdio helper stderr reader: {error}"),
            Err(_) => eprintln!("WSL stdio helper stderr did not close"),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_launcher_path_strips_verbatim_disk_and_unc_prefixes() {
        assert_eq!(
            wsl_launcher_path(Path::new(r"\\?\C:\Program Files\Maka\maka.exe")),
            PathBuf::from(r"C:\Program Files\Maka\maka.exe")
        );
        assert_eq!(
            wsl_launcher_path(Path::new(r"\\?\UNC\server\share\maka.exe")),
            PathBuf::from(r"\\server\share\maka.exe")
        );
        assert_eq!(
            wsl_launcher_path(Path::new(r"\\?\unc\server\share\maka.exe")),
            PathBuf::from(r"\\server\share\maka.exe")
        );
        assert_eq!(
            wsl_launcher_path(Path::new(r"C:\Program Files\Maka\maka.exe")),
            PathBuf::from(r"C:\Program Files\Maka\maka.exe")
        );
        // Non-drive / non-UNC NT device paths must not be corrupted into relative paths.
        assert_eq!(
            wsl_launcher_path(Path::new(r"\\?\Volume{deadbeef}\maka.exe")),
            PathBuf::from(r"\\?\Volume{deadbeef}\maka.exe")
        );
        assert_eq!(
            wsl_launcher_path(Path::new(r"\\?\UNC\")),
            PathBuf::from(r"\\?\UNC\")
        );
    }

    #[test]
    fn append_wslenv_deduplicates_case_insensitively() {
        assert_eq!(
            append_wslenv_to(
                "FOO/u:maka_cua_windows_executable/u:BAR/p",
                "MAKA_CUA_WINDOWS_EXECUTABLE/p"
            ),
            "FOO/u:BAR/p:MAKA_CUA_WINDOWS_EXECUTABLE/p"
        );
        assert_eq!(
            append_wslenv_to("", "MAKA_CUA_WINDOWS_EXECUTABLE/p"),
            "MAKA_CUA_WINDOWS_EXECUTABLE/p"
        );
    }
}
