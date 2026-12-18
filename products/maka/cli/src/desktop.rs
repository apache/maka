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

use maka_host_runtime::HostError;
use std::{path::PathBuf, process::ExitCode};
#[cfg(not(target_os = "macos"))]
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
mod disclaimed;

/// The shell beside this launcher. macOS shows a process with the name and icon
/// of the bundle its executable is in, so there it runs from inside `Maka.app`.
pub(crate) const SHELL: &str = if cfg!(target_os = "macos") {
    "Maka.app/Contents/MacOS/maka-desktop-shell"
} else if cfg!(windows) {
    "maka-desktop-shell.exe"
} else {
    "maka-desktop-shell"
};

#[derive(clap::Args)]
#[command(version)]
pub(super) struct Args {
    /// Business Host Root to initialize or reopen (default: ~/.maka/application/host).
    #[arg(long)]
    root: Option<PathBuf>,
    /// Open the desktop window directly focused on this WSL distribution.
    #[cfg(windows)]
    #[arg(long)]
    wsl: Option<String>,
    /// Optional dev override: absolute Linux path to the WSL Maka executable
    /// (applies on cold desktop launch only).
    #[cfg(windows)]
    #[arg(long, requires = "wsl")]
    wsl_maka: Option<String>,
    /// Optional dev override: absolute Linux path to the WSL Host Root.
    #[cfg(windows)]
    #[arg(long, requires = "wsl")]
    wsl_root: Option<String>,
}

impl Args {
    pub(super) async fn run(self) -> Result<ExitCode, HostError> {
        let stop = CancellationToken::new();
        #[cfg(windows)]
        crate::windows::detach_private_desktop_console()?;
        let _signals = crate::signals::watch(stop.clone())?;
        #[cfg(target_os = "linux")]
        if let Some(code) = Self::try_forward_from_wsl(self.root.as_deref(), &stop).await? {
            return Ok(ExitCode::from(code as u8));
        }
        #[cfg(windows)]
        let wsl_env = {
            if let Some(maka) = &self.wsl_maka
                && !maka.starts_with('/')
            {
                return Err("--wsl-maka must be an absolute Linux path".into());
            }
            if let Some(root) = &self.wsl_root
                && !root.starts_with('/')
            {
                return Err("--wsl-root must be an absolute Linux path".into());
            }
            WslLaunchEnv {
                distro: self.wsl,
                maka: self.wsl_maka,
                root: self.wsl_root,
            }
        };
        #[cfg(not(windows))]
        let wsl_env = ();
        let root = crate::application::root_path(self.root)?;
        match std::fs::metadata(&root) {
            Ok(meta) if !meta.is_dir() => {
                // Reuse create_dir_all's error format to reject a non-directory root before spawning the shell.
                std::fs::create_dir_all(&root)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
                return Err(error.into());
            }
            _ => {}
        }
        #[cfg(windows)]
        let wsl_isolated_root = wsl_env.root.is_some();
        #[cfg(not(windows))]
        let wsl_isolated_root = false;
        if !wsl_isolated_root
            && std::env::var_os("MAKA_DISABLE_BROWSER_EXT_AUTOREGISTER").is_none()
            && crate::application::root_path(None).ok().as_deref() == Some(root.as_path())
        {
            maka_computer_use::extension_browser_host::sync_official_registration_in_background();
        }
        let code = Self::launch(&root, &stop, &wsl_env).await?;
        #[cfg(target_os = "macos")]
        let code = {
            let mut code = code;
            while code == i32::from(maka_updater::RELAUNCH_DESKTOP) {
                if stop.is_cancelled() {
                    code = 0;
                    break;
                }
                code = Self::launch(&root, &stop, &wsl_env).await?;
            }
            code
        };
        #[cfg(windows)]
        std::process::exit(code);
        #[cfg(unix)]
        Ok(ExitCode::from(code as u8))
    }

    #[cfg(target_os = "linux")]
    async fn try_forward_from_wsl(
        explicit_root: Option<&std::path::Path>,
        stop: &CancellationToken,
    ) -> Result<Option<i32>, HostError> {
        if std::env::var("MAKA_WSL_FORCE_LINUX_SHELL")
            .ok()
            .is_some_and(|v| !v.is_empty() && v != "0")
        {
            return Ok(None);
        }
        let is_wsl = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .ok()
            .is_some_and(|s| s.to_ascii_lowercase().contains("microsoft"));
        if !is_wsl {
            return Ok(None);
        }
        let Some(distro) = std::env::var("WSL_DISTRO_NAME")
            .ok()
            .filter(|v| !v.trim().is_empty())
        else {
            return Ok(None);
        };
        let Some(windows_exe) = find_windows_maka_in_wsl() else {
            return Ok(None);
        };
        let mut cmd = Command::new(&windows_exe);
        cmd.args(["desktop", "--wsl", &distro]);
        if let Some(root) = explicit_root {
            let abs = std::path::absolute(root)?;
            let abs_str = abs
                .to_str()
                .ok_or_else(|| HostError::from("--root must be valid UTF-8 for WSL forwarding"))?;
            cmd.args(["--wsl-root", abs_str]);
        }
        let mut child = cmd
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("{}: {error}", windows_exe.display()))?;
        let waited = tokio::select! {
            status = child.wait() => status,
            _ = stop.cancelled() => {
                let _ = child.kill().await;
                return Ok(Some(0));
            }
        };
        let status = waited?;
        Ok(Some(status.code().unwrap_or(1)))
    }

    async fn launch(
        root: &std::path::Path,
        stop: &CancellationToken,
        #[cfg(windows)] wsl_env: &WslLaunchEnv,
        #[cfg(not(windows))] _wsl_env: &(),
    ) -> Result<i32, HostError> {
        if stop.is_cancelled() {
            return Ok(0);
        }
        let launcher = std::env::current_exe()?.canonicalize()?;
        let executable = desktop_shell_path(&launcher);
        let root = std::path::absolute(root)?;
        #[cfg(target_os = "macos")]
        let child = {
            let variables: [(&str, Option<&std::ffi::OsStr>); 5] = [
                (
                    maka_updater::RELAUNCH_SUPPORTED_ENV,
                    Some(std::ffi::OsStr::new("1")),
                ),
                ("MAKA_HOST_ROOT", Some(root.as_ref())),
                ("MAKA_HOST_ENDPOINT", None),
                ("MAKA_HOST_EPOCH", None),
                ("MAKA_LAUNCHER", Some(launcher.as_ref())),
            ];
            disclaimed::Shell::spawn(&executable, &variables)
        };
        #[cfg(not(target_os = "macos"))]
        let child = {
            let mut command = Command::new(&executable);
            command
                .env("MAKA_HOST_ROOT", &root)
                .env("MAKA_LAUNCHER", &launcher)
                .env_remove("MAKA_HOST_ENDPOINT")
                .env_remove("MAKA_HOST_EPOCH")
                .kill_on_drop(true);
            #[cfg(windows)]
            {
                if let Some(distro) = &wsl_env.distro {
                    command.env("MAKA_DESKTOP_WSL_DISTRO", distro);
                    // Also forward --wsl on argv so NSH single-instance activation
                    // relays the requested distro to an already-running Windows window.
                    command.args(["--wsl", distro]);
                } else {
                    command.env_remove("MAKA_DESKTOP_WSL_DISTRO");
                }
                if let Some(maka) = &wsl_env.maka {
                    command.env("MAKA_DESKTOP_WSL_MAKA", maka);
                } else {
                    command.env_remove("MAKA_DESKTOP_WSL_MAKA");
                }
                if let Some(wsl_root) = &wsl_env.root {
                    command.env("MAKA_DESKTOP_WSL_ROOT", wsl_root);
                    command.env("MAKA_DISABLE_BROWSER_EXT_AUTOREGISTER", "1");
                    command.args(["--wsl-root", wsl_root]);
                } else {
                    command.env_remove("MAKA_DESKTOP_WSL_ROOT");
                }
            }
            command.spawn()
        };
        let mut child = child.map_err(|error| format!("{}: {error}", executable.display()))?;
        let waited = tokio::select! {
            status = child.wait() => status,
            _ = stop.cancelled() => {
                // Stop and reap only the shell admitted by this launcher.
                child.kill().await?;
                return Ok(0);
            }
        };
        let status = match waited {
            Ok(status) => status,
            Err(error) => {
                if let Err(cleanup) = child.kill().await {
                    return Err(format!("desktop wait: {error}; child cleanup: {cleanup}").into());
                }
                return Err(error.into());
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            Ok(status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
        }
        #[cfg(windows)]
        {
            Ok(status.code().unwrap_or(1))
        }
    }
}

#[cfg(windows)]
struct WslLaunchEnv {
    distro: Option<String>,
    maka: Option<String>,
    root: Option<String>,
}

#[cfg(target_os = "linux")]
fn find_windows_maka_in_wsl() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("MAKA_CUA_WINDOWS_EXECUTABLE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        && explicit.is_file()
    {
        return Some(explicit);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("maka.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolves `maka-desktop-shell` beside `launcher`.
/// On macOS, a self-contained `Maka.app` places `maka` right beside
/// `maka-desktop-shell` inside `Contents/MacOS/`; dev/npm layouts place
/// `Maka.app` next to `maka`.
fn desktop_shell_path(launcher: &std::path::Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    if maka_updater::app_bundle(launcher).is_some() {
        return launcher.with_file_name("maka-desktop-shell");
    }
    launcher.with_file_name(SHELL)
}

/// The staged app owns the UI. Plain Cargo builds produce a sibling executable.
#[cfg(target_os = "macos")]
pub(super) fn exec_shell(
    mode: &str,
    options: &[(&str, Option<&std::ffi::OsStr>)],
    flags: &[(&str, bool)],
) -> Result<(), HostError> {
    use std::os::unix::process::CommandExt;

    let launcher = std::env::current_exe()?.canonicalize()?;
    let bundled = desktop_shell_path(&launcher);
    let shell = if bundled.try_exists()? {
        bundled
    } else {
        launcher.with_file_name("maka-desktop-shell")
    };
    let mut command = std::process::Command::new(&shell);
    command.arg(mode).env("MAKA_LAUNCHER", launcher);
    for &(name, value) in options {
        if let Some(value) = value {
            // Keep leading dashes and non-UTF-8 path bytes in the option's value.
            let mut argument = std::ffi::OsString::from(name);
            argument.push("=");
            argument.push(value);
            command.arg(argument);
        }
    }
    for &(name, enabled) in flags {
        if enabled {
            command.arg(name);
        }
    }
    let error = command.exec();
    Err(format!("{}: {error}", shell.display()).into())
}
