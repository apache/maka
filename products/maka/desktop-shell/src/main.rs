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
//! `maka desktop` starts it for the Host it admitted, named by
//! `MAKA_HOST_ROOT`, `MAKA_HOST_ENDPOINT` and
//! `MAKA_HOST_EPOCH`. Closing the window hides it behind the tray; Quit
//! detaches this client, and the Host keeps the work it accepted. If that Host
//! stops, the AppKit or Linux window connects to the Root's next Host, which the launcher named by
//! `MAKA_LAUNCHER` starts, and loads the workbench again. Opened directly,
//! from Finder, the Dock or a file manager, it runs `maka desktop` beside it.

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
#[cfg(target_os = "macos")]
mod window_list;
#[cfg(windows)]
use direct2d as backend;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod host;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(unix)]
mod login_path;
#[cfg(target_os = "linux")]
mod placement;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod shell;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod updater;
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

#[cfg(all(test, windows))]
mod windows_icon_test {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn FindResourceW(module: *mut c_void, name: *const u16, kind: *const u16) -> *mut c_void;
    }

    #[test]
    fn executable_contains_application_icon() {
        // SAFETY: null selects the current module; MAKEINTRESOURCE values 1
        // and 14 select the application icon group without dereferencing them.
        let icon = unsafe {
            FindResourceW(
                GetModuleHandleW(std::ptr::null()),
                1usize as _,
                14usize as _,
            )
        };
        assert!(
            !icon.is_null(),
            "desktop executable has no application icon"
        );
    }
}

/// The Host `maka desktop` admitted: its Root, its endpoint and the epoch the
/// connection must find there, and the launcher that starts the Root's Host.
#[derive(Debug, PartialEq)]
struct Target {
    root: PathBuf,
    endpoint: PathBuf,
    epoch: uuid::Uuid,
    #[cfg(not(windows))]
    launcher: PathBuf,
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
        let endpoint = PathBuf::from(read(ENDPOINT)?);
        let epoch = read(EPOCH)?;
        let epoch = epoch
            .to_str()
            .and_then(|epoch| epoch.parse().ok())
            .ok_or_else(|| format!("{EPOCH} is not a UUID: {}", epoch.to_string_lossy()))?;
        Ok(Self {
            root,
            endpoint,
            epoch,
            #[cfg(not(windows))]
            launcher: absolute(LAUNCHER)?,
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
                "{version}\n\nStarted by `maka desktop --root PATH`, which names the Host in \
                 {ROOT}, {ENDPOINT} and {EPOCH}, and itself in {LAUNCHER}. Opened \
                 without them, it runs `maka desktop` beside it.{}",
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
    if let Some(text) = answer(std::env::args_os().skip(1)) {
        println!("{text}");
        return ExitCode::SUCCESS;
    }
    match run() {
        #[cfg(target_os = "macos")]
        Ok(()) if appkit::relaunch::RESTARTING.load(std::sync::atomic::Ordering::Acquire) => {
            ExitCode::from(maka_updater::RELAUNCH_DESKTOP)
        }
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("maka-desktop-shell: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn run() -> Result<(), String> {
    wait_for_restarting_pid();
    #[cfg(windows)]
    if let Some(distro) = std::env::var_os("MAKA_DESKTOP_WSL_DISTRO") {
        return wsl_stdio::Target::from_env(distro)?.run();
    }
    if [ROOT, ENDPOINT, EPOCH, LAUNCHER]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        return launch();
    }
    let target = Target::from(|name| std::env::var_os(name))?;
    backend::start(target)
}

#[cfg(windows)]
fn wait_for_restarting_pid() {
    use std::ffi::c_void;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_MS: u32 = 15_000;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    let Some(raw) = std::env::var_os(maka_updater::RESTART_WAIT_PID_ENV) else {
        return;
    };
    if let Ok(pid) = raw.to_string_lossy().trim().parse::<u32>() {
        // SAFETY: OpenProcess/WaitForSingleObject/CloseHandle operate on an OS
        // handle checked for null before waiting and closed immediately after.
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, pid);
            if !handle.is_null() {
                WaitForSingleObject(handle, WAIT_MS);
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(all(unix, any(target_os = "linux", target_os = "macos")))]
fn wait_for_restarting_pid() {}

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

/// Runs `maka desktop` from the directory the launcher stages the shell in,
/// forwarding Windows shortcut arguments or defaulting to the restarted Root.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn launch() -> Result<(), String> {
    let shell = std::env::current_exe()
        .and_then(|shell| shell.canonicalize())
        .map_err(|error| error.to_string())?;
    let launcher = launcher_path(&shell)?;
    let mut command = std::process::Command::new(&launcher);
    command.arg("desktop");
    #[cfg(windows)]
    command.args(std::env::args_os().skip(1));
    let root = std::env::var_os(maka_updater::RESTART_ROOT_ENV).filter(|root| !root.is_empty());
    #[cfg(target_os = "macos")]
    let root = root.or(reopen_marker(&shell)
        .and_then(|marker| consume_reopen(&marker))
        .map(PathBuf::into_os_string));
    if command.get_args().len() == 1
        && let Some(root) = root
    {
        command.arg("--root").arg(root);
    }
    command
        .env_remove(maka_updater::RESTART_ROOT_ENV)
        .env_remove(maka_updater::RESTART_WAIT_PID_ENV);
    #[cfg(unix)]
    if let Some(path) = login_path::resolve() {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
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
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{collections::HashMap, ffi::OsString};

    #[test]
    fn help_and_version_answer_without_a_host() {
        let answer = |arguments: &[&str]| answer(arguments.iter().map(OsString::from));
        let version = format!("maka-desktop-shell {}", env!("CARGO_PKG_VERSION"));
        assert_eq!(answer(&["--version"]), Some(version.clone()));
        assert_eq!(answer(&["-V"]), Some(version.clone()));
        let help = answer(&["--version", "-h"]).unwrap();
        assert!(help.starts_with(&format!("{version}\n\n")), "{help}");
        assert!(help.contains("maka desktop --root PATH"), "{help}");
        assert_eq!(answer(&[]), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn settings_reopen_is_scoped_to_quit_origin_and_consumed_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let marker = dir.path().join("handoff");
        std::fs::create_dir(&root).unwrap();
        for sender in [None, Some("com.apple.dock")] {
            record_settings_reopen(&marker, &root, sender).unwrap();
            assert_eq!(consume_reopen(&marker), None);
        }
        let settings = Some("com.apple.systempreferences");
        record_settings_reopen(&marker, &root, settings).unwrap();
        assert_eq!(consume_reopen(&marker), Some(root.clone()));
        assert_eq!(consume_reopen(&marker), None);
        record_settings_reopen(&marker, &root, settings).unwrap();
        std::fs::File::open(&marker)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(31))
            .unwrap();
        assert_eq!(consume_reopen(&marker), None);
        record_settings_reopen(&marker, &root, settings).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(consume_reopen(&marker), None);
        assert!(!marker.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn launcher_path_prefers_self_contained_bundle_and_falls_back_to_sibling_layout() {
        let dir = std::env::temp_dir().join(format!("maka-launcher-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let macos = dir.join("Maka.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let shell = macos.join("maka-desktop-shell");
        std::fs::write(&shell, b"shell").unwrap();

        // Sibling layout (dev / npm): Maka.app beside maka.
        assert_eq!(launcher_path(&shell).unwrap(), dir.join("maka"));

        // Self-contained bundle: maka sits right beside maka-desktop-shell inside Contents/MacOS.
        let bundled = macos.join("maka");
        std::fs::write(&bundled, b"cli").unwrap();
        assert_eq!(launcher_path(&shell).unwrap(), bundled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn target(vars: &[(&str, &str)]) -> Result<Target, String> {
        let vars: HashMap<_, _> = vars
            .iter()
            .map(|(name, value)| (name.to_string(), OsString::from(value)))
            .collect();
        Target::from(|name| vars.get(name).cloned())
    }

    #[test]
    fn the_target_is_the_root_endpoint_and_epoch_the_launcher_names() {
        let epoch = "8f1d3c0e-2a4b-4c6d-8e0f-1a2b3c4d5e6f";
        let complete = [
            (ROOT, "/hosts/main"),
            (ENDPOINT, "/run/maka/host.sock"),
            (EPOCH, epoch),
            (LAUNCHER, "/opt/maka/maka"),
        ];
        assert_eq!(
            target(&complete),
            Ok(Target {
                root: "/hosts/main".into(),
                endpoint: "/run/maka/host.sock".into(),
                epoch: epoch.parse().unwrap(),
                launcher: "/opt/maka/maka".into(),
            })
        );
        for missing in [ROOT, ENDPOINT, EPOCH, LAUNCHER] {
            let vars: Vec<_> = complete
                .iter()
                .copied()
                .filter(|(name, _)| *name != missing)
                .collect();
            let error = target(&vars).unwrap_err();
            assert!(
                error.starts_with(&format!("{missing} is not set")),
                "{error}"
            );
        }
        for relative in [ROOT, LAUNCHER] {
            let vars: Vec<_> = complete
                .iter()
                .map(|&(name, value)| (name, if name == relative { "maka" } else { value }))
                .collect();
            assert_eq!(
                target(&vars),
                Err(format!("{relative} is not an absolute path"))
            );
        }
        let latest = [
            (ROOT, "/hosts/main"),
            (ENDPOINT, "/sock"),
            (EPOCH, "latest"),
            (LAUNCHER, "/opt/maka/maka"),
        ];
        assert_eq!(
            target(&latest),
            Err(format!("{EPOCH} is not a UUID: latest"))
        );
    }
}
