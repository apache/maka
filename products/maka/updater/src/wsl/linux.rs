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

use super::{
    BuildInfo, Channel, ProvisionedWslRuntime, WslProvisionEvent, WslRuntimeError,
    download_verified_archive, extract_archive_binary_streaming, resolve_exact_platform_asset,
};
#[cfg(windows)]
use maka_wsl_bridge::bootstrap::RUNTIME_DIR_REL;
use maka_wsl_bridge::bootstrap::{
    CLEANUP_STAGE_SCRIPT, COMMIT_STAGE_SCRIPT, DEFAULT_HOST_ROOT_REL, MAX_CACHED_VERSIONS,
    PROBE_SCRIPT, ROOT_MARKER_FILE, RUNTIME_BINARIES, RuntimeProbe, SSH_RUNTIME_DIR_REL,
    STAGE_BINARY_SCRIPT, StaticBootstrapSettings, parse_probe_output, validate_sha256,
    validate_stage_segment, validate_version_segment,
};
use maka_wsl_bridge::distro::WslArch;
#[cfg(windows)]
use maka_wsl_bridge::distro::{WslLaunchEnv, decode_wsl_output};
use std::{fmt, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt as _, process::Command};

type CommandFactory<'a> = &'a (dyn Fn(&[&str]) -> Command + Sync);

#[derive(Clone, Copy)]
pub(crate) enum Target<'a> {
    #[cfg(windows)]
    Wsl(&'a str),
    Ssh(CommandFactory<'a>),
}

impl<'a> Target<'a> {
    pub(super) fn platform_key(self, arch: WslArch) -> &'static str {
        match self {
            #[cfg(windows)]
            Self::Wsl(_) => arch.platform_key(),
            Self::Ssh(_) => match arch {
                WslArch::X86_64 => "linux-x86_64-headless",
                WslArch::Aarch64 => "linux-aarch64-headless",
            },
        }
    }

    fn runtime_dir(self) -> &'static str {
        match self {
            #[cfg(windows)]
            Self::Wsl(_) => RUNTIME_DIR_REL,
            Self::Ssh(_) => SSH_RUNTIME_DIR_REL,
        }
    }

    fn dev_executable(self) -> Result<String, WslRuntimeError> {
        let (env, error) = match self {
            #[cfg(windows)]
            Self::Wsl(_) => (
                super::DEV_WSL_EXECUTABLE_ENV,
                WslRuntimeError::DevExecutableMissing,
            ),
            Self::Ssh(_) => (
                crate::ssh::DEV_SSH_EXECUTABLE_ENV,
                WslRuntimeError::SshDevExecutableMissing,
            ),
        };
        std::env::var(env)
            .ok()
            .filter(|v| v.starts_with('/'))
            .ok_or(error)
    }

    async fn resolve(self) -> Result<Launch<'a>, WslRuntimeError> {
        match self {
            #[cfg(windows)]
            Self::Wsl(distro) => Ok(Launch::Wsl {
                distro,
                env: WslLaunchEnv::resolve()
                    .await
                    .map_err(WslRuntimeError::Process)?,
            }),
            Self::Ssh(command) => Ok(Launch::Ssh(command)),
        }
    }

    fn decode(self, output: &[u8]) -> String {
        match self {
            #[cfg(windows)]
            Self::Wsl(_) => decode_wsl_output(output),
            Self::Ssh(_) => String::from_utf8_lossy(output).into_owned(),
        }
    }
}

impl fmt::Display for Target<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(windows)]
            Self::Wsl(distro) => write!(f, "WSL distro {distro}"),
            Self::Ssh(_) => f.write_str("SSH host"),
        }
    }
}

enum Launch<'a> {
    #[cfg(windows)]
    Wsl {
        distro: &'a str,
        env: WslLaunchEnv,
    },
    Ssh(CommandFactory<'a>),
}

impl Launch<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = match self {
            #[cfg(windows)]
            Self::Wsl { distro, env } => {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                // GUI launchers can inherit a Windows working directory unusable by DrvFs.
                let mut cmd = env.tokio_command();
                cmd.args(["--distribution", distro, "--cd", "~", "--exec"])
                    .args(args)
                    .creation_flags(CREATE_NO_WINDOW);
                cmd
            }
            Self::Ssh(command) => command(args),
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }
}

pub(crate) async fn probe_runtime(
    target: Target<'_>,
    version: &str,
    custom_root: Option<&str>,
    expected_sha: Option<&str>,
) -> Result<RuntimeProbe, WslRuntimeError> {
    validate_version_segment(version).map_err(WslRuntimeError::Process)?;
    if let Some(root) = custom_root
        && !root.starts_with('/')
    {
        return Err(WslRuntimeError::Process(format!(
            "{target} root must be an absolute Linux path: {root}"
        )));
    }
    if let Some(sha) = expected_sha {
        validate_sha256(sha).map_err(WslRuntimeError::Process)?;
    }
    let ssh_probe;
    let script = match target {
        #[cfg(windows)]
        Target::Wsl(_) => PROBE_SCRIPT,
        Target::Ssh(_) => {
            ssh_probe = format!(
                r#"if [ "$(uname -s)" != Linux ]; then
  echo 'SSH host must run Linux' >&2
  exit 1
fi
{PROBE_SCRIPT}"#
            );
            &ssh_probe
        }
    };
    let output = tokio::time::timeout(Duration::from_secs(15), async {
        target
            .resolve()
            .await?
            .command(&[
                "sh",
                "-c",
                script,
                "--",
                version,
                ROOT_MARKER_FILE,
                custom_root.unwrap_or(""),
                expected_sha.unwrap_or(""),
                target.runtime_dir(),
                DEFAULT_HOST_ROOT_REL,
            ])
            .output()
            .await
            .map_err(WslRuntimeError::from)
    })
    .await
    .map_err(|_| WslRuntimeError::Process(format!("timed out probing {target}")))??;
    if !output.status.success() {
        let stderr = target.decode(&output.stderr);
        return Err(WslRuntimeError::Process(format!(
            "probe failed in {target} ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let stdout = target.decode(&output.stdout);
    parse_probe_output(&stdout, version, target.runtime_dir()).map_err(WslRuntimeError::Process)
}

pub(crate) async fn provision_runtime<F>(
    target: Target<'_>,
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
    let explicit = match override_executable {
        Some(path) if path.starts_with('/') => Some(path.to_owned()),
        Some(path) => {
            return Err(WslRuntimeError::Process(format!(
                "Linux executable override must be an absolute Linux path: {path}"
            )));
        }
        None if info.channel == Channel::Dev => Some(target.dev_executable()?),
        None => None,
    };
    let probe = probe_runtime(target, &info.version, override_root, None).await?;
    if let Some(executable) = explicit.or(probe.cached_executable) {
        return Ok(ProvisionedWslRuntime {
            executable,
            default_root: probe.default_root,
            root_initialized: probe.root_initialized,
            downloaded: false,
        });
    }

    let asset = resolve_exact_platform_asset(info, target.platform_key(probe.arch), policy).await?;
    tokio::fs::create_dir_all(cache_dir).await?;
    let archive_path = cache_dir.join(format!(
        ".maka-linux-{}-{}.tar.gz",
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
        install_runtime_from_archive(target, &asset.version, &asset.sha256, &archive_path).await;

    let _ = tokio::fs::remove_file(&archive_path).await;
    let executable = install_result?;

    Ok(ProvisionedWslRuntime {
        executable,
        default_root: probe.default_root,
        root_initialized: probe.root_initialized,
        downloaded: true,
    })
}

async fn install_runtime_from_archive(
    target: Target<'_>,
    version: &str,
    sha256: &str,
    archive_path: &Path,
) -> Result<String, WslRuntimeError> {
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
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "Linux installer stdin closed",
                )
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

    let launch = tokio::time::timeout(COMMIT_TIMEOUT, target.resolve())
        .await
        .map_err(|_| {
            WslRuntimeError::Process(format!(
                "timed out resolving launch environment for {target}"
            ))
        })??;
    let runtime_dir = target.runtime_dir();

    let cleanup_stage = || {
        let mut cmd = launch.command(&[
            "sh",
            "-c",
            CLEANUP_STAGE_SCRIPT,
            "--",
            &stage_id,
            runtime_dir,
        ]);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        async move {
            let _ = tokio::time::timeout(CLEANUP_TIMEOUT, cmd.status()).await;
        }
    };

    for &binary_name in RUNTIME_BINARIES {
        validate_stage_segment(binary_name).map_err(WslRuntimeError::Process)?;
        let stage_res: Result<(), WslRuntimeError> =
            match tokio::time::timeout(STAGE_TIMEOUT, async {
                let mut child = launch
                    .command(&[
                        "sh",
                        "-c",
                        STAGE_BINARY_SCRIPT,
                        "--",
                        &stage_id,
                        binary_name,
                        runtime_dir,
                    ])
                    .stdin(Stdio::piped())
                    .spawn()?;
                let mut stdin = child.stdin.take().ok_or_else(|| {
                    WslRuntimeError::Process("missing piped stdin for Linux installer".into())
                })?;

                let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
                let archive_owned = archive_path.to_path_buf();
                let extract_task = tokio::task::spawn_blocking(move || {
                    let mut writer = ChannelWriter(tx);
                    extract_archive_binary_streaming(&archive_owned, binary_name, &mut writer)
                });

                let write = async move {
                    while let Some(chunk) = rx.recv().await {
                        stdin.write_all(&chunk).await?;
                    }
                    stdin.shutdown().await
                };
                let (write_res, output) = tokio::join!(write, child.wait_with_output());
                let output = output?;
                let extract_res = extract_task.await.map_err(|e| {
                    WslRuntimeError::Process(format!("Linux archive extraction task failed: {e}"))
                })?;
                if !output.status.success() {
                    let stderr = target.decode(&output.stderr);
                    return Err(WslRuntimeError::Process(format!(
                        "staging Linux {binary_name} into {target} failed ({}): {}",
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
                    "timed out staging Linux {binary_name} into {target}"
                ))),
            };

        if let Err(err) = stage_res {
            cleanup_stage().await;
            return Err(err);
        }
    }

    let mut commit_cmd = launch.command(&[
        "sh",
        "-c",
        COMMIT_STAGE_SCRIPT,
        "--",
        &stage_id,
        version,
        sha256,
        &MAX_CACHED_VERSIONS.to_string(),
        runtime_dir,
    ]);
    let output = match tokio::time::timeout(COMMIT_TIMEOUT, commit_cmd.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(err)) => {
            cleanup_stage().await;
            return Err(err.into());
        }
        Err(_) => {
            cleanup_stage().await;
            return Err(WslRuntimeError::Process(format!(
                "timed out publishing Linux runtime in {target}"
            )));
        }
    };
    if !output.status.success() {
        cleanup_stage().await;
        let stderr = target.decode(&output.stderr);
        return Err(WslRuntimeError::Process(format!(
            "publishing Linux runtime in {target} failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    let installed = target.decode(&output.stdout).trim().to_owned();
    if !installed.starts_with('/') {
        return Err(WslRuntimeError::Process(format!(
            "unexpected Linux installed executable path: {installed}"
        )));
    }
    Ok(installed)
}

pub(crate) async fn bootstrap_root(
    target: Target<'_>,
    executable: &str,
    root: &str,
    settings: &StaticBootstrapSettings,
) -> Result<(), WslRuntimeError> {
    if !executable.starts_with('/') || !root.starts_with('/') {
        return Err(WslRuntimeError::Process(
            "Linux executable and root must be absolute Linux paths".into(),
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

    let output = tokio::time::timeout(Duration::from_secs(30), async {
        let launch = target.resolve().await?;
        let mut args = vec![executable, "host", "init", "--root", root];
        if payload.is_some() {
            args.push("--settings-stdin");
        }
        let mut cmd = launch.command(&args);
        let Some(payload) = payload else {
            return cmd.output().await.map_err(WslRuntimeError::from);
        };
        let mut child = cmd.stdin(Stdio::piped()).spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| WslRuntimeError::Process("missing stdin for host init".into()))?;
        let write = async move {
            stdin.write_all(&payload).await?;
            stdin.shutdown().await
        };
        let (write_res, output) = tokio::join!(write, child.wait_with_output());
        let output = output?;
        if output.status.success() {
            write_res?;
        }
        Ok(output)
    })
    .await
    .map_err(|_| WslRuntimeError::Process(format!("timed out initializing root in {target}")))??;

    if !output.status.success() {
        let stderr = target.decode(&output.stderr);
        return Err(WslRuntimeError::Process(format!(
            "host init failed in {target} ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(())
}
