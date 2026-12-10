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

//! The workbench-to-window command protocol.

use nsh_engine::{EngineConfig, HostCall, HostChannel, JsonValue};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub(crate) const APP_ID: &str = "org.apache.maka.desktop";
pub(crate) const WILL_QUIT_EVENT: &str = "desktop.willQuit";

/// Shared slot holding the active workbench's HostChannel for shell-to-JS events.
pub(crate) type ShellEvents = Arc<Mutex<Option<HostChannel>>>;

pub(crate) fn emit_will_quit(events: &Mutex<Option<HostChannel>>) {
    if let Some(channel) = events.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = channel.send(WILL_QUIT_EVENT, JsonValue::Bool(true));
    }
}
pub(crate) const TITLE: &str = "Maka";
/// The narrowest layout the workbench folds its sidebar for.
pub(crate) const MIN_SIZE: (f32, f32) = (640., 480.);

pub(crate) const SIZE: (i32, i32) = (1280, 820);

/// What the workbench asks of its window, for the window to carry out.
pub(crate) struct Requests {
    pub(crate) exits: tokio::sync::mpsc::UnboundedReceiver<()>,
    pub(crate) folders: tokio::sync::mpsc::UnboundedReceiver<HostCall>,
    pub(crate) text_sizes: tokio::sync::mpsc::UnboundedReceiver<f32>,
    pub(crate) font_weights: tokio::sync::mpsc::UnboundedReceiver<i16>,
}

pub(crate) fn parse_font_weight_offset(data: &JsonValue) -> Option<i16> {
    data["offset"]
        .as_i64()
        .filter(|offset| (-200..=200).contains(offset))
        .map(|offset| offset as i16)
}

/// What the window gives each workbench it loads, beside its Host.
#[derive(Clone)]
pub(crate) struct Shell {
    /// Whether the window is active.
    foreground: watch::Receiver<bool>,
    /// Closes the window.
    exit: tokio::sync::mpsc::UnboundedSender<()>,
    /// Asks for a folder with the system's dialog.
    folder: tokio::sync::mpsc::UnboundedSender<HostCall>,
    text_size: tokio::sync::mpsc::UnboundedSender<f32>,
    font_weight: tokio::sync::mpsc::UnboundedSender<i16>,
    /// The loaded workbench's host channel for shell events.
    pub(crate) events: ShellEvents,
    #[cfg(windows)]
    pub(crate) launcher_ctrl: Arc<std::sync::atomic::AtomicBool>,
    updater: Option<Arc<crate::updater::Controller>>,
}

impl Shell {
    pub(crate) fn new(foreground: watch::Receiver<bool>) -> (Self, Requests) {
        let (exit, exits) = tokio::sync::mpsc::unbounded_channel();
        let (folder, folders) = tokio::sync::mpsc::unbounded_channel();
        let (text_size, text_sizes) = tokio::sync::mpsc::unbounded_channel();
        let (font_weight, font_weights) = tokio::sync::mpsc::unbounded_channel();
        let shell = Self {
            foreground,
            exit,
            folder,
            text_size,
            font_weight,
            events: Arc::default(),
            #[cfg(windows)]
            launcher_ctrl: Arc::default(),
            updater: None,
        };
        let requests = Requests {
            exits,
            folders,
            text_sizes,
            font_weights,
        };
        (shell, requests)
    }

    pub(crate) fn exit_sender(&self) -> tokio::sync::mpsc::UnboundedSender<()> {
        self.exit.clone()
    }

    pub(crate) fn with_updater(mut self, updater: Arc<crate::updater::Controller>) -> Self {
        self.updater = Some(updater);
        self
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn enable_permission_restart(&self, bindings: &maka_workbench::bindings::Bindings) {
        if let Some(controller) = self.updater.clone()
            && crate::appkit::relaunch::supported()
        {
            bindings.set_permission_restart(move |reply| {
                crate::appkit::relaunch::restart(reply, controller.clone())
            });
        }
    }

    pub(crate) fn attach(&self, mut config: EngineConfig) -> EngineConfig {
        config.context = config
            .context
            .with(maka_workbench::Foreground(self.foreground.clone()));
        let exit = self.exit.clone();
        let quit_events = Arc::clone(&self.events);
        config.host.handle("desktop.quit", move |call| {
            emit_will_quit(&quit_events);
            if exit.send(()).is_ok() {
                call.resolve(JsonValue::Null);
            } else {
                call.reject("the window is closing");
            }
        });
        let folder = self.folder.clone();
        config.host.handle("workspace.chooseFolder", move |call| {
            if let Err(error) = folder.send(call) {
                error.0.reject("the window is closing");
            }
        });
        let text_size = self.text_size.clone();
        config.host.handle(
            "appearance.textSize",
            move |call| match call.data()["scale"].as_f64().map(|scale| scale as f32) {
                Some(scale) if scale.is_finite() && scale > 0.0 => {
                    if text_size.send(scale).is_ok() {
                        call.resolve(JsonValue::Null);
                    } else {
                        call.reject("the window is closing");
                    }
                }
                _ => call.reject("expected a finite positive text scale"),
            },
        );
        let font_weight = self.font_weight.clone();
        config.host.handle(
            "appearance.fontWeight",
            move |call| match parse_font_weight_offset(call.data()) {
                Some(offset) => {
                    if font_weight.send(offset).is_ok() {
                        call.resolve(JsonValue::Null);
                    } else {
                        call.reject("the window is closing");
                    }
                }
                None => call.reject("expected an integer font weight offset in -200..=200"),
            },
        );
        #[cfg(target_os = "macos")]
        config
            .host
            .handle("screenshot.chooseFolder", crate::screenshot::choose_folder);
        #[cfg(windows)]
        config.host.handle(
            "screenshot.chooseFolder",
            crate::direct2d::choose_local_folder,
        );
        #[cfg(target_os = "macos")]
        config.host.handle("quickLauncher.commandHeld", |call| {
            call.resolve(JsonValue::Bool(crate::appkit::command_only(
                objc2_app_kit::NSEvent::modifierFlags_class(),
            )));
        });
        #[cfg(windows)]
        let held = self.launcher_ctrl.clone();
        #[cfg(windows)]
        config
            .host
            .handle("quickLauncher.commandHeld", move |call| {
                call.resolve(JsonValue::Bool(
                    held.load(std::sync::atomic::Ordering::Acquire),
                ));
            });
        #[cfg(windows)]
        config
            .host
            .handle("screenshot.capture", crate::screenshot_windows::capture);
        #[cfg(windows)]
        config
            .host
            .handle("screenshot.release", crate::screenshot_windows::release);
        if let Some(updater) = self.updater.clone() {
            let state_controller = Arc::clone(&updater);
            config.host.handle("updater.state", move |call| {
                call.resolve(state_controller.snapshot_json());
            });
            let check_controller = Arc::clone(&updater);
            config.host.handle("updater.check", move |call| {
                let controller = Arc::clone(&check_controller);
                check_controller.runtime().spawn(async move {
                    let snapshot = controller.check(true).await;
                    call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null));
                });
            });
            let download_controller = Arc::clone(&updater);
            config.host.handle("updater.download", move |call| {
                let controller = Arc::clone(&download_controller);
                download_controller.runtime().spawn(async move {
                    match controller.download().await {
                        Ok(snapshot) => {
                            call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null))
                        }
                        Err(error) => call.reject(error),
                    }
                });
            });
            let install_controller = Arc::clone(&updater);
            config
                .host
                .handle("updater.installAndRestart", move |call| {
                    let controller = Arc::clone(&install_controller);
                    install_controller.runtime().spawn(async move {
                        match controller.install_and_restart().await {
                            Ok(()) => call.resolve(JsonValue::Null),
                            Err(error) => call.reject(error),
                        }
                    });
                });
            let prefs_controller = Arc::clone(&updater);
            config.host.handle("updater.setPreferences", move |call| {
                let patch = match serde_json::from_value::<
                    crate::updater::prefs::UpdaterPreferencesPatch,
                >(call.data().clone())
                {
                    Ok(patch) => patch,
                    Err(error) => {
                        call.reject(format!("Invalid updater preferences: {error}"));
                        return;
                    }
                };
                let controller = Arc::clone(&prefs_controller);
                prefs_controller.runtime().spawn(async move {
                    match controller.set_preferences(patch).await {
                        Ok(snapshot) => {
                            call.resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null))
                        }
                        Err(error) => call.reject(error),
                    }
                });
            });
            let cancel_controller = Arc::clone(&updater);
            config
                .host
                .handle("updater.cancelScheduledRestart", move |call| {
                    let controller = Arc::clone(&cancel_controller);
                    cancel_controller.runtime().spawn(async move {
                        match controller.cancel_scheduled_restart().await {
                            Ok(snapshot) => call
                                .resolve(serde_json::to_value(snapshot).unwrap_or(JsonValue::Null)),
                            Err(error) => call.reject(error),
                        }
                    });
                });
        }
        let host_runtime = config.runtime.clone().or_else(|| {
            self.updater
                .as_ref()
                .map(|updater| updater.runtime().clone())
        });
        crate::leases::register(&config.host);
        crate::key_mapping::register(&config.host);
        #[cfg(target_os = "macos")]
        if let Some(controller) = self.updater.clone()
            && crate::appkit::relaunch::supported()
        {
            config.host.handle("desktopLeases.restart", move |call| {
                let task_controller = Arc::clone(&controller);
                controller.runtime().spawn(async move {
                    let pending = tokio::task::spawn_blocking(
                        maka_workbench::desktop_permissions::observe_all,
                    )
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|res| res);
                    match pending {
                        Ok(grants)
                            if matches!(
                                maka_workbench::desktop_permissions::DesktopGrantState::PendingRestart,
                                state
                                    if state == grants.accessibility
                                        || state == grants.screen_recording
                                        || state == grants.input_monitoring
                            ) =>
                        {
                            let (send, recv) = tokio::sync::oneshot::channel();
                            crate::appkit::relaunch::restart(send, task_controller);
                            match recv.await {
                                Ok(Ok(())) => call.resolve(JsonValue::Null),
                                Ok(Err(err)) => call.reject(err),
                                Err(_) => call.reject("Restart cancelled"),
                            }
                        }
                        Ok(_) => call.reject("No desktop permission is pending restart"),
                        Err(err) => call.reject(err),
                    }
                });
            });
        }
        crate::status_items::register(&config.host, host_runtime.clone());
        crate::system_metrics::register(&config.host, host_runtime);
        *self.events.lock().unwrap_or_else(|e| e.into_inner()) = Some(config.host.clone());
        config
    }
}

#[cfg(test)]
mod tests {
    use super::{Shell, WILL_QUIT_EVENT, emit_will_quit, parse_font_weight_offset};
    use nsh_core::{ApproxTextEngine, JsonValue, MountBatch, MountItem, element::Root, prelude::*};
    use nsh_engine::{App, Engine, EngineConfig, HostChannel, MountSink};
    use serde_json::json;
    use std::sync::{Mutex, mpsc};
    use std::time::{Duration, Instant};
    use tokio::sync::watch;

    struct ChannelSink(mpsc::Sender<MountBatch>);

    impl MountSink for ChannelSink {
        fn submit(&self, batch: MountBatch) {
            let _ = self.0.send(batch);
        }
    }

    #[component]
    fn WillQuitEventProbe() -> impl IntoElement {
        let heard = signal(String::from("none"));
        on_host_event(WILL_QUIT_EVENT, move |payload: &JsonValue| {
            heard.set(payload.to_string());
        });
        view().child(text(move || format!("willQuit={}", heard.get())))
    }

    #[component]
    fn DesktopQuitCallProbe() -> impl IntoElement {
        let heard = signal(String::from("none"));
        let call_result = signal(String::from("pending"));
        on_host_event(WILL_QUIT_EVENT, move |payload: &JsonValue| {
            heard.set(payload.to_string());
        });
        spawn(async move {
            let outcome = match host_call("desktop.quit", JsonValue::Null).await {
                Ok(value) => format!("ok:{value}"),
                Err(error) => format!("err:{error}"),
            };
            call_result.set(outcome);
        });
        view().child(text(move || {
            format!("willQuit={};call={}", heard.get(), call_result.get())
        }))
    }

    fn wait_for_text(rx: &mpsc::Receiver<MountBatch>, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(batch) => {
                    for item in batch.items {
                        if let MountItem::Text { text, .. } = item {
                            let value = text.text.to_string();
                            if value.contains(expected) {
                                return;
                            }
                            seen.push(value);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        panic!("timed out waiting for {expected:?}; saw {seen:?}");
    }

    #[test]
    fn parse_font_weight_offset_validates_integer_bounds() {
        assert_eq!(
            parse_font_weight_offset(&json!({ "offset": -200 })),
            Some(-200)
        );
        assert_eq!(
            parse_font_weight_offset(&json!({ "offset": -100 })),
            Some(-100)
        );
        assert_eq!(parse_font_weight_offset(&json!({ "offset": 0 })), Some(0));
        assert_eq!(
            parse_font_weight_offset(&json!({ "offset": 100 })),
            Some(100)
        );
        assert_eq!(
            parse_font_weight_offset(&json!({ "offset": 200 })),
            Some(200)
        );
        assert_eq!(parse_font_weight_offset(&json!({ "offset": -201 })), None);
        assert_eq!(parse_font_weight_offset(&json!({ "offset": 201 })), None);
        assert_eq!(parse_font_weight_offset(&json!({ "offset": 100.5 })), None);
        assert_eq!(parse_font_weight_offset(&json!({ "offset": "100" })), None);
        assert_eq!(parse_font_weight_offset(&json!({})), None);
    }

    #[test]
    fn emit_will_quit_is_safe_without_attached_channel() {
        let events: Mutex<Option<HostChannel>> = Mutex::new(None);
        emit_will_quit(&events);
        assert!(events.lock().unwrap().is_none());
    }

    #[test]
    fn emit_will_quit_delivers_event_and_payload_to_attached_app() {
        assert_eq!(WILL_QUIT_EVENT, "desktop.willQuit");
        let (_fg_tx, fg_rx) = watch::channel(true);
        let (shell, _requests) = Shell::new(fg_rx);
        let root =
            Root::of::<WillQuitEventProbe>().capabilities_json(r#"{ "host": ["desktop.*"] }"#);
        let config = shell.attach(EngineConfig::new(App::Rust(root)));
        let (tx, rx) = mpsc::channel();
        let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
        wait_for_text(&rx, "willQuit=none");
        emit_will_quit(&shell.events);
        wait_for_text(&rx, "willQuit=true");
        drop(engine);
    }

    #[test]
    fn desktop_quit_handler_emits_will_quit_notifies_exits_and_resolves_call() {
        let (_fg_tx, fg_rx) = watch::channel(true);
        let (shell, mut requests) = Shell::new(fg_rx);
        let root =
            Root::of::<DesktopQuitCallProbe>().capabilities_json(r#"{ "host": ["desktop.*"] }"#);
        let config = shell.attach(EngineConfig::new(App::Rust(root)));
        let (tx, rx) = mpsc::channel();
        let engine = Engine::start(config, || ApproxTextEngine, ChannelSink(tx)).unwrap();
        wait_for_text(&rx, "willQuit=true;call=ok:null");
        assert_eq!(requests.exits.try_recv(), Ok(()));
        drop(engine);
    }
}
