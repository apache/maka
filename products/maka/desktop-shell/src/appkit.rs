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

//! The AppKit workbench follows the Root's admitted Host. Utility windows
//! belong to that connection and close before a replacement client is loaded.

pub(crate) mod key_mapping;
mod permissions;
pub(crate) mod status_items;

use crate::{
    host::{self, Connection, Root},
    shell::{APP_ID, MIN_SIZE, Requests, SIZE, Shell, TITLE},
};
use maka_workbench::{
    bindings::{StartupLinks, SystemPermissionWindow},
    reload::{Request, UiReload},
};
use nsh_engine::JsonValue;
use nsh_platform_macos::{
    AppOptions,
    objc2::{ClassType, MainThreadMarker, rc::Retained, runtime::NSObjectProtocol},
    objc2_app_kit::NSWindow,
    quit_app, run_app_with_config, with_running_view,
};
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

pub(crate) fn start(target: crate::Target) -> Result<(), String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let root_path = target.root.clone();
    let started = Instant::now();
    let (connect_tx, mut connect_rx) = tokio::sync::oneshot::channel();
    let handle = runtime.handle().clone();
    runtime.spawn(async move {
        let _ = connect_tx.send(host::connect_initial(target, handle).await);
    });
    if let Some(result) = runtime.block_on(crate::startup_progress::wait_fast(
        &root_path,
        &mut connect_rx,
    )) {
        let (first, root) = result?;
        return run(first, root, runtime);
    }
    run_deferred(root_path, started, connect_rx, runtime)
}

fn input_monitor(shell: &Shell) -> Option<Retained<nsh_platform_macos::objc2::runtime::AnyObject>> {
    use objc2_app_kit::{
        NSEvent, NSEventMask as Mask, NSEventType, NSStatusWindowLevel, NSWindowSharingType,
    };
    use objc2_core_graphics::{CGEvent, CGEventField};

    let events = shell.events.clone();
    let handler = block2::RcBlock::new(move |ptr: std::ptr::NonNull<NSEvent>| {
        // SAFETY: AppKit supplies a live event for the duration of this callback.
        let event = unsafe { ptr.as_ref() };
        // Sharing exclusions hide the call panel from video but do not exclude it from HID hit testing.
        if let Some(window) = event.window(MainThreadMarker::new().expect("AppKit event loop"))
            && window.level() == NSStatusWindowLevel
            && window.sharingType() == NSWindowSharingType::None
            && let Some(cg) = event.CGEvent()
            && CGEvent::integer_value_field(Some(&cg), CGEventField::EventSourceUserData)
                == maka_computer_use::desktop::CUA_TAG
        {
            return std::ptr::null_mut();
        }
        if event.r#type() == NSEventType::FlagsChanged
            && let Some(host) = events.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        {
            let _ = host.send(
                "quickLauncher.commandChanged",
                JsonValue::Bool(command_only(event.modifierFlags())),
            );
        }
        ptr.as_ptr()
    });
    let mask = Mask::FlagsChanged
        | Mask::KeyDown
        | Mask::KeyUp
        | Mask::ScrollWheel
        | Mask::LeftMouseDown
        | Mask::LeftMouseUp
        | Mask::RightMouseDown
        | Mask::RightMouseUp
        | Mask::OtherMouseDown
        | Mask::OtherMouseUp;
    // SAFETY: the block returns the original event or null and is removed after the event loop.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) }
}

fn run_deferred(
    root_path: std::path::PathBuf,
    started: Instant,
    connect_rx: tokio::sync::oneshot::Receiver<Result<(Connection, Root), String>>,
    runtime: Runtime,
) -> Result<(), String> {
    crate::relaunch::remember_executable();
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (quit, mut quitting) = watch::channel(false);
    let (mut startup_config, startup_host, view_ready_rx) =
        crate::startup_progress::build_startup_config(
            &root_path,
            started,
            runtime.handle().clone(),
            shell.exit_sender(),
        );
    crate::shell::enable_links(&mut startup_config);
    let startup_links = StartupLinks::capture(&mut startup_config);
    let monitor = input_monitor(&shell);
    carry_out(requests, &runtime);
    let updater_slot: Arc<std::sync::Mutex<Option<Arc<crate::updater::Controller>>>> =
        Arc::default();
    let updater_store = Arc::clone(&updater_slot);
    let startup_error: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let startup_error_store = Arc::clone(&startup_error);
    let coordinator_root = root_path.clone();
    let handle = runtime.handle().clone();
    let following = runtime.spawn(async move {
        let Some(outcome) = crate::startup_progress::await_with_progress(
            coordinator_root,
            started,
            startup_host,
            view_ready_rx,
            connect_rx,
            &mut quitting,
        )
        .await
        else {
            return;
        };
        let (first, root) = match outcome {
            Ok(connected) => connected,
            Err(error) => {
                eprintln!("maka-desktop-shell: startup failed: {error}");
                *startup_error_store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(error);
                return;
            }
        };
        let directory = first
            .config
            .data_dir
            .as_ref()
            .expect("Host admission sets the client directory");
        let frame_autosave_name = format!("{TITLE} {}", directory.display());
        let (active_host_tx, active_host_rx) =
            watch::channel((first.endpoint.clone(), first.epoch));
        let (updating_tx, updating_rx) = watch::channel(false);
        let updater = crate::updater::Controller::new(
            root.path().to_path_buf(),
            directory.to_path_buf(),
            active_host_rx,
            updating_tx,
            shell.exit_sender(),
            shell.events.clone(),
            handle,
        );
        *updater_store.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&updater));
        let shell = shell.with_updater(updater);
        shell.enable_permission_restart(&first.bindings);
        let windows = permission_requests(&first);
        let reloading = first
            .config
            .context
            .get::<UiReload>()
            .expect("the admitted workbench owns its UI reload channel")
            .take_requests();
        let Connection {
            bindings,
            endpoint,
            epoch,
            config,
        } = first;
        let mut config = shell.attach(config);
        config.context = config.context.with(startup_links);
        let reload_config = config.clone();
        let permission_storage = permissions::ParentStorage::from(&config);
        with_running_view(move |view| {
            if let Some(window) = view.view().window() {
                let name = objc2_foundation::NSString::from_str(&frame_autosave_name);
                window.setFrameUsingName(&name);
                window.setFrameAutosaveName(&name);
            }
            view.load_with_config(config);
        });
        follow(
            bindings,
            endpoint,
            epoch,
            reload_config,
            reloading,
            permission_storage,
            root,
            shell,
            windows,
            quitting,
            active_host_tx,
            updating_rx,
        )
        .await;
    });
    let options = AppOptions {
        app_id: APP_ID.into(),
        title: TITLE.into(),
        size: SIZE,
        min_size: Some((MIN_SIZE.0 as i32, MIN_SIZE.1 as i32)),
        ..Default::default()
    };
    crate::screenshot::register(
        &options.components,
        MainThreadMarker::new().expect("the desktop shell runs on AppKit's main thread"),
    );
    let admitted_root = root_path;
    nsh_platform_macos::on_external_quit(MainThreadMarker::new().unwrap(), move |pid| {
        if let Some(sender) =
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                .and_then(|app| app.bundleIdentifier())
            && let Ok(shell) = std::env::current_exe().and_then(|p| p.canonicalize())
            && let Some(marker) = crate::reopen_marker(&shell)
            && let Err(error) =
                crate::record_settings_reopen(&marker, &admitted_root, Some(&sender.to_string()))
        {
            eprintln!("maka-desktop-shell: saving permission restart: {error}");
        }
    });
    let result = run_app_with_config(startup_config, options, move |is_active| {
        active.send_replace(is_active);
    });
    if let Some(monitor) = monitor {
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&monitor) };
    }
    permissions::close_all();
    key_mapping::clear_all();
    status_items::clear_all();
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    quit.send_replace(true);
    runtime
        .block_on(following)
        .map_err(|error| error.to_string())?;
    let updater_exit = updater_slot
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(updater) = updater_exit {
        updater.wait_for_in_flight_swap();
    }
    runtime.shutdown_background();
    if let Some(error) = startup_error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        return Err(error);
    }
    if result == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the AppKit window failed".into())
    }
}

pub fn run(first: Connection, root: Root, runtime: Runtime) -> Result<(), String> {
    crate::relaunch::remember_executable();
    let admitted_root = root.path().to_owned();
    let directory = first
        .config
        .data_dir
        .as_ref()
        .expect("Host admission sets the client directory");
    let frame_autosave_name = Some(format!("{TITLE} {}", directory.display()));
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (active_host_tx, active_host_rx) = watch::channel((first.endpoint.clone(), first.epoch));
    let (updating_tx, updating_rx) = watch::channel(false);
    let updater = crate::updater::Controller::new(
        root.path().to_path_buf(),
        directory.to_path_buf(),
        active_host_rx,
        updating_tx,
        shell.exit_sender(),
        shell.events.clone(),
        runtime.handle().clone(),
    );
    let updater_exit = Arc::clone(&updater);
    let shell = shell.with_updater(updater);
    let windows = permission_requests(&first);
    let reloading = first
        .config
        .context
        .get::<UiReload>()
        .expect("the admitted workbench owns its UI reload channel")
        .take_requests();
    let Connection {
        bindings,
        endpoint,
        epoch,
        config,
    } = first;
    let config = shell.attach(config);
    let reload_config = config.clone();
    let permission_storage = permissions::ParentStorage::from(&config);
    let monitor = input_monitor(&shell);
    carry_out(requests, &runtime);
    shell.enable_permission_restart(&bindings);
    let (quit, quitting) = watch::channel(false);
    let following = runtime.spawn(follow(
        bindings,
        endpoint,
        epoch,
        reload_config,
        reloading,
        permission_storage,
        root,
        shell,
        windows,
        quitting,
        active_host_tx,
        updating_rx,
    ));
    let options = AppOptions {
        app_id: APP_ID.into(),
        title: TITLE.into(),
        size: SIZE,
        min_size: Some((MIN_SIZE.0 as i32, MIN_SIZE.1 as i32)),
        frame_autosave_name,
        ..Default::default()
    };
    crate::screenshot::register(
        &options.components,
        MainThreadMarker::new().expect("the desktop shell runs on AppKit's main thread"),
    );
    nsh_platform_macos::on_external_quit(MainThreadMarker::new().unwrap(), move |pid| {
        if let Some(sender) =
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                .and_then(|app| app.bundleIdentifier())
            && let Ok(shell) = std::env::current_exe().and_then(|p| p.canonicalize())
            && let Some(marker) = crate::reopen_marker(&shell)
            && let Err(error) =
                crate::record_settings_reopen(&marker, &admitted_root, Some(&sender.to_string()))
        {
            eprintln!("maka-desktop-shell: saving permission restart: {error}");
        }
    });
    let result = run_app_with_config(config, options, move |is_active| {
        active.send_replace(is_active);
    });
    if let Some(monitor) = monitor {
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&monitor) };
    }
    permissions::close_all();
    key_mapping::clear_all();
    status_items::clear_all();
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    quit.send_replace(true);
    runtime
        .block_on(following)
        .map_err(|error| error.to_string())?;
    updater_exit.wait_for_in_flight_swap();
    runtime.shutdown_background();
    if result == std::process::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the AppKit window failed".into())
    }
}

/// Finds a visible standard workbench window (excluding the
/// hidden host window, panels, and AppKit's status-bar tray window).
fn visible_main_window(host_window: Option<&NSWindow>) -> Option<Retained<NSWindow>> {
    let mtm = MainThreadMarker::new()?;
    let windows = objc2_app_kit::NSApplication::sharedApplication(mtm).windows();
    let mut fallback = None;
    for window in windows {
        if host_window.is_some_and(|host| std::ptr::eq(&*window, host))
            || !window.isVisible()
            || window.isKindOfClass(objc2_app_kit::NSPanel::class())
            || window.level() != objc2_app_kit::NSNormalWindowLevel
            || !window.canBecomeMainWindow()
        {
            continue;
        }
        if window.isKeyWindow() || window.isMainWindow() {
            return Some(window);
        }
        fallback.get_or_insert(window);
    }
    fallback
}

fn permission_requests(connection: &Connection) -> mpsc::UnboundedReceiver<SystemPermissionWindow> {
    let (send, receive) = mpsc::unbounded_channel();
    connection.bindings.set_system_permission_windows(send);
    receive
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

#[allow(clippy::too_many_arguments)]
async fn follow(
    bindings: maka_workbench::bindings::Bindings,
    mut endpoint: std::path::PathBuf,
    mut epoch: uuid::Uuid,
    mut reload_config: nsh_engine::EngineConfig,
    mut reloading: mpsc::UnboundedReceiver<Request>,
    mut permission_storage: permissions::ParentStorage,
    root: Root,
    shell: Shell,
    mut windows: mpsc::UnboundedReceiver<SystemPermissionWindow>,
    mut quit: watch::Receiver<bool>,
    active_host: watch::Sender<(std::path::PathBuf, uuid::Uuid)>,
    mut updating: watch::Receiver<bool>,
) {
    let mut bindings = Some(bindings);
    let mut pause = Duration::from_secs(1);
    'connected: loop {
        let reached = Instant::now();
        let alive = Arc::new(AtomicBool::new(true));
        let stopped = host::stopped(endpoint.clone(), epoch);
        tokio::pin!(stopped);
        let mut accepting_windows = true;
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
                request = windows.recv(), if accepting_windows => {
                    if let Some(request) = request {
                        let alive = alive.clone();
                        let storage = permission_storage.clone();
                        if let Some(guide) = request.guide.clone() {
                            tokio::spawn(async move {
                                guide.closed().await;
                                with_running_view(move |_| {
                                    permissions::close_guide(Some(guide.id))
                                });
                            });
                        }
                        with_running_view(move |view| {
                            if alive.load(Ordering::Acquire) {
                                let host_window = view.view().window();
                                let workbench = visible_main_window(host_window.as_deref());
                                permissions::open(request, alive, &storage, workbench.as_deref());
                            }
                        });
                    } else { accepting_windows = false; }
                }
            }
        }
        alive.store(false, Ordering::Release);
        if let Some(current) = bindings.as_ref() {
            current.close_permission_guide();
        }
        if wait_while_updating(&mut updating, &mut quit).await {
            break 'connected;
        }
        // Main-thread barrier: no old engine or drag source survives into the
        // next connection. Quitting can end the standalone runner first.
        let (closed, closing) = tokio::sync::oneshot::channel();
        with_running_view(move |view| {
            permissions::close_all();
            let host_window = view.view().window();
            let visible_frame =
                visible_main_window(host_window.as_deref()).map(|window| window.frame());
            view.stop();
            key_mapping::clear_all();
            status_items::clear_all();
            crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
            if let (Some(frame), Some(window)) = (visible_frame, host_window.as_deref()) {
                // Keep the host window in the main window's place while reconnecting
                // without stealing focus from another app.
                window.setFrame_display(frame, false);
                window.orderFront(None);
            }
            let _ = closed.send(visible_frame.is_some());
        });
        let mut was_shown = tokio::select! {
            _ = quit.changed() => break,
            shown = closing => shown.unwrap_or(false),
        };
        host::detach(
            bindings.take().expect("a connected Host owns bindings"),
            &endpoint,
            epoch,
        )
        .await;
        let mut wait = reached.elapsed() < Duration::from_secs(60);
        if !wait {
            pause = Duration::from_secs(1);
        }
        let next = loop {
            if wait {
                tokio::select! {
                    _ = quit.changed() => break 'connected,
                    _ = tokio::time::sleep(pause) => {}
                }
                pause = (pause * 2).min(Duration::from_secs(30));
            }
            if wait_while_updating(&mut updating, &mut quit).await {
                break 'connected;
            }
            wait = true;
            // Finish an admitted attempt even when quitting; then detach it.
            match root.connect(tokio::runtime::Handle::current()).await {
                Ok(connection) => break connection,
                Err(error) => {
                    eprintln!("maka-desktop-shell: reconnecting: {error}");
                    // The tray left with the engine: a hidden window is the
                    // only way back while no Host answers.
                    with_running_view(|view| {
                        if let Some(window) = view.view().window()
                            && !window.isVisible()
                        {
                            window.makeKeyAndOrderFront(None);
                        }
                    });
                    was_shown = true;
                }
            }
            if *quit.borrow() {
                break 'connected;
            }
        };
        shell.enable_permission_restart(&next.bindings);
        windows = permission_requests(&next);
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
            break;
        }
        reloading = config
            .context
            .get::<UiReload>()
            .expect("the admitted workbench owns its UI reload channel")
            .take_requests();
        let config = shell.attach(config);
        reload_config = config.clone();
        permission_storage = permissions::ParentStorage::from(&config);
        if !was_shown {
            let mut params = config.host.params();
            params.insert("startHidden".into(), JsonValue::Bool(true));
            config.host.set_params(params);
        }
        with_running_view(move |view| {
            if let Some(window) = view.view().window() {
                window.orderOut(None);
            }
            view.load_with_config(config);
        });
    }
    if let Some(bindings) = bindings {
        if crate::relaunch::is_restarting() {
            host::detach(bindings, &endpoint, epoch).await;
        } else if !*updating.borrow() {
            host::quit(bindings).await;
        }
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
            with_running_view(move |view| {
                view.choose_directory(move |path| match path {
                    Some(path) => match path.to_str() {
                        Some(path) => call.resolve(JsonValue::from(path)),
                        None => call.reject("the folder's path is not valid UTF-8"),
                    },
                    None => call.resolve(JsonValue::Null),
                });
            });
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

fn handle_reload(request: Request, config: &nsh_engine::EngineConfig, alive: &Arc<AtomicBool>) {
    match request {
        Request::Pause(ready) => {
            let alive = Arc::clone(alive);
            with_running_view(move |view| {
                if !alive.load(Ordering::Acquire) {
                    let _ = ready.send(Err("the AppKit window is reconnecting".into()));
                    return;
                }
                view.pause_input(move |result| {
                    let _ = ready.send(result);
                });
            });
        }
        Request::Resume => {
            let alive = Arc::clone(alive);
            with_running_view(move |view| {
                if alive.load(Ordering::Acquire) {
                    view.resume_input();
                }
            });
        }
        Request::Reload => {
            let config = config.clone();
            let alive = Arc::clone(alive);
            with_running_view(move |view| {
                if !alive.load(Ordering::Acquire) {
                    return;
                }
                let visible = visible_main_window(view.view().window().as_deref()).is_some();
                let mut params = config.host.params();
                if visible {
                    params.remove("startHidden");
                } else {
                    params.insert("startHidden".into(), JsonValue::Bool(true));
                }
                config.host.set_params(params);
                view.stop();
                key_mapping::clear_all();
                status_items::clear_all();
                crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
                view.load_with_config(config);
            });
        }
    }
}

pub(crate) fn command_only(flags: objc2_app_kit::NSEventModifierFlags) -> bool {
    use objc2_app_kit::NSEventModifierFlags as Flags;
    flags.contains(Flags::Command)
        && !flags.intersects(Flags::Shift | Flags::Control | Flags::Option)
}
