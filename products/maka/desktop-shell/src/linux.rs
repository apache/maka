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

//! The GTK workbench window, including Host reconnection and UI reload.

use crate::{
    host::{self, Connection, Root},
    placement::Placement,
    shell::{APP_ID, MIN_SIZE, Requests, SIZE, Shell, TITLE},
};
use gtk::{gio, glib, prelude::*};
use maka_workbench::{
    bindings::Bindings,
    reload::{Request, UiReload},
};
use nsh_engine::{EngineConfig, JsonValue};
use nsh_platform_linux::{AppOptions, AppView, gtk4 as gtk, on_tray_lost, tray_registered};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, sync::watch};

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const RECONNECT_LIMIT: Duration = Duration::from_secs(30);
const STEADY: Duration = Duration::from_secs(60);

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

fn run_deferred(
    root_path: PathBuf,
    started: Instant,
    connect_rx: tokio::sync::oneshot::Receiver<Result<(Connection, Root), String>>,
    runtime: tokio::runtime::Runtime,
) -> Result<(), String> {
    crate::relaunch::remember_executable();
    let runtime_slot = Rc::new(RefCell::new(Some(runtime)));
    let handle = runtime_slot
        .borrow()
        .as_ref()
        .expect("runtime initialized")
        .handle()
        .clone();
    let detach_slot: Rc<RefCell<Option<Detach>>> = Rc::new(RefCell::new(None));
    let updater_slot: Rc<RefCell<Option<std::sync::Arc<crate::updater::Controller>>>> =
        Rc::new(RefCell::new(None));
    let updating_slot: Rc<RefCell<Option<watch::Receiver<bool>>>> = Rc::new(RefCell::new(None));
    let startup_error_slot: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let (quit_tx, quit_rx) = watch::channel(false);
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (startup_exit_tx, startup_exit_rx) = tokio::sync::mpsc::unbounded_channel();
    let (startup_config, startup_host, view_ready_rx) =
        crate::startup_progress::build_startup_config(
            &root_path,
            started,
            handle.clone(),
            startup_exit_tx,
        );
    glib::set_prgname(Some(APP_ID));
    let app = build_gtk_application();
    let active_view = Rc::new(RefCell::new(Weak::new()));
    let pending_uri: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(invitation_arg()));
    wire_open_handler(&app, &active_view, &pending_uri);
    let pending = RefCell::new(Some((
        startup_config,
        startup_host,
        view_ready_rx,
        connect_rx,
        requests,
        startup_exit_rx,
        quit_rx,
    )));
    let runtime_activate = Rc::clone(&runtime_slot);
    let detach_activate = Rc::clone(&detach_slot);
    let updater_activate = Rc::clone(&updater_slot);
    let updating_activate = Rc::clone(&updating_slot);
    let startup_error_activate = Rc::clone(&startup_error_slot);
    let quit_activate = quit_tx.clone();
    app.connect_activate(move |app| {
        let Some((
            startup_config,
            startup_host,
            view_ready_rx,
            connect_rx,
            requests,
            mut startup_exit_rx,
            mut quit_rx,
        )) = pending.take()
        else {
            if let Some(window) = app.active_window() {
                window.present();
            }
            return;
        };
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(TITLE)
            .default_width(SIZE.0)
            .default_height(SIZE.1)
            .build();
        window.set_size_request(MIN_SIZE.0 as i32, MIN_SIZE.1 as i32);
        let view = AppView::new(AppOptions {
            app_id: APP_ID.into(),
            title: TITLE.into(),
            size: SIZE,
            ..Default::default()
        });
        window.set_child(Some(&view.widget()));
        view.load_with_config(startup_config);
        let focus = active.clone();
        window.connect_is_active_notify(move |window| {
            focus.send_replace(window.is_active());
        });
        let close_quit = quit_activate.clone();
        let connected_quit: Rc<RefCell<Option<Rc<Quit>>>> = Rc::new(RefCell::new(None));
        let close_connected = Rc::clone(&connected_quit);
        window.connect_close_request(move |window| {
            if let Some(quit) = close_connected.borrow().as_ref() {
                return quit.close_request(window);
            }
            let _ = close_quit.send(true);
            glib::Propagation::Proceed
        });
        let exit_window = window.downgrade();
        let exit_app = app.clone();
        let exit_signal = quit_activate.clone();
        glib::MainContext::default().spawn_local(async move {
            if startup_exit_rx.recv().await.is_some() {
                let _ = exit_signal.send(true);
                if let Some(window) = exit_window.upgrade() {
                    window.destroy();
                }
                exit_app.quit();
            }
        });
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let poll_root = root_path.clone();
        handle.spawn(async move {
            let outcome = crate::startup_progress::await_with_progress(
                poll_root,
                started,
                startup_host,
                view_ready_rx,
                connect_rx,
                &mut quit_rx,
            )
            .await;
            let _ = done_tx.send(outcome);
        });
        let window_ref = window.downgrade();
        let app_ref = app.clone();
        let shell_ref = shell.clone();
        let handle_ref = handle.clone();
        let runtime_ref = Rc::clone(&runtime_activate);
        let detach_ref = Rc::clone(&detach_activate);
        let updater_ref = Rc::clone(&updater_activate);
        let updating_ref = Rc::clone(&updating_activate);
        let startup_error_ref = Rc::clone(&startup_error_activate);
        let view_slot = Rc::clone(&active_view);
        let uri_slot = Rc::clone(&pending_uri);
        glib::MainContext::default().spawn_local(async move {
            let Ok(Some(outcome)) = done_rx.await else {
                return;
            };
            let (first, root) = match outcome {
                Ok(connected) => connected,
                Err(error) => {
                    eprintln!("maka-desktop-shell: startup failed: {error}");
                    *startup_error_ref.borrow_mut() = Some(error);
                    return;
                }
            };
            let Some(window) = window_ref.upgrade() else {
                return;
            };
            let Some(runtime) = runtime_ref.borrow_mut().take() else {
                return;
            };
            let Connection {
                bindings,
                config,
                endpoint,
                epoch,
            } = first;
            let data_dir = config
                .data_dir
                .clone()
                .expect("Host admission sets the client directory");
            let placement = Placement::new(&data_dir);
            let detach = Detach::new(bindings, runtime);
            let (active_host_tx, active_host_rx) = watch::channel((endpoint.clone(), epoch));
            let (updating_tx, updating_rx) = watch::channel(false);
            let updater = crate::updater::Controller::new(
                root.path().to_path_buf(),
                data_dir,
                active_host_rx,
                updating_tx,
                shell_ref.exit_sender(),
                shell_ref.events.clone(),
                handle_ref.clone(),
            );
            *updater_ref.borrow_mut() = Some(std::sync::Arc::clone(&updater));
            *updating_ref.borrow_mut() = Some(updating_rx.clone());
            *detach_ref.borrow_mut() = Some(detach.clone());
            let shell = shell_ref.with_updater(updater);
            let current = ConnectedView::new((endpoint, epoch), shell.attach(config));
            placement.restore(&window);
            view.load_with_config(current.config.clone());
            *view_slot.borrow_mut() = Rc::downgrade(&view);
            if let Some(uri) = uri_slot.borrow_mut().take() {
                view.open_url(&uri);
            }
            let quit = Rc::new(Quit {
                residency: Cell::new(Residency::Running),
                placement,
                view: view.clone(),
                detach: detach.clone(),
            });
            *connected_quit.borrow_mut() = Some(Rc::clone(&quit));
            restore_when_tray_lost(&window, &quit);
            install_shortcuts(&app_ref, &window, &quit);
            carry_out(requests, &window, &view, quit);
            follow(
                window.downgrade(),
                view,
                current,
                root,
                handle_ref,
                detach,
                shell,
                active_host_tx,
                updating_rx,
            );
        });
        window.present();
    });
    let result = run_gtk_application(&app);
    let _ = quit_tx.send(true);
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    if let Some(updater) = updater_slot.borrow_mut().take() {
        updater.wait_for_in_flight_swap();
    }
    if let Some(detach) = detach_slot.borrow_mut().take() {
        let updating = updating_slot
            .borrow()
            .as_ref()
            .is_some_and(|rx| *rx.borrow());
        let disposition = ShutdownDisposition::resolve(updating, crate::relaunch::is_restarting());
        glib::MainContext::default().block_on(detach.start(disposition));
    } else if let Some(runtime) = runtime_slot.borrow_mut().take() {
        runtime.shutdown_background();
    }
    if let Some(error) = startup_error_slot.borrow_mut().take() {
        return Err(error);
    }
    if result == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the GTK window failed".into())
    }
}

fn invitation_arg() -> Option<String> {
    std::env::args_os().skip(1).find_map(|arg| {
        let uri = arg.to_str()?;
        uri.starts_with("maka://room-invite/v1?")
            .then(|| uri.to_owned())
    })
}

fn build_gtk_application() -> gtk::Application {
    let flags = if std::env::var_os("MAKA_HOST_ROOT").is_some() {
        gio::ApplicationFlags::NON_UNIQUE | gio::ApplicationFlags::HANDLES_OPEN
    } else {
        gio::ApplicationFlags::HANDLES_OPEN
    };
    gtk::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build()
}

fn wire_open_handler(
    app: &gtk::Application,
    active_view: &Rc<RefCell<Weak<AppView>>>,
    pending_uri: &Rc<RefCell<Option<String>>>,
) {
    let view_slot = Rc::clone(active_view);
    let uri_slot = Rc::clone(pending_uri);
    app.connect_open(move |app, files, _| {
        let uri = files.iter().find_map(|file| {
            let uri = file.uri();
            uri.as_str()
                .starts_with("maka://room-invite/v1?")
                .then(|| uri.to_string())
        });
        if let Some(uri) = uri {
            if let Some(view) = view_slot.borrow().upgrade() {
                view.open_url(&uri);
            } else {
                *uri_slot.borrow_mut() = Some(uri);
            }
        }
        if let Some(window) = app.active_window() {
            window.present();
        } else {
            app.activate();
        }
    });
}

fn run_gtk_application(app: &gtk::Application) -> glib::ExitCode {
    let mut args = vec!["maka-desktop-shell".to_owned()];
    if let Some(uri) = invitation_arg() {
        args.push(uri);
    }
    app.run_with_args(&args)
}

fn run(first: Connection, root: Root, runtime: tokio::runtime::Runtime) -> Result<(), String> {
    crate::relaunch::remember_executable();
    let Connection {
        bindings,
        config,
        endpoint,
        epoch,
    } = first;
    let data_dir = config
        .data_dir
        .clone()
        .expect("Host admission sets the client directory");
    let placement = Placement::new(&data_dir);
    let handle = runtime.handle().clone();
    let detach = Detach::new(bindings, runtime);
    let (active, foreground) = watch::channel(false);
    let (shell, requests) = Shell::new(foreground);
    let (active_host_tx, active_host_rx) = watch::channel((endpoint.clone(), epoch));
    let (updating_tx, updating_rx) = watch::channel(false);
    let updater = crate::updater::Controller::new(
        root.path().to_path_buf(),
        data_dir,
        active_host_rx,
        updating_tx,
        shell.exit_sender(),
        shell.events.clone(),
        handle.clone(),
    );
    let updater_exit = std::sync::Arc::clone(&updater);
    let shell = shell.with_updater(updater);
    glib::set_prgname(Some(APP_ID));
    let app = build_gtk_application();
    let active_view = Rc::new(RefCell::new(Weak::new()));
    let pending_uri: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(invitation_arg()));
    wire_open_handler(&app, &active_view, &pending_uri);
    let start = RefCell::new(Some((config, placement, endpoint, epoch, root, requests)));
    let closing = detach.clone();
    let updating_exit = updating_rx.clone();
    app.connect_activate(move |app| {
        let Some((config, placement, endpoint, epoch, root, requests)) = start.take() else {
            if let Some(window) = app.active_window() {
                window.present();
            }
            return;
        };
        let current = ConnectedView::new((endpoint, epoch), shell.attach(config));
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(TITLE)
            .default_width(SIZE.0)
            .default_height(SIZE.1)
            .build();
        window.set_size_request(MIN_SIZE.0 as i32, MIN_SIZE.1 as i32);
        let view = AppView::new(AppOptions {
            app_id: APP_ID.into(),
            title: TITLE.into(),
            size: SIZE,
            ..Default::default()
        });
        window.set_child(Some(&view.widget()));
        placement.restore(&window);
        view.load_with_config(current.config.clone());
        *active_view.borrow_mut() = Rc::downgrade(&view);
        if let Some(uri) = pending_uri.borrow_mut().take() {
            view.open_url(&uri);
        }
        let focus = active.clone();
        window.connect_is_active_notify(move |window| {
            focus.send_replace(window.is_active());
        });
        let follow_detach = closing.clone();
        let quit = Rc::new(Quit {
            residency: Cell::new(Residency::Running),
            placement,
            view: view.clone(),
            detach: closing.clone(),
        });
        restore_when_tray_lost(&window, &quit);
        let closing = quit.clone();
        window.connect_close_request(move |window| closing.close_request(window));
        install_shortcuts(app, &window, &quit);
        carry_out(requests, &window, &view, quit);
        follow(
            window.downgrade(),
            view,
            current,
            root,
            handle.clone(),
            follow_detach,
            shell.clone(),
            active_host_tx.clone(),
            updating_rx.clone(),
        );
        window.present();
    });
    let result = run_gtk_application(&app);
    crate::leases::clear_all(crate::leases::RevokeReason::ShellShutdown);
    updater_exit.wait_for_in_flight_swap();
    // Run host::quit only after GTK exits and any in-flight update swap settles,
    // matching AppKit and Direct2D so closing never races the live UI.
    let disposition =
        ShutdownDisposition::resolve(*updating_exit.borrow(), crate::relaunch::is_restarting());
    glib::MainContext::default().block_on(detach.start(disposition));
    if result == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err("the GTK window failed".into())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Residency {
    Running,
    TrayLost,
    Quitting,
}

/// Ends the application: closing only hides the window while a tray can
/// bring it back.
struct Quit {
    residency: Cell<Residency>,
    placement: Placement,
    view: Rc<AppView>,
    detach: Detach,
}
impl Quit {
    fn close_request(&self, window: &gtk::ApplicationWindow) -> glib::Propagation {
        if self.residency.get() == Residency::Quitting {
            return glib::Propagation::Stop;
        }
        if tray_registered() {
            self.residency.set(Residency::Running);
            self.placement.save(window);
            self.view.main_close_request()
        } else {
            self.run(window);
            glib::Propagation::Stop
        }
    }

    fn run(&self, window: &gtk::ApplicationWindow) {
        if self.residency.replace(Residency::Quitting) == Residency::Quitting {
            return;
        }
        self.detach.mark_quitting();
        let app = window
            .application()
            .expect("the window belongs to its application");
        self.placement.save(window);
        for window in app.windows() {
            window.set_visible(false);
        }
        self.view.stop();
        window.set_child(None::<&gtk::Widget>);
        window.destroy();
        app.quit();
    }
}

// A tray can disappear before the engine's deferred hide reaches GTK.
fn restore_when_tray_lost(window: &gtk::ApplicationWindow, quit: &Rc<Quit>) {
    let owner = Rc::downgrade(quit);
    window.connect_visible_notify(move |window| {
        if let Some(quit) = owner.upgrade() {
            restore_if_unreachable(window, &quit);
        }
    });
    let window = window.downgrade();
    let owner = Rc::downgrade(quit);
    on_tray_lost(move || {
        if let (Some(window), Some(quit)) = (window.upgrade(), owner.upgrade())
            && quit.residency.get() != Residency::Quitting
        {
            quit.residency.set(Residency::TrayLost);
            restore_if_unreachable(&window, &quit);
        }
    });
}

fn restore_if_unreachable(window: &gtk::ApplicationWindow, quit: &Quit) {
    if quit.residency.get() != Residency::TrayLost {
        return;
    }
    if tray_registered() {
        quit.residency.set(Residency::Running);
    } else if !window.is_visible() {
        window.present();
    }
}

fn carry_out(
    requests: Requests,
    window: &gtk::ApplicationWindow,
    view: &Rc<AppView>,
    quit: Rc<Quit>,
) {
    let Requests {
        mut exits,
        mut folders,
        mut text_sizes,
        mut font_weights,
    } = requests;
    let context = glib::MainContext::default();
    let weak = window.downgrade();
    context.spawn_local(async move {
        if exits.recv().await.is_some()
            && let Some(window) = weak.upgrade()
        {
            quit.run(&window);
        }
    });
    let weak = window.downgrade();
    context.spawn_local(async move {
        while let Some(call) = folders.recv().await {
            let Some(window) = weak.upgrade() else {
                call.reject("the window is closing");
                return;
            };
            let dialog = gtk::FileDialog::builder().title("Choose a folder").build();
            match dialog.select_folder_future(Some(&window)).await {
                Ok(file) => match file.path() {
                    Some(path) => match path.to_str() {
                        Some(path) => call.resolve(JsonValue::from(path)),
                        None => call.reject("the folder's path is not valid UTF-8"),
                    },
                    None => call.reject("the selected folder is not a local path"),
                },
                Err(error)
                    if error.matches(gtk::DialogError::Dismissed)
                        || error.matches(gtk::DialogError::Cancelled) =>
                {
                    call.resolve(JsonValue::Null)
                }
                Err(error) => call.reject(error.to_string()),
            }
        }
    });
    let weak = Rc::downgrade(view);
    context.spawn_local(async move {
        while let Some(scale) = text_sizes.recv().await {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.set_font_scale(Some(scale));
        }
    });
    let weak = Rc::downgrade(view);
    context.spawn_local(async move {
        while let Some(offset) = font_weights.recv().await {
            let Some(view) = weak.upgrade() else {
                return;
            };
            view.set_font_weight_offset(Some(offset));
        }
    });
}

fn install_shortcuts(app: &gtk::Application, window: &gtk::ApplicationWindow, quit: &Rc<Quit>) {
    let close = gio::SimpleAction::new("close", None);
    let weak = window.downgrade();
    close.connect_activate(move |_, _| {
        if let Some(window) = weak.upgrade() {
            window.close();
        }
    });
    window.add_action(&close);
    let quitting = gio::SimpleAction::new("quit", None);
    let weak = window.downgrade();
    let quit = quit.clone();
    quitting.connect_activate(move |_, _| {
        if let Some(window) = weak.upgrade() {
            quit.run(&window);
        }
    });
    app.add_action(&quitting);
    app.set_accels_for_action("app.quit", &["<Control>q"]);
    let fullscreen = gio::SimpleAction::new("fullscreen", None);
    let weak = window.downgrade();
    fullscreen.connect_activate(move |_, _| {
        if let Some(window) = weak.upgrade() {
            window.set_fullscreened(!window.is_fullscreen());
        }
    });
    window.add_action(&fullscreen);
    app.set_accels_for_action("win.fullscreen", &["F11"]);
    let close = gtk::ShortcutController::new();
    close.set_propagation_phase(gtk::PropagationPhase::Bubble);
    close.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>w"),
        Some(gtk::NamedAction::new("win.close")),
    ));
    window.add_controller(close);
}

struct ConnectedView {
    host: (PathBuf, uuid::Uuid),
    config: EngineConfig,
    reloading: tokio::sync::mpsc::UnboundedReceiver<Request>,
}
impl ConnectedView {
    fn new(host: (PathBuf, uuid::Uuid), config: EngineConfig) -> Self {
        let reloading = config
            .context
            .get::<UiReload>()
            .expect("the admitted workbench owns its UI reload channel")
            .take_requests();
        Self {
            host,
            config,
            reloading,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn follow(
    window: glib::WeakRef<gtk::ApplicationWindow>,
    view: Rc<AppView>,
    mut current: ConnectedView,
    root: Root,
    runtime: Handle,
    detach: Detach,
    shell: Shell,
    active_host: watch::Sender<(PathBuf, uuid::Uuid)>,
    mut updating: watch::Receiver<bool>,
) {
    glib::MainContext::default().spawn_local(async move {
        let mut pause = FIRST_PAUSE;
        loop {
            let reached = Instant::now();
            let (endpoint, epoch) = current.host.clone();
            let mut stopped = runtime.spawn(host::stopped(endpoint, epoch));
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    request = current.reloading.recv() => {
                        let Some(request) = request else { return; };
                        if detach.is_quitting() { return; }
                        match request {
                            Request::Pause(ready) => view.pause_input(move |result| { let _ = ready.send(result); }),
                            Request::Resume => view.resume_input(),
                            Request::Reload => {
                                crate::leases::clear_all(
                                    crate::leases::RevokeReason::ConnectionClosed,
                                );
                                view.load_with_config(current.config.clone());
                            }
                        }
                    }
                }
            }
            while *updating.borrow_and_update() {
                if detach.is_quitting() || window.upgrade().is_none() {
                    return;
                }
                if updating.changed().await.is_err() {
                    return;
                }
            }
            if detach.is_quitting() || window.upgrade().is_none() {
                return;
            }
            crate::leases::clear_all(crate::leases::RevokeReason::ConnectionClosed);
            let Some((stale, moving)) = detach.take() else { return; };
            let _ = detach.close(stale).await;
            drop(moving);
            if detach.is_quitting() || window.upgrade().is_none() {
                return;
            }
            let mut wait = reached.elapsed() < STEADY;
            if !wait { pause = FIRST_PAUSE; }
            let (connection, moving) = loop {
                if wait {
                    glib::timeout_future(pause).await;
                    pause = (pause * 2).min(RECONNECT_LIMIT);
                }
                while *updating.borrow_and_update() {
                    if detach.is_quitting() || window.upgrade().is_none() {
                        return;
                    }
                    if updating.changed().await.is_err() {
                        return;
                    }
                }
                wait = true;
                let Some(moving) = detach.moving() else { return; };
                let (root, handle) = (root.clone(), runtime.clone());
                match runtime.spawn(async move { root.connect(handle).await }).await {
                    Ok(Ok(connection)) => break (connection, moving),
                    Ok(Err(error)) => eprintln!("maka-desktop-shell: reconnecting: {error}"),
                    Err(error) => eprintln!("maka-desktop-shell: reconnecting: {error}"),
                }
            };
            let Connection { bindings, config, endpoint, epoch } = connection;
            match detach.put(bindings) {
                PutResult::Accepted => {}
                PutResult::DeferredToShutdown => return,
                PutResult::QuitNow(bindings) => {
                    match ShutdownDisposition::resolve(
                        *updating.borrow(),
                        crate::relaunch::is_restarting(),
                    ) {
                        ShutdownDisposition::Quit => {
                            let _ = runtime.spawn(host::quit(bindings)).await;
                        }
                        ShutdownDisposition::Detach => {
                            let _ = runtime.spawn(detach_bindings(bindings)).await;
                        }
                        ShutdownDisposition::Drop => {}
                    }
                    return;
                }
            }
            drop(moving);
            active_host.send_replace((endpoint.clone(), epoch));
            current = ConnectedView::new((endpoint, epoch), shell.attach(config));
            if window.upgrade().is_none() { return; }
            view.load_with_config(current.config.clone());
        }
    });
}

/// Detaches the client once: its tasks stop and its Host connection closes.
#[derive(Clone)]
struct Detach(Rc<RefCell<DetachState>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShutdownDisposition {
    Quit,
    Detach,
    Drop,
}

impl ShutdownDisposition {
    fn resolve(updating: bool, restarting: bool) -> Self {
        if updating {
            Self::Drop
        } else if restarting {
            Self::Detach
        } else {
            Self::Quit
        }
    }
}

async fn detach_bindings(bindings: Bindings) {
    match tokio::time::timeout(host::DETACH_LIMIT, bindings.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("maka-desktop-shell: Host cleanup: {error}"),
        Err(_) => eprintln!("maka-desktop-shell: Host cleanup did not finish in time"),
    }
}

enum PutResult {
    Accepted,
    /// Quit started before GTK exited; bindings are parked for post-exit detach.
    DeferredToShutdown,
    /// Post-exit detach is already waiting on `moving`; caller must quit now.
    QuitNow(Bindings),
}

struct DetachState {
    /// The client's bindings; out while the window moves to another Host.
    bindings: Option<Bindings>,
    /// Set once shutdown begins so reconnection stops before GTK exits.
    quitting: bool,
    /// Set by the first post-exit [`Detach::start`].
    started: bool,
    /// Set while the window moves its client to another Host; see [`Moving`].
    moving: watch::Sender<bool>,
    /// Runs the bindings until the process ends.
    runtime: tokio::runtime::Runtime,
    done: watch::Sender<bool>,
}

impl Detach {
    fn new(bindings: Bindings, runtime: tokio::runtime::Runtime) -> Self {
        Self(Rc::new(RefCell::new(DetachState {
            bindings: Some(bindings),
            quitting: false,
            started: false,
            moving: watch::Sender::new(false),
            runtime,
            done: watch::Sender::new(false),
        })))
    }

    fn mark_quitting(&self) {
        self.0.borrow_mut().quitting = true;
    }

    fn is_quitting(&self) -> bool {
        self.0.borrow().quitting
    }

    /// Starts detaching (once) after GTK exits and returns a future that ends when it has.
    fn start(&self, disposition: ShutdownDisposition) -> impl Future<Output = ()> + use<> {
        let mut state = self.0.borrow_mut();
        if !state.started {
            state.quitting = true;
            state.started = true;
            let done = state.done.clone();
            match (state.bindings.take(), disposition) {
                (Some(bindings), ShutdownDisposition::Quit) => {
                    state.runtime.spawn(async move {
                        host::quit(bindings).await;
                        done.send_replace(true);
                    });
                }
                (Some(bindings), ShutdownDisposition::Detach) => {
                    state.runtime.spawn(async move {
                        detach_bindings(bindings).await;
                        done.send_replace(true);
                    });
                }
                (Some(_bindings), ShutdownDisposition::Drop) => {
                    done.send_replace(true);
                }
                // Between two Hosts no client is connected; a move under way
                // (the stale client closing, or the next Host being reached)
                // finishes first.
                (None, _) => {
                    let mut moving = state.moving.subscribe();
                    state.runtime.spawn(async move {
                        let _ = moving.wait_for(|moving| !*moving).await;
                        done.send_replace(true);
                    });
                }
            }
        }
        let mut done = state.done.subscribe();
        async move {
            let _ = done.wait_for(|done| *done).await;
        }
    }

    /// Takes the bindings whose Host stopped, starting a move; `None` once
    /// quitting.
    fn take(&self) -> Option<(Bindings, Moving)> {
        let moving = self.moving()?;
        let bindings = self.0.borrow_mut().bindings.take()?;
        Some((bindings, moving))
    }

    /// Starts a move to another Host; `None` once quitting.
    fn moving(&self) -> Option<Moving> {
        let state = self.0.borrow();
        if state.quitting {
            return None;
        }
        state.moving.send_replace(true);
        Some(Moving(state.moving.clone()))
    }

    /// Gives the client the next Host's bindings, or parks/returns them during quit.
    fn put(&self, bindings: Bindings) -> PutResult {
        let mut state = self.0.borrow_mut();
        if state.started {
            return PutResult::QuitNow(bindings);
        }
        state.bindings = Some(bindings);
        if state.quitting {
            PutResult::DeferredToShutdown
        } else {
            PutResult::Accepted
        }
    }

    /// Closes `bindings` taken from the window, whatever their Host
    /// answers, within [`host::DETACH_LIMIT`].
    fn close(&self, bindings: Bindings) -> tokio::task::JoinHandle<()> {
        self.0.borrow().runtime.spawn(async move {
            let _ = tokio::time::timeout(host::DETACH_LIMIT, bindings.close()).await;
        })
    }
}

/// A move of the window's client to another Host. Quitting waits for its
/// result so any newly admitted Host receives the same quit request.
struct Moving(watch::Sender<bool>);

impl Drop for Moving {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}
