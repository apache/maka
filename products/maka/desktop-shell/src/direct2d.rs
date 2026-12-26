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

//! The Windows workbench in a Direct2D window, hosting the local Windows Root
//! and any WSL2 Roots attached through `FleetClient`.

use crate::{
    host::{self, Connection, Root},
    shell::{APP_ID, MIN_SIZE, Requests, SIZE, Shell, TITLE},
    wsl_stdio,
};
use maka_workbench::reload::{Request, UiReload};
use nsh_engine::JsonValue;
use nsh_platform_windows::{AppOptions, quit_app, run_app_with_config, with_running_view};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, watch},
};

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const RECONNECT_LIMIT: Duration = Duration::from_secs(30);
const STEADY: Duration = Duration::from_secs(60);

pub(crate) fn start(target: crate::Target) -> Result<(), String> {
    let early_root = maka_event_log::root::prepare_directory(&target.root)
        .map_err(|error| format!("{}: {error}", target.root.display()))?;
    let Some(guard) = claim("native", &native_root_bytes(&early_root))? else {
        return Ok(());
    };
    let runtime = Runtime::new().map_err(|error| error.to_string())?;
    let started = Instant::now();
    let (connect_tx, mut connect_rx) = tokio::sync::oneshot::channel();
    let handle = runtime.handle().clone();
    let expected_root = early_root.clone();
    runtime.spawn(async move {
        let _ = connect_tx.send(connect_windows_initial(target, expected_root, handle).await);
    });
    if let Some(result) = runtime.block_on(crate::startup_progress::wait_fast(
        &early_root,
        &mut connect_rx,
    )) {
        let (connection, root) = result?;
        return run(connection, root, runtime, guard.property());
    }
    run_deferred(early_root, started, connect_rx, runtime, guard.property())
}

async fn connect_windows_initial(
    target: crate::Target,
    expected_root: std::path::PathBuf,
    runtime: tokio::runtime::Handle,
) -> Result<(Connection, Root), String> {
    let (mut host, location, endpoint, _) = host::connect_resolved(&target).await?;
    let root_path = location.canonical_path().to_owned();
    if expected_root.as_os_str() != root_path.as_os_str() {
        let error = "desktop root changed during startup".to_owned();
        return Err(match host.close().await {
            Ok(()) => error,
            Err(cleanup) => format!("{error}; desktop Host cleanup: {cleanup}"),
        });
    }
    let connection = Connection::admit(host, endpoint, &location, runtime).await?;
    let initial_wsl_distro = std::env::var("MAKA_DESKTOP_WSL_DISTRO")
        .ok()
        .filter(|value| !value.trim().is_empty());
    attach_wsl_provider(
        &connection.bindings,
        &root_path,
        &target.launcher,
        initial_wsl_distro,
    );
    let root = Root::new(root_path, location.root_id().to_owned(), target.launcher);
    Ok((connection, root))
}

fn attach_wsl_provider(
    bindings: &maka_workbench::bindings::Bindings,
    root: &std::path::Path,
    launcher: &std::path::Path,
    initial_wsl_distro: Option<String>,
) {
    let wsl_provider = Arc::new(wsl_stdio::DesktopWslProvider::new(
        root.to_owned(),
        launcher.to_owned(),
    ));
    bindings.attach_wsl_provider(wsl_provider, initial_wsl_distro);
    bindings.spawn_wsl_discovery();
}

fn run_deferred(
    root_path: std::path::PathBuf,
    started: Instant,
    connect_rx: tokio::sync::oneshot::Receiver<Result<(Connection, Root), String>>,
    runtime: Runtime,
    property: nsh_platform_windows::PreclaimedInstance,
) -> Result<(), String> {
    crate::relaunch::remember_executable();
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (quit_tx, mut quit_rx) = watch::channel(false);
    let (mut startup_config, startup_host, view_ready_rx) =
        crate::startup_progress::build_startup_config(
            &root_path,
            started,
            runtime.handle().clone(),
            shell.exit_sender(),
        );
    crate::shell::enable_links(&mut startup_config);
    let startup_links = maka_workbench::bindings::StartupLinks::capture(&mut startup_config);
    let options = window_options(&shell, property);
    carry_out(requests, &runtime);
    let updater_slot: Arc<std::sync::Mutex<Option<Arc<crate::updater::Controller>>>> =
        Arc::default();
    let updater_store = Arc::clone(&updater_slot);
    let handle = runtime.handle().clone();
    let coordinator = runtime.spawn(async move {
        let outcome = crate::startup_progress::await_with_progress(
            root_path,
            started,
            startup_host,
            view_ready_rx,
            connect_rx,
            &mut quit_rx,
        )
        .await?;
        let (first, root) = match outcome {
            Ok(connected) => connected,
            Err(error) => {
                nsh_platform_windows::debug_output(&format!(
                    "maka-desktop-shell: startup failed: {error}"
                ));
                eprintln!("maka-desktop-shell: startup failed: {error}");
                return None;
            }
        };
        let Connection {
            bindings,
            config,
            endpoint,
            epoch,
        } = first;
        let (active_host_tx, active_host_rx) = watch::channel((endpoint.clone(), epoch));
        let (updating_tx, updating_rx) = watch::channel(false);
        let updating_exit = updating_rx.clone();
        let data_dir = config
            .data_dir
            .clone()
            .expect("Host admission sets the client directory");
        let updater = crate::updater::Controller::new(
            root.path().to_owned(),
            data_dir,
            active_host_rx,
            updating_tx,
            shell.exit_sender(),
            shell.events.clone(),
            handle,
        );
        *updater_store.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&updater));
        let shell = shell.with_updater(updater);
        let reloading = config
            .context
            .get::<UiReload>()
            .expect("the admitted workbench owns its UI reload channel")
            .take_requests();
        let mut attached = shell.attach(config);
        attached.context = attached.context.with(startup_links);
        let reload_config = attached.clone();
        with_running_view(move |view| {
            view.load_with_config(attached);
        });
        let latest = follow(
            bindings,
            endpoint,
            epoch,
            reload_config,
            reloading,
            root,
            shell,
            quit_rx,
            active_host_tx,
            updating_rx,
        )
        .await;
        Some((latest, updating_exit))
    });
    let result = run_app_with_config(startup_config, options, move |is_active| {
        active.send_replace(is_active);
    });
    crate::windows::key_mapping::clear_all();
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    quit_tx.send_replace(true);
    // Close updater admission before waiting for `coordinator` or quitting the Host.
    if let Some(updater) = updater_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        updater.wait_for_in_flight_swap();
    }
    let connected_exit = runtime.block_on(coordinator).ok().flatten();
    if let Some(updater) = updater_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        updater.wait_for_in_flight_swap();
    }
    if let Some((Some((bindings, endpoint, epoch)), updating_rx)) = connected_exit {
        if crate::relaunch::is_restarting() {
            runtime.block_on(host::detach(bindings, &endpoint, epoch));
        } else if !*updating_rx.borrow() {
            runtime.block_on(host::quit(bindings));
        }
    }
    runtime.shutdown_background();
    if result == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the Direct2D window failed".into())
    }
}

fn native_root_bytes(root: &std::path::Path) -> Vec<u8> {
    // Use the canonical Windows path without lossy Unicode conversion or
    // Rust-version-dependent OsStr encodings: the key spans binary updates.
    use std::os::windows::ffi::OsStrExt;
    root.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

const DEV_APP_ID: &str = "org.apache.maka.desktop.dev";
const WINDOWS_ICON_ICO: &[u8] = include_bytes!("../maka.ico");
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn windows_app_id_for_channel(channel: maka_updater::Channel) -> &'static str {
    // Isolate dev builds from installed release/nightly Start Menu shortcuts so
    // Windows 11 Taskbar uses the dev binary's own icon and live WM_SETICON updates.
    match channel {
        maka_updater::Channel::Dev => DEV_APP_ID,
        maka_updater::Channel::Nightly | maka_updater::Channel::Release => APP_ID,
    }
}

fn windows_app_id() -> &'static str {
    windows_app_id_for_channel(maka_updater::BuildInfo::current().channel)
}

/// Extracts the largest PNG frame embedded in a Windows `.ico` container.
/// Windows toast `AppUserModelId\IconUri` requires a flat raster image
/// (such as `.png`) rather than an `.ico` container.
fn extract_largest_ico_png(ico: &[u8]) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if reserved != 0 || kind != 1 || count == 0 {
        return None;
    }
    let dir_end = 6usize.checked_add(count.checked_mul(16)?)?;
    if dir_end > ico.len() {
        return None;
    }
    let mut best: Option<(u32, u32, &[u8])> = None;
    for i in 0..count {
        let base = 6 + i * 16;
        let width = match ico[base] {
            0 => 256u32,
            w => u32::from(w),
        };
        let height = match ico[base + 1] {
            0 => 256u32,
            h => u32::from(h),
        };
        let size =
            u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
                as usize;
        let offset = u32::from_le_bytes([
            ico[base + 12],
            ico[base + 13],
            ico[base + 14],
            ico[base + 15],
        ]) as usize;
        let Some(end) = offset.checked_add(size) else {
            continue;
        };
        if end > ico.len() || size < PNG_SIGNATURE.len() {
            continue;
        }
        let frame = &ico[offset..end];
        if !frame.starts_with(PNG_SIGNATURE) {
            continue;
        }
        let score = width.max(height);
        let area = width.saturating_mul(height);
        if best.is_none_or(|(best_score, best_area, _)| (score, area) > (best_score, best_area)) {
            best = Some((score, area, frame));
        }
    }
    best.map(|(_, _, frame)| frame)
}

fn notification_icon_dir() -> Option<std::path::PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Some(std::path::PathBuf::from(local).join("Maka"));
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(|home| {
            std::path::PathBuf::from(home)
                .join("AppData")
                .join("Local")
                .join("Maka")
        })
}

fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    let Some(raw) = path.to_str() else {
        return path;
    };
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if rest
            .as_bytes()
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"UNC\"))
        {
            return std::path::PathBuf::from(format!(r"\\{}", &rest[4..]));
        }
        return std::path::PathBuf::from(rest);
    }
    path
}

fn existing_non_empty_file(path: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() > 0)
        .map(|_| path.to_path_buf())
}

fn ensure_notification_icon_in(dir: &std::path::Path, app_id: &str) -> Option<std::path::PathBuf> {
    use std::io::Write as _;

    let png = extract_largest_ico_png(WINDOWS_ICON_ICO)?;
    let target = strip_verbatim_prefix(dir.join(format!("{app_id}.png")));
    if std::fs::read(&target).ok().as_deref() == Some(png) {
        return Some(target);
    }
    if let Err(error) = std::fs::create_dir_all(dir) {
        eprintln!("maka-desktop-shell: notification icon dir: {error}");
        return existing_non_empty_file(&target);
    }
    let mut tmp = match tempfile::NamedTempFile::new_in(dir) {
        Ok(tmp) => tmp,
        Err(error) => {
            eprintln!("maka-desktop-shell: notification icon temp file: {error}");
            return existing_non_empty_file(&target);
        }
    };
    if let Err(error) = tmp.write_all(png) {
        eprintln!("maka-desktop-shell: notification icon write: {error}");
        return existing_non_empty_file(&target);
    }
    match tmp.persist(&target) {
        Ok(_) => Some(target),
        Err(error) => {
            eprintln!(
                "maka-desktop-shell: notification icon persist: {}",
                error.error
            );
            existing_non_empty_file(&target)
        }
    }
}

fn windows_notification_icon(app_id: &str) -> Option<std::path::PathBuf> {
    let dir = notification_icon_dir()?;
    ensure_notification_icon_in(&dir, app_id)
}

pub(crate) fn claim(
    namespace: &str,
    root: &[u8],
) -> Result<Option<nsh_platform_windows::InstanceGuard>, String> {
    use nsh_platform_windows::{Claim, claim_single_instance};
    match claim_single_instance(windows_app_id(), Some(&desktop_key(namespace, root))) {
        Claim::Owned(guard) => Ok(Some(guard)),
        Claim::Forwarded => Ok(None),
        Claim::Failed => Err("desktop instance activation failed".into()),
    }
}

fn run(
    first: Connection,
    root: Root,
    runtime: Runtime,
    property: nsh_platform_windows::PreclaimedInstance,
) -> Result<(), String> {
    crate::relaunch::remember_executable();
    let Connection {
        bindings,
        config,
        endpoint,
        epoch,
    } = first;
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (active_host_tx, active_host_rx) = watch::channel((endpoint.clone(), epoch));
    let (updating_tx, updating_rx) = watch::channel(false);
    let updating_exit = updating_rx.clone();
    let data_dir = config
        .data_dir
        .clone()
        .expect("Host admission sets the client directory");
    let updater = crate::updater::Controller::new(
        root.path().to_owned(),
        data_dir,
        active_host_rx,
        updating_tx,
        shell.exit_sender(),
        shell.events.clone(),
        runtime.handle().clone(),
    );
    let updater_exit = Arc::clone(&updater);
    let shell = shell.with_updater(updater);
    let reloading = config
        .context
        .get::<UiReload>()
        .expect("the admitted workbench owns its UI reload channel")
        .take_requests();
    let attached = shell.attach(config);
    let reload_config = attached.clone();
    let (quit_tx, quit_rx) = watch::channel(false);
    carry_out(requests, &runtime);
    let options = window_options(&shell, property);
    let following = runtime.spawn(follow(
        bindings,
        endpoint,
        epoch,
        reload_config,
        reloading,
        root,
        shell,
        quit_rx,
        active_host_tx,
        updating_rx,
    ));
    let result = run_app_with_config(attached, options, move |is_active| {
        active.send_replace(is_active);
    });
    crate::windows::key_mapping::clear_all();
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    quit_tx.send_replace(true);
    // Close updater admission before waiting for `following` or quitting the Host.
    updater_exit.wait_for_in_flight_swap();
    let latest_bindings = runtime.block_on(following).ok().flatten();
    if let Some((bindings, endpoint, epoch)) = latest_bindings {
        if crate::relaunch::is_restarting() {
            runtime.block_on(host::detach(bindings, &endpoint, epoch));
        } else if !*updating_exit.borrow() {
            runtime.block_on(host::quit(bindings));
        }
    }
    runtime.shutdown_background();
    if result == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the Direct2D window failed".into())
    }
}

fn launcher_ctrl_transition(
    held: &std::sync::atomic::AtomicBool,
    keys: nsh_core::keymap::Modifiers,
) -> Option<bool> {
    let next = keys.ctrl && !(keys.alt || keys.shift || keys.cmd);
    (held.swap(next, std::sync::atomic::Ordering::AcqRel) != next).then_some(next)
}

fn desktop_key(namespace: &str, root: &[u8]) -> Vec<u8> {
    // Dev, nightly, and release can share the default root but must not activate each other's windows.
    [
        maka_updater::BuildInfo::current()
            .channel
            .as_str()
            .as_bytes(),
        namespace.as_bytes(),
        root,
    ]
    .join(&0)
}

fn window_options(shell: &Shell, property: nsh_platform_windows::PreclaimedInstance) -> AppOptions {
    let held = shell.launcher_ctrl.clone();
    let events = shell.events.clone();
    let components = nsh_platform_windows::Components::default();
    crate::screenshot_windows::stage::register(&components);
    let app_id = windows_app_id();
    let icon = windows_notification_icon(app_id);
    AppOptions {
        window_modifiers: Some(nsh_platform_windows::WindowModifiers {
            id: "quick-launcher".into(),
            changed: Arc::new(move |keys| {
                if let Some(next) = launcher_ctrl_transition(&held, keys)
                    && let Some(host) = events.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                {
                    let _ = host.send("quickLauncher.commandChanged", JsonValue::Bool(next));
                }
            }),
        }),
        components,
        app_id: app_id.into(),
        // Passing a `.png` here relies on `windows.rc` embedding resource ID 1
        // so `has_own_icon()` stays true and `set_startup_icon` is skipped.
        icon,
        schemes: vec!["maka".into()],
        preclaimed_instance: Some(property),
        single_instance: true,
        title: TITLE.into(),
        size: SIZE,
        min_size: Some((MIN_SIZE.0 as i32, MIN_SIZE.1 as i32)),
        notifications: true,
        ..Default::default()
    }
}

fn carry_out(requests: Requests, runtime: &Runtime) {
    let Requests {
        mut exits,
        mut folders,
        mut text_sizes,
        mut font_weights,
    } = requests;
    runtime.spawn(async move {
        if exits.recv().await.is_some() {
            quit_app();
        }
    });
    runtime.spawn(async move {
        while let Some(call) = folders.recv().await {
            choose_local_folder(call);
        }
    });
    runtime.spawn(async move {
        while let Some(scale) = text_sizes.recv().await {
            with_running_view(move |view| view.set_font_scale(Some(scale)));
        }
    });
    runtime.spawn(async move {
        while let Some(offset) = font_weights.recv().await {
            with_running_view(move |view| view.set_font_weight_offset(Some(offset)));
        }
    });
}

pub(crate) fn choose_local_folder(call: nsh_engine::HostCall) {
    let wsl_distro = call
        .data()
        .get("wslDistro")
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned);
    with_running_view(move |view| {
        view.choose_directory(move |path| match path {
            Ok(Some(path)) => match path.to_str() {
                Some(path) => match &wsl_distro {
                    None => call.resolve(JsonValue::from(path)),
                    Some(distro) => match maka_wsl_bridge::paths::windows_to_linux(distro, path) {
                        Ok(maka_wsl_bridge::paths::TranslatedWindowsPath::NativeLinux(linux)) => {
                            call.resolve(JsonValue::from(linux));
                        }
                        Ok(maka_wsl_bridge::paths::TranslatedWindowsPath::WindowsDrive {
                            ..
                        }) => {
                            // Resolve Windows drive paths through the target distro's wslpath
                            // off the UI thread so custom /etc/wsl.conf automount.root layouts
                            // resolve accurately instead of assuming /mnt/<drive>.
                            let distro = distro.clone();
                            let win_path = path.to_owned();
                            std::thread::spawn(move || {
                                match resolve_windows_drive_via_wslpath(&distro, &win_path) {
                                    Ok(linux) => call.resolve(JsonValue::from(linux)),
                                    Err(error) => call.reject(error),
                                }
                            });
                        }
                        Err(error) => call.reject(error.to_string()),
                    },
                },
                None => call.reject("the folder's path is not valid UTF-8"),
            },
            Ok(None) => call.resolve(JsonValue::Null),
            Err(error) => call.reject(error),
        });
    });
}

fn resolve_windows_drive_via_wslpath(distro: &str, win_path: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt as _;
    use std::process::Stdio;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = maka_wsl_bridge::distro::WslLaunchEnv::resolve_blocking().std_command();
    cmd.args([
        "--distribution",
        distro,
        "--cd",
        "~",
        "--exec",
        "wslpath",
        "-u",
        win_path,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .creation_flags(CREATE_NO_WINDOW);
    let output = cmd
        .output()
        .map_err(|error| format!("failed to run wslpath in {distro}: {error}"))?;
    if !output.status.success() {
        let stderr = maka_wsl_bridge::distro::decode_wsl_output(&output.stderr);
        return Err(format!(
            "cannot access Windows folder from WSL {distro}: {}",
            stderr.trim()
        ));
    }
    let resolved = maka_wsl_bridge::distro::decode_wsl_output(&output.stdout)
        .trim()
        .to_owned();
    if !resolved.starts_with('/') {
        return Err(format!(
            "WSL {distro} returned an invalid Linux path for {win_path}: {resolved}"
        ));
    }
    Ok(resolved)
}

async fn wait_while_updating(
    updating: &mut watch::Receiver<bool>,
    quit: &mut watch::Receiver<bool>,
) -> bool {
    while *updating.borrow_and_update() {
        tokio::select! {
            _ = quit.changed() => return true,
            changed = updating.changed() => {
                if changed.is_err() {
                    return true;
                }
            }
        }
    }
    *quit.borrow()
}

fn next_reconnect_pause(current: Duration) -> Duration {
    (current * 2).min(RECONNECT_LIMIT)
}

struct ReconnectFallback {
    host: nsh_engine::HostChannel,
    ready_rx: Option<tokio::sync::oneshot::Receiver<()>>,
    ready: bool,
}

impl ReconnectFallback {
    fn build(
        root: &std::path::Path,
        started: Instant,
        runtime: tokio::runtime::Handle,
        exit_tx: mpsc::UnboundedSender<()>,
        error: Option<&str>,
    ) -> (nsh_engine::EngineConfig, Self) {
        let (config, host, ready_rx) =
            crate::startup_progress::build_startup_config(root, started, runtime, exit_tx);
        if let Some(error) = error
            && let JsonValue::Object(map) =
                crate::startup_progress::progress_payload(root, started, Some(error))
        {
            config.host.set_params(map);
        }
        (
            config,
            Self {
                host,
                ready_rx: Some(ready_rx),
                ready: false,
            },
        )
    }

    fn push_progress(&self, root: &std::path::Path, started: Instant, error: Option<&str>) {
        let _ = self.host.send(
            "startup.progress",
            crate::startup_progress::progress_payload(root, started, error),
        );
    }
}

fn open_reconnect_fallback(
    root: &std::path::Path,
    started: Instant,
    runtime: tokio::runtime::Handle,
    exit_tx: mpsc::UnboundedSender<()>,
    error: Option<&str>,
) -> ReconnectFallback {
    let (config, fallback) = ReconnectFallback::build(root, started, runtime, exit_tx, error);
    with_running_view(move |view| {
        view.load_with_config(config);
    });
    fallback
}

/// Requests a bounded UI state snapshot (`SavedRoot` / plugin `prepareReload`
/// outputs) from the running workbench right before disconnecting so the active
/// Root, session, and WSL selection survive a local Host restart.
async fn capture_ui_state(host: &nsh_engine::HostChannel) -> Option<JsonValue> {
    let token = uuid::Uuid::new_v4().to_string();
    let expected = token.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = std::sync::Mutex::new(Some(tx));
    host.handle("desktop.snapshotUiStateReply", move |call| {
        let matched = call
            .data()
            .get("token")
            .and_then(|value| value.as_str())
            .is_some_and(|received| received == expected);
        if matched && let Some(sender) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let state = call.data().get("state").cloned().unwrap_or(JsonValue::Null);
            let _ = sender.send(state);
        }
        call.resolve(JsonValue::Null);
    });
    if host
        .send(
            "desktop.snapshotUiState",
            serde_json::json!({ "token": token }),
        )
        .is_err()
    {
        return None;
    }
    match tokio::time::timeout(Duration::from_millis(500), rx).await {
        Ok(Ok(state)) if !state.is_null() => Some(state),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn follow(
    bindings: maka_workbench::bindings::Bindings,
    mut endpoint: std::path::PathBuf,
    mut epoch: uuid::Uuid,
    mut reload_config: nsh_engine::EngineConfig,
    mut reloading: mpsc::UnboundedReceiver<Request>,
    root: Root,
    shell: Shell,
    mut quit: watch::Receiver<bool>,
    active_host: watch::Sender<(std::path::PathBuf, uuid::Uuid)>,
    mut updating: watch::Receiver<bool>,
) -> Option<(
    maka_workbench::bindings::Bindings,
    std::path::PathBuf,
    uuid::Uuid,
)> {
    let mut bindings = Some(bindings);
    let mut pause = FIRST_PAUSE;
    'connected: loop {
        if *quit.borrow_and_update() {
            break 'connected;
        }
        let reached = Instant::now();
        let alive = Arc::new(AtomicBool::new(true));
        let stopped = host::stopped(endpoint.clone(), epoch);
        tokio::pin!(stopped);
        let mut accepting_reloads = true;
        loop {
            tokio::select! {
                biased;
                _ = quit.changed() => {
                    alive.store(false, Ordering::Release);
                    break 'connected;
                }
                _ = &mut stopped => break,
                request = reloading.recv(), if accepting_reloads => {
                    if let Some(request) = request {
                        handle_reload(request, &reload_config, &alive);
                    } else {
                        accepting_reloads = false;
                    }
                }
            }
        }
        alive.store(false, Ordering::Release);
        if wait_while_updating(&mut updating, &mut quit).await {
            break 'connected;
        }
        // Snapshot the workbench's active Root/session/WSL state before tearing
        // down the old engine so it can be restored into the reconnected Host.
        let mut saved_ui_state = capture_ui_state(&reload_config.host).await;
        if *quit.borrow_and_update() {
            break 'connected;
        }
        let reconnect_started = Instant::now();
        let (fallback_config, candidate_fallback) = ReconnectFallback::build(
            root.path(),
            reconnect_started,
            tokio::runtime::Handle::current(),
            shell.exit_sender(),
            None,
        );
        // Main-thread barrier: stop the old engine and clear shell state before
        // detaching the stale Host connection. If the main window was visible,
        // immediately load the Host-independent startup/reconnecting window so
        // the user always has a visible, closable exit path.
        let (closed, closing) = tokio::sync::oneshot::channel();
        with_running_view(move |view| {
            let visible = view.is_window_visible("main");
            crate::windows::key_mapping::clear_all();
            crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
            if visible {
                view.load_with_config(fallback_config);
            } else {
                view.stop();
            }
            let _ = closed.send(visible);
        });
        let mut was_shown = tokio::select! {
            _ = quit.changed() => break 'connected,
            shown = closing => match shown {
                Ok(visible) => visible,
                Err(_) => break 'connected,
            },
        };
        let mut fallback = was_shown.then_some(candidate_fallback);
        let prev_wsl_targets = bindings
            .as_ref()
            .map(maka_workbench::bindings::Bindings::snapshot_wsl_targets)
            .unwrap_or_default();
        host::detach(
            bindings.take().expect("a connected Host owns bindings"),
            &endpoint,
            epoch,
        )
        .await;
        let mut wait = reached.elapsed() < STEADY;
        if !wait {
            pause = FIRST_PAUSE;
        }
        let mut last_error: Option<String> = None;
        let mut progress_tick =
            tokio::time::interval(crate::startup_progress::PROGRESS_POLL_INTERVAL);
        progress_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let next = loop {
            if wait {
                let sleep = tokio::time::sleep(pause);
                tokio::pin!(sleep);
                loop {
                    tokio::select! {
                        biased;
                        _ = quit.changed() => break 'connected,
                        _ = &mut sleep => break,
                        ready = async {
                            match fallback.as_mut().and_then(|f| f.ready_rx.as_mut()) {
                                Some(rx) => rx.await.ok(),
                                None => std::future::pending().await,
                            }
                        }, if fallback.as_ref().is_some_and(|f| f.ready_rx.is_some()) => {
                            if let Some(fb) = fallback.as_mut() {
                                fb.ready_rx = None;
                                if ready.is_some() {
                                    fb.ready = true;
                                    fb.push_progress(root.path(), reconnect_started, last_error.as_deref());
                                }
                            }
                        }
                        _ = progress_tick.tick(), if fallback.as_ref().is_some_and(|f| f.ready) => {
                            if let Some(fb) = fallback.as_ref() {
                                fb.push_progress(root.path(), reconnect_started, last_error.as_deref());
                            }
                        }
                    }
                }
                pause = next_reconnect_pause(pause);
            }
            if wait_while_updating(&mut updating, &mut quit).await {
                break 'connected;
            }
            wait = true;
            let connect_fut = root.connect(tokio::runtime::Handle::current());
            tokio::pin!(connect_fut);
            let fallback_deadline = tokio::time::sleep(crate::startup_progress::FAST_CONNECT_GRACE);
            tokio::pin!(fallback_deadline);
            let outcome = loop {
                tokio::select! {
                    biased;
                    _ = quit.changed() => break 'connected,
                    result = &mut connect_fut => break result,
                    _ = &mut fallback_deadline, if fallback.is_none() => {
                        // The tray left with the old engine: if reconnection takes
                        // longer than the fast grace window, surface a visible,
                        // closable window so the process never stays invisible.
                        fallback = Some(open_reconnect_fallback(
                            root.path(),
                            reconnect_started,
                            tokio::runtime::Handle::current(),
                            shell.exit_sender(),
                            last_error.as_deref(),
                        ));
                        was_shown = true;
                    }
                    ready = async {
                        match fallback.as_mut().and_then(|f| f.ready_rx.as_mut()) {
                            Some(rx) => rx.await.ok(),
                            None => std::future::pending().await,
                        }
                    }, if fallback.as_ref().is_some_and(|f| f.ready_rx.is_some()) => {
                        if let Some(fb) = fallback.as_mut() {
                            fb.ready_rx = None;
                            if ready.is_some() {
                                fb.ready = true;
                                fb.push_progress(root.path(), reconnect_started, last_error.as_deref());
                            }
                        }
                    }
                    _ = progress_tick.tick(), if fallback.as_ref().is_some_and(|f| f.ready) => {
                        if let Some(fb) = fallback.as_ref() {
                            fb.push_progress(root.path(), reconnect_started, last_error.as_deref());
                        }
                    }
                }
            };
            match outcome {
                Ok(connection) => break connection,
                Err(error) => {
                    eprintln!("maka-desktop-shell: reconnecting: {error}");
                    last_error = Some(error);
                    if let Some(fb) = fallback.as_ref() {
                        if fb.ready {
                            fb.push_progress(root.path(), reconnect_started, last_error.as_deref());
                        }
                    } else {
                        fallback = Some(open_reconnect_fallback(
                            root.path(),
                            reconnect_started,
                            tokio::runtime::Handle::current(),
                            shell.exit_sender(),
                            last_error.as_deref(),
                        ));
                        was_shown = true;
                    }
                }
            }
            if *quit.borrow() {
                break 'connected;
            }
        };
        let Connection {
            bindings: admitted,
            config,
            endpoint: reached_endpoint,
            epoch: reached_epoch,
        } = next;
        bindings = Some(admitted);
        endpoint = reached_endpoint;
        epoch = reached_epoch;
        active_host.send_replace((endpoint.clone(), epoch));
        if wait_while_updating(&mut updating, &mut quit).await {
            break 'connected;
        }
        // Attach the WSL provider only after confirming we are not quitting or
        // updating, and never re-apply the initial `MAKA_DESKTOP_WSL_DISTRO`
        // launch hint on reconnect.
        if let Some(current) = bindings.as_ref() {
            attach_wsl_provider(current, root.path(), root.launcher(), None);
            if !prev_wsl_targets.is_empty() {
                current.restore_wsl_targets(prev_wsl_targets);
            }
            if let Some(state) = saved_ui_state.take() {
                current.reload().seed_restored(state);
            }
        }
        reloading = config
            .context
            .get::<UiReload>()
            .expect("the admitted workbench owns its UI reload channel")
            .take_requests();
        let config = shell.attach(config);
        reload_config = config.clone();
        if !was_shown {
            let mut params = config.host.params();
            params.insert("startHidden".into(), JsonValue::Bool(true));
            config.host.set_params(params);
        }
        with_running_view(move |view| {
            view.load_with_config(config);
        });
    }
    bindings.map(|bindings| (bindings, endpoint, epoch))
}

fn handle_reload(request: Request, config: &nsh_engine::EngineConfig, alive: &Arc<AtomicBool>) {
    match request {
        Request::Pause(ready) => {
            if !alive.load(Ordering::Acquire) {
                let _ = ready.send(Err("the Direct2D window is reconnecting".into()));
                return;
            }
            let alive = Arc::clone(alive);
            with_running_view(move |view| {
                if !alive.load(Ordering::Acquire) {
                    let _ = ready.send(Err("the Direct2D window is reconnecting".into()));
                    return;
                }
                view.pause_input(move |result| {
                    let _ = ready.send(result);
                });
            });
        }
        Request::Resume => {
            if !alive.load(Ordering::Acquire) {
                return;
            }
            let alive = Arc::clone(alive);
            with_running_view(move |view| {
                if alive.load(Ordering::Acquire) {
                    view.resume_input();
                }
            });
        }
        Request::Reload => {
            if !alive.load(Ordering::Acquire) {
                return;
            }
            let alive = Arc::clone(alive);
            let config = config.clone();
            with_running_view(move |view| {
                if !alive.load(Ordering::Acquire) {
                    return;
                }
                let visible = view.is_window_visible("main");
                let mut params = config.host.params();
                if visible {
                    params.remove("startHidden");
                } else {
                    params.insert("startHidden".into(), JsonValue::Bool(true));
                }
                config.host.set_params(params);
                crate::windows::key_mapping::clear_all();
                crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
                view.load_with_config(config);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_dev_windows_app_id_from_release_and_nightly() {
        assert_ne!(
            windows_app_id_for_channel(maka_updater::Channel::Dev),
            windows_app_id_for_channel(maka_updater::Channel::Release)
        );
        assert_eq!(
            windows_app_id_for_channel(maka_updater::Channel::Dev),
            DEV_APP_ID
        );
        assert_eq!(
            windows_app_id_for_channel(maka_updater::Channel::Nightly),
            APP_ID
        );
        assert_eq!(
            windows_app_id_for_channel(maka_updater::Channel::Release),
            APP_ID
        );
    }

    #[test]
    fn reconnect_pause_backs_off_and_caps_at_limit() {
        let mut pause = FIRST_PAUSE;
        let mut seq = Vec::new();
        for _ in 0..7 {
            seq.push(pause);
            pause = next_reconnect_pause(pause);
        }
        assert_eq!(
            seq,
            vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
                Duration::from_secs(8),
                Duration::from_secs(16),
                Duration::from_secs(30),
                Duration::from_secs(30),
            ]
        );
    }

    #[tokio::test]
    async fn wait_while_updating_pauses_until_clear_or_quit() {
        let (updating_tx, mut updating_rx) = watch::channel(true);
        let (_quit_tx, mut quit_rx) = watch::channel(false);

        let clear = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            updating_tx.send_replace(false);
        });
        assert!(
            !wait_while_updating(&mut updating_rx, &mut quit_rx).await,
            "clearing updating must let reconnect proceed"
        );
        clear.await.unwrap();

        let (_updating_tx2, mut updating_rx2) = watch::channel(true);
        let (quit_tx2, mut quit_rx2) = watch::channel(false);
        let quit = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            quit_tx2.send_replace(true);
        });
        assert!(
            wait_while_updating(&mut updating_rx2, &mut quit_rx2).await,
            "quitting while updating must abort reconnect"
        );
        quit.await.unwrap();
    }

    #[tokio::test]
    async fn host_runs_reports_false_for_missing_windows_endpoint() {
        let missing = std::path::PathBuf::from(format!(
            r"\\.\pipe\maka-missing-test-{}",
            uuid::Uuid::new_v4()
        ));
        assert!(!host::runs(&missing, uuid::Uuid::new_v4()).await);
    }

    #[tokio::test]
    async fn host_runs_reports_false_for_retiring_windows_pipe_while_draining() {
        let endpoint = std::path::PathBuf::from(format!(
            r"\\.\pipe\maka-retiring-test-{}",
            uuid::Uuid::new_v4()
        ));
        let mut listener =
            maka_host_runtime::ipc::LocalListener::bind(&endpoint).expect("bind test pipe");
        let (server_res, client_res) = tokio::join!(
            listener.accept(),
            maka_host_runtime::ipc::connect(&endpoint)
        );
        let _server = server_res.expect("accept test pipe");
        let _client = client_res.expect("connect test pipe");
        // Drop the listener while keeping the active server pipe handle alive
        // (matching a retiring Windows Host draining in-flight connections).
        drop(listener);
        assert!(
            !host::runs(&endpoint, uuid::Uuid::new_v4()).await,
            "retiring Windows Host draining active pipe handles must resolve to false rather than timing out as true"
        );
    }

    #[tokio::test]
    async fn ui_reload_seed_restored_preserves_snapshot_payload() {
        let reload = UiReload::default();
        assert_eq!(reload.restored(), JsonValue::Null);
        let state = serde_json::json!({
            "instances": [{
                "instance": "root",
                "state": {
                    "selection": { "rootId": "local", "sessionId": "s-42", "kind": "agent" },
                    "activeWslDistro": null
                }
            }]
        });
        reload.seed_restored(state.clone());
        assert_eq!(reload.restored(), state);
    }

    #[tokio::test]
    async fn capture_ui_state_returns_none_when_engine_not_attached() {
        let host = nsh_engine::HostChannel::default();
        assert_eq!(capture_ui_state(&host).await, None);
    }

    #[test]
    fn extracts_256px_png_frame_from_embedded_maka_ico() {
        let png = extract_largest_ico_png(WINDOWS_ICON_ICO).expect("embedded PNG frame");
        assert!(png.starts_with(PNG_SIGNATURE));
        assert!(png.len() >= 24);
        assert_eq!(&png[12..16], b"IHDR");
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((width, height), (256, 256));
    }

    #[test]
    fn rejects_malformed_or_non_png_ico_inputs() {
        assert!(extract_largest_ico_png(&[]).is_none());
        assert!(extract_largest_ico_png(&[0, 0, 2, 0, 1, 0]).is_none());
        // Valid 1-entry header pointing past EOF.
        let mut truncated = vec![0u8; 22];
        truncated[2] = 1;
        truncated[4] = 1;
        truncated[14..18].copy_from_slice(&100u32.to_le_bytes());
        truncated[18..22].copy_from_slice(&22u32.to_le_bytes());
        assert!(extract_largest_ico_png(&truncated).is_none());
    }

    #[test]
    fn strips_windows_verbatim_prefixes_for_toast_icon_uri() {
        assert_eq!(
            strip_verbatim_prefix(std::path::PathBuf::from(r"\\?\C:\Users\me\maka.png")),
            std::path::PathBuf::from(r"C:\Users\me\maka.png")
        );
        assert_eq!(
            strip_verbatim_prefix(std::path::PathBuf::from(r"\\?\UNC\srv\share\maka.png")),
            std::path::PathBuf::from(r"\\srv\share\maka.png")
        );
        assert_eq!(
            strip_verbatim_prefix(std::path::PathBuf::from(r"\\?\unc\srv\share\maka.png")),
            std::path::PathBuf::from(r"\\srv\share\maka.png")
        );
        assert_eq!(
            strip_verbatim_prefix(std::path::PathBuf::from(r"C:\Users\me\maka.png")),
            std::path::PathBuf::from(r"C:\Users\me\maka.png")
        );
    }

    #[test]
    fn writes_and_refreshes_notification_icon_idempotently() {
        let dir = tempfile::tempdir().expect("tempdir");
        let expected = extract_largest_ico_png(WINDOWS_ICON_ICO).expect("embedded PNG");

        let path = ensure_notification_icon_in(dir.path(), APP_ID).expect("icon path");
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("org.apache.maka.desktop.png")
        );
        assert_eq!(std::fs::read(&path).expect("written png"), expected);

        let again = ensure_notification_icon_in(dir.path(), APP_ID).expect("idempotent icon path");
        assert_eq!(again, path);

        std::fs::write(&path, b"stale").expect("write stale");
        let refreshed =
            ensure_notification_icon_in(dir.path(), APP_ID).expect("refreshed icon path");
        assert_eq!(refreshed, path);
        assert_eq!(std::fs::read(&path).expect("refreshed png"), expected);
    }

    #[test]
    fn failed_replacement_preserves_existing_icon_and_rejects_empty_target() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let existing = dir.path().join(format!("{APP_ID}.png"));
        std::fs::write(&existing, b"previous-icon").expect("seed existing icon");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&existing)
            .expect("lock existing icon");

        let kept = ensure_notification_icon_in(dir.path(), APP_ID);
        assert_eq!(kept.as_deref(), Some(existing.as_path()));
        drop(lock);
        assert_eq!(
            std::fs::read(&existing).expect("read existing"),
            b"previous-icon"
        );
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "temp file should be cleaned up on persist error"
        );

        let empty_id = "org.apache.maka.empty";
        let empty = dir.path().join(format!("{empty_id}.png"));
        std::fs::write(&empty, b"").expect("seed empty file");
        let empty_lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&empty)
            .expect("lock empty file");
        assert!(ensure_notification_icon_in(dir.path(), empty_id).is_none());
        drop(empty_lock);
    }
}
