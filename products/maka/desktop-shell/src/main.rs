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

#![cfg_attr(windows, windows_subsystem = "windows")]

//! The Maka desktop: runs the workbench (`maka-workbench`) in a window of
//! its own through NSH's AppKit backend on macOS, its Direct2D backend on
//! Windows and GTK on Linux.
//! `maka desktop` hands it a Root and launcher (`MAKA_HOST_ROOT`,
//! `MAKA_LAUNCHER`, plus optional `MAKA_HOST_ENDPOINT` / `MAKA_HOST_EPOCH`
//! when a caller already admitted a Host). Closing the window hides it behind
//! the tray; Quit detaches this client, and the Host keeps the work it
//! accepted. Opened directly from Finder, the Dock, a shortcut, or a file
//! manager, it connects through `maka host ensure` directly without keeping a
//! `maka desktop` launcher resident.

#[cfg(target_os = "macos")]
mod appkit;
#[cfg(target_os = "macos")]
mod cli;
#[cfg(windows)]
mod direct2d;
#[cfg(target_os = "macos")]
mod permission_application;
#[cfg(target_os = "macos")]
mod permission_window;
#[cfg(target_os = "macos")]
mod screenshot;
#[cfg(windows)]
mod screenshot_windows;
#[cfg(windows)]
use direct2d as backend;
use maka_desktop_shell::window_list;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod bootstrap_snapshot;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod host;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod key_mapping;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod leases;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod placement;
#[cfg(any(target_os = "macos", windows))]
mod realtime;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod relaunch;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod shell;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod ssh_onboarding;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod startup_progress;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod status_items;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod system_metrics;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod updater;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod wsl_stdio;
#[cfg(target_os = "macos")]
use appkit as backend;
#[cfg(target_os = "linux")]
use linux as backend;

use std::{path::PathBuf, process::ExitCode};

const ROOT: &str = "MAKA_HOST_ROOT";
const ENDPOINT: &str = "MAKA_HOST_ENDPOINT";
const EPOCH: &str = "MAKA_HOST_EPOCH";
const LAUNCHER: &str = "MAKA_LAUNCHER";

/// How the desktop connects to the initial Host for its Root.
#[derive(Debug, PartialEq)]
pub(crate) enum TargetHost {
    Connected {
        endpoint: PathBuf,
        epoch: uuid::Uuid,
    },
    Ensure,
}

/// The Root and launcher the desktop runs against, plus an optional already-admitted Host.
#[derive(Debug, PartialEq)]
pub(crate) struct Target {
    pub(crate) root: PathBuf,
    pub(crate) host: TargetHost,
    pub(crate) launcher: PathBuf,
}

impl Target {
    fn from(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<Self, String> {
        let read = |name: &str| {
            var(name)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{name} is not set; start the desktop with `maka desktop`"))
        };
        let absolute = |name: &str| {
            let path = PathBuf::from(read(name)?);
            if path.is_absolute() {
                Ok(path)
            } else {
                Err(format!("{name} is not an absolute path"))
            }
        };
        let root = absolute(ROOT)?;
        let launcher = absolute(LAUNCHER)?;
        let endpoint = var(ENDPOINT).filter(|value| !value.is_empty());
        let epoch = var(EPOCH).filter(|value| !value.is_empty());
        let host = match (endpoint, epoch) {
            (None, None) => TargetHost::Ensure,
            (Some(endpoint), Some(epoch)) => {
                let epoch = epoch
                    .to_str()
                    .and_then(|epoch| epoch.parse().ok())
                    .ok_or_else(|| format!("{EPOCH} is not a UUID: {}", epoch.to_string_lossy()))?;
                TargetHost::Connected {
                    endpoint: PathBuf::from(endpoint),
                    epoch,
                }
            }
            (Some(_), None) => {
                return Err(format!(
                    "{EPOCH} is not set; start the desktop with `maka desktop`"
                ));
            }
            (None, Some(_)) => {
                return Err(format!(
                    "{ENDPOINT} is not set; start the desktop with `maka desktop`"
                ));
            }
        };
        Ok(Self {
            root,
            host,
            launcher,
        })
    }
}

/// What `--help` or `--version` prints, answered before anything can fail;
/// `None` starts the desktop.
fn answer(arguments: impl IntoIterator<Item = std::ffi::OsString>) -> Option<String> {
    let version = format!("maka-desktop-shell {}", env!("CARGO_PKG_VERSION"));
    let mut answer = None;
    for argument in arguments {
        if argument == "--help" || argument == "-h" {
            return Some(format!(
                "{version}\n\nStarted by `maka desktop --root PATH`, which names the Root and \
                 launcher in {ROOT} and {LAUNCHER} (optionally with {ENDPOINT} and {EPOCH}). \
                 Opened without them, it connects directly via `maka host ensure`.{}",
                if cfg!(windows) {
                    " Windows shortcuts can pass desktop options such as --root PATH directly."
                } else {
                    ""
                }
            ));
        }
        if argument == "--version" || argument == "-V" {
            answer = Some(version.clone());
        }
    }
    answer
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    if let Some(exit) = cli::dispatch() {
        return exit;
    }
    #[cfg(target_os = "macos")]
    maka_workbench::desktop_permissions::enable_finite_probe();
    if let Some(text) = answer(std::env::args_os().skip(1)) {
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    match run() {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        Ok(()) if relaunch::launcher_supported() && relaunch::is_restarting() => {
            ExitCode::from(maka_updater::RELAUNCH_DESKTOP)
        }
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            #[cfg(windows)]
            nsh_platform_windows::debug_output(&format!("maka-desktop-shell: {error}"));
            eprintln!("maka-desktop-shell: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn run() -> Result<(), String> {
    #[cfg(unix)]
    maka_host_runtime::ipc::raise_open_file_limit();
    #[cfg(windows)]
    wait_for_restarting_pid()?;

    if [ROOT, ENDPOINT, EPOCH, LAUNCHER]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        #[cfg(windows)]
        {
            let args: Vec<_> = std::env::args_os().skip(1).collect();
            return match direct_root_arg(&args) {
                Some(root) => run_direct(root),
                None => launch(&args),
            };
        }
        #[cfg(not(windows))]
        return run_direct(None);
    }
    let target = Target::from(|name| std::env::var_os(name))?;
    backend::start(target)
}

#[cfg(windows)]
fn wait_for_restarting_pid() -> Result<(), String> {
    let Some(raw) = std::env::var_os(maka_updater::RESTART_WAIT_PID_ENV) else {
        return Ok(());
    };
    // SAFETY: startup consumes the handoff before starting the runtime or UI.
    unsafe { std::env::remove_var(maka_updater::RESTART_WAIT_PID_ENV) };
    let pid = raw
        .to_str()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|pid| *pid != 0)
        .ok_or_else(|| format!("invalid restart PID {raw:?}"))?;
    wait_for_process(pid)
}

#[cfg(windows)]
fn wait_for_process(pid: u32) -> Result<(), String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0,
            WAIT_TIMEOUT,
        },
        System::Threading::{
            GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
    };

    fn created(process: HANDLE) -> std::io::Result<u64> {
        let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: process has query access and all four FILETIME outputs are writable.
        if unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) }
            == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }

    let handle = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_INVALID_PARAMETER | ERROR_ACCESS_DENIED) => {
                nsh_platform_windows::debug_output(&format!(
                    "skipping exited or inaccessible restart PID {pid}: {error}"
                ));
                Ok(())
            }
            _ => Err(format!("cannot open restart PID {pid}: {error}")),
        };
    }
    // SAFETY: OpenProcess returned a new, non-null handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let creation_time = |process| {
        created(process)
            .map_err(|error| format!("checking restart PID {pid} creation time: {error}"))
    };
    // SAFETY: the current process pseudo-handle has query access and is never closed.
    if creation_time(handle.as_raw_handle())? > creation_time(unsafe { GetCurrentProcess() })? {
        nsh_platform_windows::debug_output(&format!("skipping reused restart PID {pid}"));
        return Ok(());
    }
    let timeout = (maka_updater::WAIT_LIMIT_SECS * 1000) as u32;
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), timeout) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => {
            nsh_platform_windows::debug_output(&format!(
                "restart PID {pid} still running after {timeout} ms; continuing to single-instance check"
            ));
            Ok(())
        }
        _ => Err(format!(
            "waiting for restart PID {pid}: {}",
            std::io::Error::last_os_error()
        )),
    }
}

#[cfg(all(test, windows))]
#[test]
fn restart_wait_skips_younger_process_and_consumes_pid() {
    const PROBE: &str = "MAKA_TEST_RESTART_WAIT";
    if std::env::var_os(PROBE).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "restart_wait_skips_younger_process_and_consumes_pid",
            ])
            .env(PROBE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let mut child = std::process::Command::new("cmd.exe")
        .args(["/d", "/q"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // SAFETY: Windows environment mutation is thread-safe; this probe runs in its own process.
    unsafe { std::env::set_var(maka_updater::RESTART_WAIT_PID_ENV, child.id().to_string()) };
    let start = std::time::Instant::now();
    let result = wait_for_restarting_pid();
    let elapsed = start.elapsed();
    let live = child.try_wait();
    drop(child.stdin.take());
    child.wait().unwrap();
    result.unwrap();
    assert!(live.unwrap().is_none());
    assert!(elapsed < std::time::Duration::from_secs(maka_updater::WAIT_LIMIT_SECS));
    assert!(std::env::var_os(maka_updater::RESTART_WAIT_PID_ENV).is_none());
}

/// Resolves `maka` beside `shell`.
/// On macOS, a self-contained `Maka.app` places `maka` right beside
/// `maka-desktop-shell` inside `Contents/MacOS/`; dev/npm layouts place
/// `maka` beside `Maka.app` (4 ancestors up).
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn launcher_path(shell: &std::path::Path) -> Result<PathBuf, String> {
    let binary = if cfg!(windows) { "maka.exe" } else { "maka" };
    if cfg!(target_os = "macos") {
        let bundled = shell.with_file_name(binary);
        if bundled.is_file() {
            return Ok(bundled);
        }
    }
    let levels = if cfg!(target_os = "macos") { 4 } else { 1 };
    shell
        .ancestors()
        .nth(levels)
        .ok_or_else(|| format!("{} is not in a Maka installation", shell.display()))
        .map(|dir| dir.join(binary))
}

/// Per-installation handoff in the user's Library/Caches, isolated from shared temporary directories.
#[cfg(target_os = "macos")]
fn reopen_marker(shell: &std::path::Path) -> Option<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    shell.hash(&mut hash);
    Some(
        std::env::home_dir()?
            .join("Library/Caches")
            .join(format!("org.apache.maka.reopen-{:016x}", hash.finish())),
    )
}

#[cfg(target_os = "macos")]
fn record_settings_reopen(
    marker: &std::path::Path,
    root: &std::path::Path,
    sender: Option<&str>,
) -> std::io::Result<()> {
    use std::io::Write;
    if !matches!(
        sender,
        Some(
            "com.apple.systempreferences"
                | "com.apple.SecurityAgent"
                | "com.apple.UserNotificationCenter"
                | "com.apple.tccd"
        )
    ) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(marker.parent().unwrap())?;
    file.write_all(root.as_os_str().as_encoded_bytes())?;
    file.persist(marker)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn consume_reopen(marker: &std::path::Path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    if !marker.exists() {
        return None;
    }
    let claim = tempfile::NamedTempFile::new_in(marker.parent()?).ok()?;
    // Rename claims the record for exactly one launching process.
    std::fs::rename(marker, claim.path()).ok()?;
    let age = std::fs::metadata(claim.path())
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .ok()?;
    if age > std::time::Duration::from_secs(30) {
        return None;
    }
    let path = PathBuf::from(std::ffi::OsString::from_vec(
        std::fs::read(claim.path()).ok()?,
    ));
    (path.is_absolute() && path.is_dir()).then_some(path)
}

/// Parses direct-launch arguments when they only select `--root` (or pass no
/// options, registered `maka:` deep-link URLs, or Windows COM toast activation
/// `-ToastActivated`, `-Embedding`, `/Embedding`); returns `None` for options
/// like `--wsl` that still forward to `maka desktop`.
#[cfg(windows)]
fn direct_root_arg(args: &[std::ffi::OsString]) -> Option<Option<PathBuf>> {
    let mut root = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            let value = iter.next().filter(|value| !value.is_empty())?;
            if root.replace(PathBuf::from(value)).is_some() {
                return None;
            }
        } else if let Some(value) = arg.to_str().and_then(|s| s.strip_prefix("--root=")) {
            if value.is_empty() || root.replace(PathBuf::from(value)).is_some() {
                return None;
            }
        } else if arg.to_str().is_some_and(|s| {
            s.split_once(':').is_some_and(|(scheme, rest)| {
                scheme.eq_ignore_ascii_case("maka") && !rest.is_empty()
            }) || s.eq_ignore_ascii_case("-ToastActivated")
                || s.eq_ignore_ascii_case("-Embedding")
                || s.eq_ignore_ascii_case("/Embedding")
        }) {
            // Windows URL protocol launches pass the registered `maka:` URI
            // (with any ASCII scheme casing, matching NSH's `linking::matches`),
            // and COM LocalServer32 starts the shell with `-ToastActivated` and
            // `-Embedding` (or `/Embedding`) when clicking a toast while closed.
            continue;
        } else {
            return None;
        }
    }
    Some(root)
}

#[cfg(all(test, windows))]
#[test]
fn direct_root_arg_handles_toast_activation_and_root_options() {
    let os = |items: &[&str]| -> Vec<std::ffi::OsString> {
        items.iter().map(std::ffi::OsString::from).collect()
    };
    assert_eq!(direct_root_arg(&os(&[])), Some(None));
    assert_eq!(direct_root_arg(&os(&["-ToastActivated"])), Some(None));
    assert_eq!(direct_root_arg(&os(&["-toastactivated"])), Some(None));
    assert_eq!(
        direct_root_arg(&os(&["-ToastActivated", "-Embedding"])),
        Some(None)
    );
    assert_eq!(
        direct_root_arg(&os(&["-toastactivated", "/embedding"])),
        Some(None)
    );
    assert_eq!(direct_root_arg(&os(&["-Embedding"])), Some(None));
    assert_eq!(direct_root_arg(&os(&["/Embedding"])), Some(None));
    assert_eq!(
        direct_root_arg(&os(&["--root", r"C:\Maka Root"])),
        Some(Some(PathBuf::from(r"C:\Maka Root")))
    );
    assert_eq!(
        direct_root_arg(&os(&[r"--root=C:\Maka Root"])),
        Some(Some(PathBuf::from(r"C:\Maka Root")))
    );
    assert_eq!(
        direct_root_arg(&os(&[
            "-ToastActivated",
            "-Embedding",
            "--root",
            r"C:\Maka Root"
        ])),
        Some(Some(PathBuf::from(r"C:\Maka Root")))
    );
    assert_eq!(
        direct_root_arg(&os(&["maka://room-invite/v1?token=abc"])),
        Some(None)
    );
    assert_eq!(
        direct_root_arg(&os(&["MAKA://room-invite/v1?token=abc"])),
        Some(None)
    );
    assert_eq!(
        direct_root_arg(&os(&["Maka://open/session/123"])),
        Some(None)
    );
    assert_eq!(direct_root_arg(&os(&["maka:open/session/123"])), Some(None));
    assert_eq!(direct_root_arg(&os(&["maka:"])), None);
    assert_eq!(direct_root_arg(&os(&["https://example.com"])), None);
    assert_eq!(direct_root_arg(&os(&["--root", ""])), None);
    assert_eq!(direct_root_arg(&os(&["--root="])), None);
    assert_eq!(direct_root_arg(&os(&["--root", "a", "--root", "b"])), None);
    assert_eq!(direct_root_arg(&os(&["--wsl", "Ubuntu"])), None);
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn default_root() -> Result<PathBuf, String> {
    #[cfg(unix)]
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "home directory unavailable; select --root".to_owned())?;
    #[cfg(windows)]
    let home = maka_sandbox::account_home().map_err(|error| error.to_string())?;
    Ok(home.join(".maka/application/host"))
}

/// Connects directly through `maka host ensure` without keeping a `maka desktop`
/// launcher resident.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn run_direct(explicit_root: Option<PathBuf>) -> Result<(), String> {
    let shell = std::env::current_exe()
        .and_then(|shell| shell.canonicalize())
        .map_err(|error| error.to_string())?;
    let launcher = launcher_path(&shell)?;
    let restarted_root = std::env::var_os(maka_updater::RESTART_ROOT_ENV)
        .filter(|root| !root.is_empty())
        .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let restarted_root =
        restarted_root.or_else(|| reopen_marker(&shell).and_then(|marker| consume_reopen(&marker)));
    let root = match explicit_root.or(restarted_root) {
        Some(root) => root,
        None => default_root()?,
    };
    let root = std::path::absolute(&root).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    let login_path = if ["TERM", "COLORTERM"]
        .into_iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        None
    } else {
        maka_process::login_path::resolve()
    };
    // SAFETY: still single-threaded before Tokio or UI backend startup;
    // login_path::resolve runs synchronously without spawning threads.
    unsafe {
        std::env::remove_var(maka_updater::RESTART_ROOT_ENV);
        #[cfg(not(windows))]
        std::env::remove_var(maka_updater::RESTART_WAIT_PID_ENV);
        #[cfg(unix)]
        if let Some(path) = login_path {
            std::env::set_var("PATH", path);
        }
    }
    #[cfg(unix)]
    {
        let exe = shell.clone();
        let path_env = std::env::var_os("PATH");
        let _ = std::thread::Builder::new()
            .name("maka-cli-path".into())
            .spawn(move || {
                maka_updater::cli_path::ensure_for_executable(&exe, path_env.as_deref());
            });
    }
    relaunch::enable_direct_relaunch();
    backend::start(Target {
        root: root.clone(),
        host: TargetHost::Ensure,
        launcher,
    })?;
    if relaunch::is_restarting() {
        maka_updater::spawn_restarted_desktop(&shell, Some(&root))
            .map_err(|error| format!("relaunching desktop: {error}"))?;
    }
    Ok(())
}

/// Forwards Windows shortcut options (such as `--wsl`) to `maka.exe desktop`.
#[cfg(windows)]
fn launch(args: &[std::ffi::OsString]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let shell = std::env::current_exe()
        .and_then(|shell| shell.canonicalize())
        .map_err(|error| error.to_string())?;
    let launcher = launcher_path(&shell)?;
    let mut command = std::process::Command::new(&launcher);
    command
        .arg("desktop")
        .args(args)
        .env_remove(maka_updater::RESTART_ROOT_ENV)
        .env_remove(maka_updater::RESTART_WAIT_PID_ENV)
        .creation_flags(CREATE_NO_WINDOW);
    command
        .spawn()
        .map(drop)
        .map_err(|error| format!("{}: {error}", launcher.display()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn run() -> Result<(), String> {
    Err("the desktop runs on macOS, Windows and Linux".into())
}

// Unix paths: on Windows an absolute Root also names a drive.
