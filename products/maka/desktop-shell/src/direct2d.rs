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

//! The Windows workbench in a Direct2D window, with one admitted Host
//! (or a WSL Host reconnected in-place inside the same window).

use crate::{
    host::{self, Connection},
    shell::{APP_ID, MIN_SIZE, Requests, SIZE, Shell, TITLE},
    wsl_stdio,
};
use maka_workbench::{
    bindings::Bindings,
    reload::{Request, UiReload},
};
use nsh_core::{
    desktop::{MenuRole, WindowAttributes},
    element::{Root, desktop},
    prelude::*,
};
use nsh_engine::JsonValue;
use nsh_platform_windows::{AppOptions, AppView, quit_app, run_app_with_config, with_running_view};
use std::time::{Duration, Instant};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot, watch},
};

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const RECONNECT_LIMIT: Duration = Duration::from_secs(30);
const STEADY: Duration = Duration::from_secs(60);

struct WslReconnect {
    errors: watch::Receiver<Option<String>>,
}

#[component]
fn WslReconnectView() -> impl IntoElement {
    let reconnect = engine_context::<WslReconnect>().expect("WSL reconnect view context");
    let mut errors = reconnect.errors.clone();
    let error = signal(errors.borrow_and_update().clone());
    spawn(async move {
        while errors.changed().await.is_ok() {
            error.set(errors.borrow_and_update().clone());
        }
    });
    let locale = locale();
    let (connecting, unavailable, quit) = match locale.language() {
        "zh" if locale.as_str().contains("-Hant")
            || matches!(locale.region(), Some("TW" | "HK" | "MO")) =>
        {
            (
                "正在重新連線到 WSL Host…",
                "無法連線到 WSL Host。Maka 會自動重試。",
                "結束 Maka",
            )
        }
        "zh" => (
            "正在重新连接 WSL Host…",
            "无法连接 WSL Host。Maka 会自动重试。",
            "退出 Maka",
        ),
        _ => (
            "Reconnecting to the WSL Host…",
            "Could not connect to the WSL Host. Maka will retry automatically.",
            "Quit Maka",
        ),
    };
    desktop::set_application_menu(vec![desktop::MenuItem::submenu(
        TITLE,
        [desktop::MenuItem::role(MenuRole::Quit)
            .label(quit)
            .shortcut("ctrl+q")],
    )]);
    let mut attrs = WindowAttributes::default();
    attrs.title = Some(TITLE.into());
    attrs.title_bar = Some(Default::default());
    attrs.min_size = Some(Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))));
    attrs.close_on_press = Some(true);
    attrs.close_on_escape = Some(false);
    attrs.close_on_blur = Some(false);
    let body = move || {
        view()
            .h_full()
            .p_6()
            .flex()
            .flex_col()
            .gap_2()
            .justify_center()
            .items_center()
            .child(
                text(move || {
                    if error.get().is_some() {
                        unavailable
                    } else {
                        connecting
                    }
                })
                .text_lg()
                .text_color(AdaptiveColor::rgb(0x171717, 0xf5f5f5)),
            )
            .child(when(
                move || error.get().is_some(),
                move || {
                    text(move || error.get().unwrap_or_default())
                        .selectable(true)
                        .text_center()
                        .text_color(AdaptiveColor::rgb(0x525252, 0xa3a3a3))
                },
            ))
    };
    if engine_context::<nsh_engine::EmbeddedHost>().is_some() {
        desktop::current_window().set(attrs);
        body().into_element()
    } else {
        desktop::window()
            .id("main")
            .attributes(attrs)
            .restore_bounds(true)
            .content(body)
            .into_element()
    }
}

fn wsl_reconnect_config(
    errors: watch::Receiver<Option<String>>,
    data_dir: Option<std::path::PathBuf>,
) -> nsh_engine::EngineConfig {
    let mut config = nsh_engine::EngineConfig::new(Root::of::<WslReconnectView>());
    config.context = config.context.with(WslReconnect { errors });
    config.data_dir = data_dir;
    config
}

pub(crate) fn start(target: crate::Target) -> Result<(), String> {
    let early = match target.root.canonicalize() {
        Ok(root) => {
            let Some(guard) = claim("native", &native_root_bytes(&root))? else {
                return Ok(());
            };
            Some((root, guard))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("{}: {error}", target.root.display())),
    };
    let runtime = Runtime::new().map_err(|error| error.to_string())?;
    let (host, location, endpoint, epoch) = runtime.block_on(host::connect_resolved(&target))?;
    let root = location.canonical_path();
    let guard = match early {
        Some((canonical, guard)) if canonical.as_os_str() == root.as_os_str() => guard,
        Some(_) => return Err("desktop root changed during startup".into()),
        None => {
            let Some(guard) = claim("native", &native_root_bytes(root))? else {
                return Ok(());
            };
            guard
        }
    };
    let connection =
        runtime.block_on(Connection::admit(host, &location, runtime.handle().clone()))?;
    run(
        connection,
        root.to_owned(),
        endpoint,
        epoch,
        runtime,
        guard.property(),
    )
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

pub(crate) fn claim(
    namespace: &str,
    root: &[u8],
) -> Result<Option<nsh_platform_windows::InstanceGuard>, String> {
    use nsh_platform_windows::{Claim, claim_single_instance};
    match claim_single_instance(APP_ID, Some(&desktop_key(namespace, root))) {
        Claim::Owned(guard) => Ok(Some(guard)),
        Claim::Forwarded => Ok(None),
        Claim::Failed => Err("desktop instance activation failed".into()),
    }
}

fn run(
    first: Connection,
    root: std::path::PathBuf,
    endpoint: std::path::PathBuf,
    epoch: uuid::Uuid,
    runtime: Runtime,
    property: nsh_platform_windows::PreclaimedInstance,
) -> Result<(), String> {
    let Connection { bindings, config } = first;
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (_active_host_tx, active_host_rx) = watch::channel((endpoint, epoch));
    let (updating_tx, updating_rx) = watch::channel(false);
    let data_dir = config
        .data_dir
        .clone()
        .expect("Host admission sets the client directory");
    let updater = crate::updater::Controller::new(
        root,
        data_dir,
        active_host_rx,
        updating_tx,
        shell.exit_sender(),
        shell.events.clone(),
        runtime.handle().clone(),
    );
    let updater_exit = std::sync::Arc::clone(&updater);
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
    let reload_task = runtime.spawn(serve_reloads(reloading, reload_config, quit_rx));
    let result = run_app_with_config(
        attached,
        window_options(&shell, property),
        move |is_active| {
            active.send_replace(is_active);
        },
    );
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    let _ = quit_tx.send(true);
    let _ = runtime.block_on(reload_task);
    updater_exit.wait_for_in_flight_swap();
    if !*updating_rx.borrow() {
        runtime.block_on(host::quit(bindings));
    }
    runtime.shutdown_background();
    if result == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the Direct2D window failed".into())
    }
}

pub(crate) fn run_wsl(
    first: wsl_stdio::Session,
    target: wsl_stdio::Target,
    runtime: Runtime,
    property: nsh_platform_windows::PreclaimedInstance,
) -> Result<(), String> {
    let wsl_stdio::Session {
        connection: Connection { bindings, config },
        bridge,
        disconnected,
        root,
    } = first;
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let options = window_options(&shell, property);
    let Requests {
        exits,
        mut folders,
        mut text_sizes,
        mut font_weights,
    } = requests;
    runtime.spawn(async move {
        while let Some(call) = folders.recv().await {
            call.reject("the Windows folder dialog cannot choose Linux paths for a WSL Host");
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
    let reloading = config
        .context
        .get::<UiReload>()
        .expect("the admitted workbench owns its UI reload channel")
        .take_requests();
    let data_dir = config.data_dir.clone();
    let initial = shell.attach(config);
    let reload_config = initial.clone();
    let (closed_tx, closed_rx) = watch::channel(false);
    let following = runtime.spawn(follow_wsl(
        bindings,
        bridge,
        disconnected,
        root,
        data_dir,
        reload_config,
        reloading,
        target,
        shell,
        exits,
        closed_rx,
    ));
    let result = run_app_with_config(initial, options, move |is_active| {
        active.send_replace(is_active);
    });
    // Only reached if the Direct2D UI thread failed to start; normal shutdown exits
    // inside `run_app_with_config` after `follow_wsl` completes quit + bridge cleanup.
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    let _ = closed_tx.send(true);
    let _ = runtime.block_on(following);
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
    AppOptions {
        window_modifiers: Some(nsh_platform_windows::WindowModifiers {
            id: "quick-launcher".into(),
            changed: std::sync::Arc::new(move |keys| {
                if let Some(next) = launcher_ctrl_transition(&held, keys)
                    && let Some(host) = events.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                {
                    let _ = host.send("quickLauncher.commandChanged", JsonValue::Bool(next));
                }
            }),
        }),
        components,
        app_id: APP_ID.into(),
        preclaimed_instance: Some(property),
        single_instance: true,
        title: TITLE.into(),
        size: SIZE,
        min_size: Some((MIN_SIZE.0 as i32, MIN_SIZE.1 as i32)),
        notifications: true,
        ..Default::default()
    }
}

async fn wait_for_exit(
    exits: &mut mpsc::UnboundedReceiver<()>,
    window_closed: &mut watch::Receiver<bool>,
) {
    if *window_closed.borrow() {
        return;
    }
    tokio::select! {
        _ = exits.recv() => {}
        _ = window_closed.wait_for(|closed| *closed) => {}
    }
}

async fn ensure_window_started(
    window_started: &mut bool,
    exits: &mut mpsc::UnboundedReceiver<()>,
    window_closed: &mut watch::Receiver<bool>,
) -> bool {
    while !*window_started {
        let (ready_tx, ready_rx) = oneshot::channel();
        with_running_view(move |_| {
            let _ = ready_tx.send(());
        });
        if ready_rx.await.is_ok() {
            *window_started = true;
            return true;
        }
        tokio::select! {
            biased;
            _ = wait_for_exit(exits, window_closed) => return false,
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
    }
    true
}

async fn run_on_view(
    window_started: &mut bool,
    exits: &mut mpsc::UnboundedReceiver<()>,
    window_closed: &mut watch::Receiver<bool>,
    action: impl FnOnce(&AppView) + Send + 'static,
) -> bool {
    if !ensure_window_started(window_started, exits, window_closed).await {
        return false;
    }
    let (done_tx, done_rx) = oneshot::channel();
    with_running_view(move |view| {
        action(view);
        let _ = done_tx.send(());
    });
    done_rx.await.is_ok()
}

#[allow(clippy::too_many_arguments)]
async fn follow_wsl(
    bindings: Bindings,
    bridge: wsl_stdio::Bridge,
    mut disconnected: oneshot::Receiver<()>,
    expected_root: String,
    mut data_dir: Option<std::path::PathBuf>,
    mut reload_config: nsh_engine::EngineConfig,
    mut reloading: mpsc::UnboundedReceiver<Request>,
    target: wsl_stdio::Target,
    shell: Shell,
    mut exits: mpsc::UnboundedReceiver<()>,
    mut window_closed: watch::Receiver<bool>,
) {
    let mut bindings = Some(bindings);
    let mut bridge = Some(bridge);
    let mut window_started = false;
    let mut pause = FIRST_PAUSE;
    'connected: loop {
        let reached = Instant::now();
        let mut accepting_reloads = true;
        let quit = loop {
            tokio::select! {
                biased;
                _ = wait_for_exit(&mut exits, &mut window_closed) => break true,
                _ = &mut disconnected => break false,
                request = reloading.recv(), if accepting_reloads => {
                    if let Some(request) = request {
                        handle_reload(request, &reload_config);
                    } else {
                        accepting_reloads = false;
                    }
                }
            }
        };
        if quit {
            break 'connected;
        }
        crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
        let (report_error, errors) = watch::channel(None);
        let reconnect_data_dir = data_dir.clone();
        if !run_on_view(
            &mut window_started,
            &mut exits,
            &mut window_closed,
            move |view| {
                view.load_with_config(wsl_reconnect_config(errors, reconnect_data_dir));
            },
        )
        .await
        {
            break 'connected;
        }
        if let Some(old_bindings) = bindings.take() {
            match tokio::time::timeout(host::DETACH_LIMIT, old_bindings.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("maka-desktop-shell: WSL Host detach: {error}"),
                Err(_) => eprintln!("maka-desktop-shell: WSL Host detach timed out"),
            }
        }
        if let Some(old_bridge) = bridge.take() {
            old_bridge.close().await;
        }
        let mut wait = reached.elapsed() < STEADY;
        if !wait {
            pause = FIRST_PAUSE;
        }
        let next = loop {
            if wait {
                tokio::select! {
                    biased;
                    _ = wait_for_exit(&mut exits, &mut window_closed) => break 'connected,
                    _ = tokio::time::sleep(pause) => {}
                }
                pause = (pause * 2).min(RECONNECT_LIMIT);
            }
            wait = true;
            let attempt = tokio::select! {
                biased;
                _ = wait_for_exit(&mut exits, &mut window_closed) => break 'connected,
                result = target.connect(&expected_root) => result,
            };
            match attempt {
                Ok(session) => break session,
                Err(error) => {
                    eprintln!("maka-desktop-shell: reconnecting WSL Host: {error}");
                    report_error.send_if_modified(|previous| {
                        if previous.as_ref() == Some(&error) {
                            return false;
                        }
                        *previous = Some(error);
                        true
                    });
                }
            }
        };
        let Connection {
            bindings: next_bindings,
            config,
        } = next.connection;
        reloading = config
            .context
            .get::<UiReload>()
            .expect("the admitted workbench owns its UI reload channel")
            .take_requests();
        data_dir = config.data_dir.clone();
        let attached = shell.attach(config);
        reload_config = attached.clone();
        if !run_on_view(
            &mut window_started,
            &mut exits,
            &mut window_closed,
            move |view| {
                view.load_with_config(attached);
            },
        )
        .await
        {
            let _ = tokio::time::timeout(host::DETACH_LIMIT, next_bindings.close()).await;
            next.bridge.close().await;
            break 'connected;
        }
        bindings = Some(next_bindings);
        bridge = Some(next.bridge);
        disconnected = next.disconnected;
    }
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    let (stopped_tx, stopped_rx) = oneshot::channel();
    with_running_view(move |view| {
        view.stop();
        let _ = stopped_tx.send(());
    });
    let _ = stopped_rx.await;
    if let Some(bindings) = bindings.take()
        && tokio::time::timeout(host::DETACH_LIMIT, host::quit(bindings))
            .await
            .is_err()
    {
        eprintln!("maka-desktop-shell: WSL Host quit timed out");
    }
    if let Some(bridge) = bridge.take() {
        bridge.close().await;
    }
    quit_app();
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
    with_running_view(move |view| {
        view.choose_directory(move |path| match path {
            Ok(Some(path)) => match path.to_str() {
                Some(path) => call.resolve(JsonValue::from(path)),
                None => call.reject("the folder's path is not valid UTF-8"),
            },
            Ok(None) => call.resolve(JsonValue::Null),
            Err(error) => call.reject(error),
        });
    });
}

async fn serve_reloads(
    mut requests: mpsc::UnboundedReceiver<Request>,
    config: nsh_engine::EngineConfig,
    mut quit: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            biased;
            _ = quit.changed() => break,
            request = requests.recv() => {
                let Some(request) = request else { break; };
                handle_reload(request, &config);
            }
        }
    }
}

fn handle_reload(request: Request, config: &nsh_engine::EngineConfig) {
    match request {
        Request::Pause(ready) => {
            with_running_view(move |view| {
                view.pause_input(move |result| {
                    let _ = ready.send(result);
                });
            });
        }
        Request::Resume => {
            with_running_view(move |view| {
                view.resume_input();
            });
        }
        Request::Reload => {
            let config = config.clone();
            with_running_view(move |view| {
                let visible = view.is_window_visible("main");
                let mut params = config.host.params();
                if visible {
                    params.remove("startHidden");
                } else {
                    params.insert("startHidden".into(), JsonValue::Bool(true));
                }
                config.host.set_params(params);
                crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
                view.load_with_config(config);
            });
        }
    }
}
