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

//! Verified on-demand provisioning of the matching Linux runtime binaries
//! (`maka` and `maka-python-worker`) inside WSL.

use crate::{
    APP_ID, BuildInfo, Channel, DOWNLOAD_TIMEOUT, Error, Progress, REQUEST_TIMEOUT,
    accepts_version, fetch_bytes, http_client, is_newer_version,
};
use flate2::read::GzDecoder;
use futures_util::StreamExt as _;
#[cfg(windows)]
use maka_wsl_bridge::bootstrap::{
    CLEANUP_STAGE_SCRIPT, COMMIT_STAGE_SCRIPT, MAX_CACHED_VERSIONS, PROBE_SCRIPT, ROOT_MARKER_FILE,
    RUNTIME_BINARIES, RuntimeProbe, STAGE_BINARY_SCRIPT, StaticBootstrapSettings,
    parse_probe_output, validate_stage_segment, validate_version_segment,
};
use maka_wsl_bridge::{bootstrap::validate_sha256, distro::WslArch};
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};
use tokio::io::AsyncWriteExt as _;

/// Environment variable supplying a local Linux `maka` path for dev builds.
pub const DEV_WSL_EXECUTABLE_ENV: &str = "MAKA_WSL_EXECUTABLE";

/// Progress events reported during WSL runtime provisioning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WslProvisionEvent {
    Downloading(Progress),
    Installing,
}

#[derive(Debug, thiserror::Error)]
pub enum WslRuntimeError {
    #[error(
        "dev build has no published WSL runtime; set {DEV_WSL_EXECUTABLE_ENV} or pass --wsl-maka"
    )]
    DevExecutableMissing,
    #[error(
        "Windows Maka ({current}) is behind nightly ({available}); update Windows Maka before enabling WSL"
    )]
    WindowsUpdateRequired { current: String, available: String },
    #[error("published WSL runtime version ({found}) does not match Windows Maka ({expected})")]
    VersionMismatch { expected: String, found: String },
    #[error("no Linux WSL runtime asset published for {platform} ({version})")]
    PlatformUnavailable { platform: String, version: String },
    #[error("archive missing required Linux runtime binary {binary}")]
    ArchiveMissingBinary { binary: String },
    #[error("{0}")]
    Process(String),
    #[error(transparent)]
    Update(#[from] Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedWslAsset {
    pub version: String,
    pub platform: String,
    pub url: String,
    pub sha256: String,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvisionedWslRuntime {
    pub executable: String,
    pub default_root: String,
    pub root_initialized: bool,
    pub downloaded: bool,
}

/// Returns the signed manifest URL and signature URL for exact-version
/// WSL runtime resolution on `info`'s release channel.
///
/// Release workflow publishes tags matching `vX.Y.Z-incubating` while embedding
/// bare SemVer `X.Y.Z` inside `latest.json`.
pub fn manifest_urls_for_exact_version(info: &BuildInfo) -> Option<(String, String)> {
    let manifest_url = match info.channel {
        Channel::Dev => return None,
        Channel::Release => format!(
            "https://github.com/{}/releases/download/v{}-incubating/{}",
            info.repo,
            info.version,
            nsh_updater::MANIFEST
        ),
        Channel::Nightly => format!(
            "https://github.com/{}/releases/download/nightly/{}",
            info.repo,
            nsh_updater::MANIFEST
        ),
    };
    let sig_url = format!("{manifest_url}.sig");
    Some((manifest_url, sig_url))
}

/// Verifies a signed `latest.json` manifest and resolves the exact matching Linux
/// asset for `platform`. Fails closed when `public_key` is missing on any
/// non-dev channel, and rejects cross-version mismatches so Windows and WSL never drift.
pub fn resolve_exact_asset_from_manifest(
    info: &BuildInfo,
    manifest_bytes: &[u8],
    signature: Option<&[u8]>,
    platform: &str,
    manifest_url: &str,
) -> Result<ResolvedWslAsset, WslRuntimeError> {
    if info.channel == Channel::Dev {
        return Err(WslRuntimeError::DevExecutableMissing);
    }
    let public_key = info
        .public_key
        .as_deref()
        .filter(|key| !key.trim().is_empty())
        .ok_or(WslRuntimeError::Update(Error::MissingPublicKey))?;
    let sig = signature.ok_or_else(|| {
        WslRuntimeError::Update(Error::Updater(nsh_updater::Error::Manifest(
            "missing manifest signature".into(),
        )))
    })?;
    nsh_updater::verify(public_key, manifest_bytes, sig)
        .map_err(|e| WslRuntimeError::Update(Error::Updater(e)))?;

    let manifest: nsh_updater::Manifest = serde_json::from_slice(manifest_bytes).map_err(|e| {
        WslRuntimeError::Update(Error::Updater(nsh_updater::Error::Manifest(e.to_string())))
    })?;
    if manifest.id != APP_ID {
        return Err(WslRuntimeError::Update(Error::Updater(
            nsh_updater::Error::Manifest(format!("unexpected manifest id: {}", manifest.id)),
        )));
    }
    if !accepts_version(info.channel, &manifest.version) {
        return Err(WslRuntimeError::VersionMismatch {
            expected: info.version.clone(),
            found: manifest.version,
        });
    }
    if manifest.version != info.version {
        if info.channel == Channel::Nightly && is_newer_version(&manifest.version, &info.version) {
            return Err(WslRuntimeError::WindowsUpdateRequired {
                current: info.version.clone(),
                available: manifest.version,
            });
        }
        return Err(WslRuntimeError::VersionMismatch {
            expected: info.version.clone(),
            found: manifest.version,
        });
    }

    let asset =
        manifest
            .platforms
            .get(platform)
            .ok_or_else(|| WslRuntimeError::PlatformUnavailable {
                platform: platform.to_owned(),
                version: manifest.version.clone(),
            })?;
    let sha256 = asset
        .sha256
        .as_deref()
        .filter(|s| validate_sha256(s).is_ok())
        .ok_or_else(|| WslRuntimeError::PlatformUnavailable {
            platform: platform.to_owned(),
            version: manifest.version.clone(),
        })?
        .to_ascii_lowercase();
    let url = resolve_asset_url(manifest_url, &asset.url);

    Ok(ResolvedWslAsset {
        version: manifest.version,
        platform: platform.to_owned(),
        url,
        sha256,
        size: asset.size,
    })
}

fn resolve_asset_url(manifest_url: &str, asset_url: &str) -> String {
    if asset_url.starts_with("https://") || asset_url.starts_with("http://") {
        return asset_url.to_owned();
    }
    match manifest_url.rsplit_once('/') {
        Some((prefix, _)) => format!("{prefix}/{}", asset_url.trim_start_matches('/')),
        None => asset_url.to_owned(),
    }
}

/// Fetches and verifies the exact matching Linux asset manifest for `arch`.
pub async fn resolve_exact_asset(
    info: &BuildInfo,
    arch: WslArch,
    policy: Option<&maka_network::Policy>,
) -> Result<ResolvedWslAsset, WslRuntimeError> {
    let Some((manifest_url, sig_url)) = manifest_urls_for_exact_version(info) else {
        return Err(WslRuntimeError::DevExecutableMissing);
    };
    if info
        .public_key
        .as_deref()
        .is_none_or(|key| key.trim().is_empty())
    {
        return Err(WslRuntimeError::Update(Error::MissingPublicKey));
    }
    let client = build_http_client(policy, REQUEST_TIMEOUT)?;
    let manifest_bytes = fetch_bytes(&client, &manifest_url).await?;
    let sig_bytes = fetch_bytes(&client, &sig_url).await?;
    resolve_exact_asset_from_manifest(
        info,
        &manifest_bytes,
        Some(&sig_bytes),
        arch.platform_key(),
        &manifest_url,
    )
}

fn build_http_client(
    policy: Option<&maka_network::Policy>,
    timeout: std::time::Duration,
) -> Result<reqwest::Client, WslRuntimeError> {
    match policy {
        Some(policy) => {
            // GitHub Releases redirects manifest and archive URLs across origins
            // (e.g. github.com -> release-assets.githubusercontent.com). Preserve the
            // Host's proxy routing while permitting HTTPS-only redirects at this updater
            // download boundary without relaxing global Host redirect policy.
            let https_redirects = reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 10 {
                    attempt.error("too many redirects")
                } else if attempt.url().scheme() == "https" {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            });
            policy
                .client_builder()
                .timeout(timeout)
                .redirect(https_redirects)
                .user_agent(format!("maka-updater/{}", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|e| WslRuntimeError::Update(Error::Http(e.to_string())))
        }
        None => http_client(timeout).map_err(WslRuntimeError::Update),
    }
}

/// Streams a single named binary (e.g. `maka` or `maka-python-worker`) out of
/// a verified `.tar.gz` archive directly into `writer` without buffering the
/// full binary in memory.
pub fn extract_archive_binary_streaming(
    archive_path: &Path,
    binary_name: &str,
    writer: &mut impl Write,
) -> Result<u64, WslRuntimeError> {
    let file = File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?;
        let is_target = path.file_name().and_then(|n| n.to_str()) == Some(binary_name);
        if is_target {
            let written = io::copy(&mut entry, writer)?;
            writer.flush()?;
            return Ok(written);
        }
    }
    Err(WslRuntimeError::ArchiveMissingBinary {
        binary: binary_name.to_owned(),
    })
}

/// Downloads a resolved WSL archive to `dest` while computing its streaming SHA-256
/// digest and verifying it against `asset.sha256`.
pub async fn download_verified_archive<F>(
    asset: &ResolvedWslAsset,
    dest: &Path,
    policy: Option<&maka_network::Policy>,
    mut on_progress: F,
) -> Result<(), WslRuntimeError>
where
    F: FnMut(Progress),
{
    let client = build_http_client(policy, DOWNLOAD_TIMEOUT)?;
    let response = client
        .get(&asset.url)
        .send()
        .await
        .map_err(|e| Error::Http(format!("{}: {e}", asset.url)))?;
    if !response.status().is_success() {
        return Err(Error::Http(format!("{}: HTTP {}", asset.url, response.status())).into());
    }
    let total = asset.size.or_else(|| response.content_length());
    let mut verifier = nsh_updater::Download::new(&asset.sha256, asset.size);
    let mut file = tokio::fs::File::create(dest).await?;
    let mut stream = response.bytes_stream();
    on_progress(Progress { received: 0, total });
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| Error::Http(format!("{}: {e}", asset.url)))?;
        let received = verifier.update(&chunk).map_err(Error::Updater)?;
        file.write_all(&chunk).await?;
        on_progress(Progress { received, total });
    }
    file.flush().await?;
    drop(file);
    if let Err(err) = verifier.finish() {
        let _ = tokio::fs::remove_file(dest).await;
        return Err(Error::Updater(err).into());
    }
    Ok(())
}

/// Runs `PROBE_SCRIPT` inside `distro` to inspect HOME, arch, cached runtime,
/// and whether the target WSL State Root marker (`.maka-storage-root.json`) exists.
#[cfg(windows)]
pub async fn probe_wsl_runtime(
    distro: &str,
    version: &str,
    custom_root: Option<&str>,
    expected_sha: Option<&str>,
) -> Result<RuntimeProbe, WslRuntimeError> {
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    validate_version_segment(version).map_err(WslRuntimeError::Process)?;
    if let Some(root) = custom_root
        && !root.starts_with('/')
    {
        return Err(WslRuntimeError::Process(format!(
            "WSL root must be an absolute Linux path: {root}"
        )));
    }
    if let Some(sha) = expected_sha {
        validate_sha256(sha).map_err(WslRuntimeError::Process)?;
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let launch = maka_wsl_bridge::distro::WslLaunchEnv::resolve()
            .await
            .map_err(WslRuntimeError::Process)?;
        // Windows GUI launchers often inherit C:\Windows\System32 or UNC CWDs that break
        // Linux commands under DrvFs; always pin wsl.exe --exec to the distro's native $HOME.
        let mut cmd = launch.tokio_command();
        cmd.args([
            "--distribution",
            distro,
            "--cd",
            "~",
            "--exec",
            "sh",
            "-c",
            PROBE_SCRIPT,
            "--",
            version,
            ROOT_MARKER_FILE,
            custom_root.unwrap_or(""),
        ]);
        if let Some(sha) = expected_sha {
            cmd.arg(sha);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true);
        cmd.output().await.map_err(WslRuntimeError::from)
    })
    .await
    .map_err(|_| WslRuntimeError::Process(format!("timed out probing WSL distro {distro}")))??;
    if !output.status.success() {
        let stderr = maka_wsl_bridge::distro::decode_wsl_output(&output.stderr);
        return Err(WslRuntimeError::Process(format!(
            "WSL probe failed in {distro} ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = maka_wsl_bridge::distro::decode_wsl_output(&output.stdout);
    parse_probe_output(&stdout, version).map_err(WslRuntimeError::Process)
}

/// Ensures the exact matching Linux runtime binaries (`maka` + `maka-python-worker`)
/// are installed inside `distro`.
#[cfg(windows)]
pub async fn provision_wsl_runtime<F>(
    distro: &str,
    info: &BuildInfo,
    policy: Option<&maka_network::Policy>,
    cache_dir: &Path,
    override_executable: Option<&str>,
    override_root: Option<&str>,
    mut on_event: F,
) -> Result<ProvisionedWslRuntime, WslRuntimeError>
where
    F: FnMut(WslProvisionEvent),
{
    if let Some(explicit) = override_executable {
        if !explicit.starts_with('/') {
            return Err(WslRuntimeError::Process(format!(
                "WSL executable override must be an absolute Linux path: {explicit}"
            )));
        }
        let probe = probe_wsl_runtime(distro, &info.version, override_root, None).await?;
        return Ok(ProvisionedWslRuntime {
            executable: explicit.to_owned(),
            default_root: probe.default_root,
            root_initialized: probe.root_initialized,
            downloaded: false,
        });
    }

    if info.channel == Channel::Dev {
        let executable = std::env::var(DEV_WSL_EXECUTABLE_ENV)
            .ok()
            .filter(|v| v.starts_with('/'))
            .ok_or(WslRuntimeError::DevExecutableMissing)?;
        let probe = probe_wsl_runtime(distro, &info.version, override_root, None).await?;
        return Ok(ProvisionedWslRuntime {
            executable,
            default_root: probe.default_root,
            root_initialized: probe.root_initialized,
            downloaded: false,
        });
    }

    validate_version_segment(&info.version).map_err(WslRuntimeError::Process)?;
    let probe = probe_wsl_runtime(distro, &info.version, override_root, None).await?;
    if let Some(executable) = probe.cached_executable {
        return Ok(ProvisionedWslRuntime {
            executable,
            default_root: probe.default_root,
            root_initialized: probe.root_initialized,
            downloaded: false,
        });
    }

    let asset = resolve_exact_asset(info, probe.arch, policy).await?;
    tokio::fs::create_dir_all(cache_dir).await?;
    let archive_path = cache_dir.join(format!(
        ".maka-wsl-{}-{}.tar.gz",
        crate::sanitize_filename(&asset.version),
        uuid::Uuid::new_v4()
    ));

    let download_result = download_verified_archive(&asset, &archive_path, policy, |progress| {
        on_event(WslProvisionEvent::Downloading(progress));
    })
    .await;
    if let Err(err) = download_result {
        let _ = tokio::fs::remove_file(&archive_path).await;
        return Err(err);
    }

    on_event(WslProvisionEvent::Installing);

    let install_result =
        install_runtime_from_archive(distro, &asset.version, &asset.sha256, &archive_path).await;

    let _ = tokio::fs::remove_file(&archive_path).await;
    let executable = install_result?;

    Ok(ProvisionedWslRuntime {
        executable,
        default_root: probe.default_root,
        root_initialized: probe.root_initialized,
        downloaded: true,
    })
}

#[cfg(windows)]
async fn install_runtime_from_archive(
    distro: &str,
    version: &str,
    sha256: &str,
    archive_path: &Path,
) -> Result<String, WslRuntimeError> {
    use std::process::Stdio;
    use std::time::Duration;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const STAGE_TIMEOUT: Duration = Duration::from_secs(120);
    const COMMIT_TIMEOUT: Duration = Duration::from_secs(30);
    const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

    struct ChannelWriter(tokio::sync::mpsc::Sender<Vec<u8>>);
    impl std::io::Write for ChannelWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            self.0.blocking_send(buf.to_vec()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::BrokenPipe, "WSL installer stdin closed")
            })?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    validate_version_segment(version).map_err(WslRuntimeError::Process)?;
    validate_sha256(sha256).map_err(WslRuntimeError::Process)?;

    let stage_id = uuid::Uuid::new_v4().simple().to_string();
    validate_stage_segment(&stage_id).map_err(WslRuntimeError::Process)?;

    let launch = tokio::time::timeout(
        COMMIT_TIMEOUT,
        maka_wsl_bridge::distro::WslLaunchEnv::resolve(),
    )
    .await
    .map_err(|_| {
        WslRuntimeError::Process(format!(
            "timed out resolving WSL launch environment for {distro}"
        ))
    })?
    .map_err(WslRuntimeError::Process)?;

    let cleanup_stage = || {
        let mut cmd = launch.tokio_command();
        cmd.args([
            "--distribution",
            distro,
            "--cd",
            "~",
            "--exec",
            "sh",
            "-c",
            CLEANUP_STAGE_SCRIPT,
            "--",
            &stage_id,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true);
        async move {
            let _ = tokio::time::timeout(CLEANUP_TIMEOUT, cmd.status()).await;
        }
    };

    for &binary_name in RUNTIME_BINARIES {
        validate_stage_segment(binary_name).map_err(WslRuntimeError::Process)?;
        let stage_res: Result<(), WslRuntimeError> =
            match tokio::time::timeout(STAGE_TIMEOUT, async {
                let mut stage_cmd = launch.tokio_command();
                stage_cmd
                    .args([
                        "--distribution",
                        distro,
                        "--cd",
                        "~",
                        "--exec",
                        "sh",
                        "-c",
                        STAGE_BINARY_SCRIPT,
                        "--",
                        &stage_id,
                        binary_name,
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .creation_flags(CREATE_NO_WINDOW)
                    .kill_on_drop(true);
                let mut child = stage_cmd.spawn()?;
                let mut stdin = child.stdin.take().ok_or_else(|| {
                    WslRuntimeError::Process("missing piped stdin for WSL installer".into())
                })?;

                let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
                let archive_owned = archive_path.to_path_buf();
                let extract_task = tokio::task::spawn_blocking(move || {
                    let mut writer = ChannelWriter(tx);
                    extract_archive_binary_streaming(&archive_owned, binary_name, &mut writer)
                });

                let write_res: std::io::Result<()> = async {
                    while let Some(chunk) = rx.recv().await {
                        stdin.write_all(&chunk).await?;
                    }
                    stdin.shutdown().await
                }
                .await;
                drop(rx);
                drop(stdin);

                let output = child.wait_with_output().await?;
                let extract_res = extract_task.await.map_err(|e| {
                    WslRuntimeError::Process(format!("WSL archive extraction task failed: {e}"))
                })?;
                if !output.status.success() {
                    let stderr = maka_wsl_bridge::distro::decode_wsl_output(&output.stderr);
                    return Err(WslRuntimeError::Process(format!(
                        "staging Linux {binary_name} into WSL {distro} failed ({}): {}",
                        output.status,
                        stderr.trim()
                    )));
                }
                extract_res?;
                write_res?;
                Ok(())
            })
            .await
            {
                Ok(res) => res,
                Err(_) => Err(WslRuntimeError::Process(format!(
                    "timed out staging Linux {binary_name} into WSL {distro}"
                ))),
            };

        if let Err(err) = stage_res {
            cleanup_stage().await;
            return Err(err);
        }
    }

    // Both binaries streamed and verified intact: commit atomically and publish .sha256.
    let mut commit_cmd = launch.tokio_command();
    commit_cmd
        .args([
            "--distribution",
            distro,
            "--cd",
            "~",
            "--exec",
            "sh",
            "-c",
            COMMIT_STAGE_SCRIPT,
            "--",
            &stage_id,
            version,
            sha256,
            &MAX_CACHED_VERSIONS.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true);
    let output = match tokio::time::timeout(COMMIT_TIMEOUT, commit_cmd.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(err)) => {
            cleanup_stage().await;
            return Err(err.into());
        }
        Err(_) => {
            cleanup_stage().await;
            return Err(WslRuntimeError::Process(format!(
                "timed out publishing Linux runtime in WSL {distro}"
            )));
        }
    };
    if !output.status.success() {
        cleanup_stage().await;
        let stderr = maka_wsl_bridge::distro::decode_wsl_output(&output.stderr);
        return Err(WslRuntimeError::Process(format!(
            "publishing Linux runtime in WSL {distro} failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let installed = maka_wsl_bridge::distro::decode_wsl_output(&output.stdout)
        .trim()
        .to_owned();
    if !installed.starts_with('/') {
        return Err(WslRuntimeError::Process(format!(
            "unexpected WSL installed executable path: {installed}"
        )));
    }
    Ok(installed)
}

/// Initializes an uninitialized WSL State Root with static settings (proxy + API keys + defaults)
/// piped over stdin to `maka host init --root <root> --settings-stdin`.
#[cfg(windows)]
pub async fn bootstrap_wsl_root(
    distro: &str,
    executable: &str,
    root: &str,
    settings: &StaticBootstrapSettings,
) -> Result<(), WslRuntimeError> {
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if !executable.starts_with('/') || !root.starts_with('/') {
        return Err(WslRuntimeError::Process(
            "WSL executable and root must be absolute Linux paths".into(),
        ));
    }
    let payload =
        if !settings.is_empty() {
            Some(serde_json::to_vec(settings).map_err(|e| {
                WslRuntimeError::Process(format!("serialize bootstrap settings: {e}"))
            })?)
        } else {
            None
        };

    let output = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let launch = maka_wsl_bridge::distro::WslLaunchEnv::resolve()
            .await
            .map_err(WslRuntimeError::Process)?;
        let mut cmd = launch.tokio_command();
        cmd.args([
            "--distribution",
            distro,
            "--cd",
            "~",
            "--exec",
            executable,
            "host",
            "init",
            "--root",
            root,
        ]);
        if payload.is_some() {
            cmd.arg("--settings-stdin");
        }
        let mut child = cmd
            .stdin(if payload.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .spawn()?;

        if let Some(payload) = payload {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| WslRuntimeError::Process("missing stdin for host init".into()))?;
            stdin.write_all(&payload).await?;
            stdin.shutdown().await?;
        }

        child
            .wait_with_output()
            .await
            .map_err(WslRuntimeError::from)
    })
    .await
    .map_err(|_| {
        WslRuntimeError::Process(format!("timed out initializing WSL root in {distro}"))
    })??;

    if !output.status.success() {
        let stderr = maka_wsl_bridge::distro::decode_wsl_output(&output.stderr);
        return Err(WslRuntimeError::Process(format!(
            "WSL host init failed in {distro} ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::collections::BTreeMap;

    const TEST_PUBLIC_KEY: &str = "oGP7zSYfzVnmOd519QY4J2Xqr44gvInzQLuz0lzR54E=";
    const TEST_SECRET_KEY: &str = "5V38Ej8EjohdJV5f3Zwfe1/XAnAZt8tf9aQGn0IOFK8=";

    fn signed_manifest(version: &str, platform: &str, url: &str, sha: &str) -> (Vec<u8>, Vec<u8>) {
        let mut asset = nsh_updater::Asset::default();
        asset.url = url.to_owned();
        asset.sha256 = Some(sha.to_owned());
        asset.size = Some(42);
        let mut manifest = nsh_updater::Manifest::default();
        manifest.id = APP_ID.to_owned();
        manifest.version = version.to_owned();
        manifest.platforms = BTreeMap::from([(platform.to_owned(), asset)]);
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let sig = nsh_updater::sign(TEST_SECRET_KEY, &bytes).unwrap();
        (bytes, sig.into_bytes())
    }

    #[test]
    fn wsl_root_marker_matches_event_log_canonical_marker() {
        assert_eq!(
            maka_wsl_bridge::bootstrap::ROOT_MARKER_FILE,
            maka_event_log::root::ROOT_MARKER
        );
    }

    #[test]
    fn resolves_exact_release_asset_with_incubating_tag_and_relative_url() {
        let info = BuildInfo {
            channel: Channel::Release,
            version: "0.3.0".into(),
            repo: "apache/maka".into(),
            public_key: Some(TEST_PUBLIC_KEY.into()),
        };
        let sha = "a".repeat(64);
        let (bytes, sig) =
            signed_manifest("0.3.0", "linux-x86_64", "Maka-0.3.0-linux-x64.tar.gz", &sha);
        let (manifest_url, sig_url) = manifest_urls_for_exact_version(&info).unwrap();
        assert_eq!(
            manifest_url,
            "https://github.com/apache/maka/releases/download/v0.3.0-incubating/latest.json"
        );
        assert_eq!(
            sig_url,
            "https://github.com/apache/maka/releases/download/v0.3.0-incubating/latest.json.sig"
        );
        let asset = resolve_exact_asset_from_manifest(
            &info,
            &bytes,
            Some(&sig),
            "linux-x86_64",
            &manifest_url,
        )
        .unwrap();
        assert_eq!(
            asset.url,
            "https://github.com/apache/maka/releases/download/v0.3.0-incubating/Maka-0.3.0-linux-x64.tar.gz"
        );
        assert_eq!(asset.sha256, sha);
    }

    #[test]
    fn release_channel_fails_closed_without_public_key() {
        let info = BuildInfo {
            channel: Channel::Release,
            version: "0.3.0".into(),
            repo: "apache/maka".into(),
            public_key: None,
        };
        let (bytes, _) = signed_manifest("0.3.0", "linux-x86_64", "Maka.tar.gz", &"a".repeat(64));
        let err = resolve_exact_asset_from_manifest(
            &info,
            &bytes,
            None,
            "linux-x86_64",
            "https://github.com/apache/maka/releases/download/v0.3.0-incubating/latest.json",
        )
        .unwrap_err();
        assert!(matches!(
            err,
            WslRuntimeError::Update(Error::MissingPublicKey)
        ));
    }

    #[test]
    fn nightly_newer_manifest_requires_windows_update_instead_of_drifting() {
        let info = BuildInfo {
            channel: Channel::Nightly,
            version: "0.3.0-nightly.20261208.1".into(),
            repo: "apache/maka".into(),
            public_key: Some(TEST_PUBLIC_KEY.into()),
        };
        let (bytes, sig) = signed_manifest(
            "0.3.0-nightly.20261209.1",
            "linux-x86_64",
            "Maka-nightly-linux-x64.tar.gz",
            &"b".repeat(64),
        );
        let err = resolve_exact_asset_from_manifest(
            &info,
            &bytes,
            Some(&sig),
            "linux-x86_64",
            "https://github.com/apache/maka/releases/download/nightly/latest.json",
        )
        .unwrap_err();
        assert!(matches!(
            err,
            WslRuntimeError::WindowsUpdateRequired { current, available }
            if current == "0.3.0-nightly.20261208.1" && available == "0.3.0-nightly.20261209.1"
        ));
    }

    #[test]
    fn rejects_tampered_signature() {
        let info = BuildInfo {
            channel: Channel::Release,
            version: "0.3.0".into(),
            repo: "apache/maka".into(),
            public_key: Some(TEST_PUBLIC_KEY.into()),
        };
        let (mut bytes, sig) =
            signed_manifest("0.3.0", "linux-x86_64", "Maka.tar.gz", &"c".repeat(64));
        bytes.push(b' ');
        assert!(
            resolve_exact_asset_from_manifest(
                &info,
                &bytes,
                Some(&sig),
                "linux-x86_64",
                "https://github.com/apache/maka/releases/download/v0.3.0-incubating/latest.json",
            )
            .is_err()
        );
    }

    #[test]
    fn streams_both_maka_and_python_worker_out_of_tar_gz_archive() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("Maka-linux-x64.tar.gz");
        let file = File::create(&archive_path).unwrap();
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = tar::Builder::new(encoder);

        for (name, payload) in [
            ("Maka/maka-desktop-shell", b"desktop-shell-bytes".as_slice()),
            ("Maka/maka", b"#!/bin/sh\necho maka\n".as_slice()),
            (
                "Maka/maka-python-worker",
                b"#!/bin/sh\necho python-worker\n".as_slice(),
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, payload).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();

        let mut maka_out = Vec::new();
        extract_archive_binary_streaming(&archive_path, "maka", &mut maka_out).unwrap();
        assert_eq!(maka_out, b"#!/bin/sh\necho maka\n");

        let mut py_out = Vec::new();
        extract_archive_binary_streaming(&archive_path, "maka-python-worker", &mut py_out).unwrap();
        assert_eq!(py_out, b"#!/bin/sh\necho python-worker\n");
    }
}
