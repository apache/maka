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

//! Cross-platform desktop startup progress coordination (macOS, Windows, Linux).

use maka_event_log::migration_status::StartupMigrationStatus;
use nsh_engine::{EngineConfig, HostChannel, JsonValue};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};

/// Fast normal launches finish well below this threshold and skip the startup view.
pub(crate) const FAST_CONNECT_GRACE: Duration = Duration::from_millis(800);
pub(crate) const PROGRESS_POLL_INTERVAL: Duration = Duration::from_millis(250);

pub(crate) fn has_active_migration(root: &Path) -> bool {
    StartupMigrationStatus::read_active(root).is_some()
}

pub(crate) fn progress_payload(root: &Path, started: Instant, error: Option<&str>) -> JsonValue {
    let active = StartupMigrationStatus::read_active(root);
    let elapsed_seconds = started.elapsed().as_secs();
    match active {
        Some(status) => json!({
            "upgrading": true,
            "completed": status.completed,
            "total": status.total,
            "version": status.version,
            "elapsedSeconds": elapsed_seconds,
            "error": error,
        }),
        None => json!({
            "upgrading": false,
            "completed": 0,
            "total": 0,
            "version": null,
            "elapsedSeconds": elapsed_seconds,
            "error": error,
        }),
    }
}

pub(crate) fn build_startup_config(
    root: &Path,
    started: Instant,
    runtime: Handle,
    exit_tx: mpsc::UnboundedSender<()>,
) -> (EngineConfig, HostChannel, oneshot::Receiver<()>) {
    let mut config = maka_workbench::startup_configuration(runtime);
    config.data_dir = match root.canonicalize().and_then(|root| {
        let clients = root.join("clients");
        Ok(clients.metadata()?.is_dir().then_some(clients))
    }) {
        Ok(directory) => directory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!(
                "maka-desktop-shell: startup storage at {}: {error}",
                root.display()
            );
            None
        }
    };
    if let JsonValue::Object(map) = progress_payload(root, started, None) {
        config.host.set_params(map);
    }
    config.host.handle("desktop.quit", move |_| {
        let _ = exit_tx.send(());
    });
    let (ready_tx, ready_rx) = oneshot::channel();
    let ready_tx = Mutex::new(Some(ready_tx));
    config.host.handle("startup.ready", move |_| {
        if let Some(tx) = ready_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
    });
    let channel = config.host.clone();
    (config, channel, ready_rx)
}

/// Waits briefly for normal fast Host startup; returns `None` immediately when a
/// migration is already running or once `FAST_CONNECT_GRACE` elapses.
pub(crate) async fn wait_fast<T>(
    root: &Path,
    connect_rx: &mut oneshot::Receiver<Result<T, String>>,
) -> Option<Result<T, String>> {
    if has_active_migration(root) {
        return None;
    }
    match tokio::time::timeout(FAST_CONNECT_GRACE, connect_rx).await {
        Ok(Ok(result)) => Some(result),
        Ok(Err(_)) => Some(Err("startup task cancelled before connecting".into())),
        Err(_) => None,
    }
}

/// Polls active migration status onto the startup view until `connect_rx` finishes
/// or `quit_rx` triggers. Waits for `view_ready_rx` (emitted once the startup view
/// mounts inside the running platform UI) before returning a connected result or
/// pushing an error, preventing handoff calls from racing ahead of platform view registration.
pub(crate) async fn await_with_progress<T>(
    root: PathBuf,
    started: Instant,
    host: HostChannel,
    mut view_ready_rx: oneshot::Receiver<()>,
    mut connect_rx: oneshot::Receiver<Result<T, String>>,
    quit_rx: &mut watch::Receiver<bool>,
) -> Option<Result<T, String>> {
    if *quit_rx.borrow() {
        return None;
    }
    let mut view_ready = false;
    let mut tick = tokio::time::interval(PROGRESS_POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = quit_rx.changed() => return None,
            ready = &mut view_ready_rx, if !view_ready => {
                view_ready = true;
                if ready.is_ok() {
                    let _ = host.send(
                        "startup.progress",
                        progress_payload(&root, started, None),
                    );
                }
            }
            result = &mut connect_rx => {
                let outcome = match result {
                    Ok(value) => value,
                    Err(_) => Err("startup task cancelled before connecting".into()),
                };
                if !view_ready {
                    tokio::select! {
                        biased;
                        _ = quit_rx.changed() => return None,
                        _ = &mut view_ready_rx => {}
                    }
                }
                if let Err(error) = &outcome {
                    let _ = host.send(
                        "startup.progress",
                        progress_payload(&root, started, Some(error)),
                    );
                }
                return Some(outcome);
            }
            _ = tick.tick(), if view_ready => {
                let _ = host.send(
                    "startup.progress",
                    progress_payload(&root, started, None),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn startup_centers_a_new_window_and_restores_the_saved_placement_on_reopen() {
        use nsh_core::{
            desktop::{WindowMode, WindowPlacement},
            geometry::{bounds, point, px, size},
            platform::{Idiom, Os},
        };

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        let clients = root.path().join("clients");
        let open = || {
            let (exit, _) = mpsc::unbounded_channel();
            let (mut config, _, _) =
                build_startup_config(root.path(), Instant::now(), runtime.handle().clone(), exit);
            config.environment.os = Os::Windows;
            config.environment.idiom = Idiom::Desktop;
            config.viewport = size(px(1000.0), px(680.0));
            let mut app = nsh_testing::Headless::start(config).unwrap();
            app.wait_for("role:progressbar").unwrap();
            let state = app.window_state("main").unwrap().unwrap();
            app.press_window_close("main").unwrap();
            state.placement
        };
        assert_eq!(open().bounds.origin, point(px(460.0), px(200.0)));
        assert!(!clients.exists());

        let saved = WindowPlacement::new(
            WindowMode::Maximized,
            bounds(point(px(80.0), px(120.0)), size(px(1100.0), px(720.0))),
        );
        std::fs::create_dir(&clients).unwrap();
        let entries = json!({"nsh.window:main": serde_json::to_string(&saved).unwrap()});
        std::fs::write(clients.join("storage.json"), entries.to_string()).unwrap();
        assert_eq!(open(), saved);
        assert_eq!(
            open(),
            saved,
            "closing the startup view changed the placement"
        );
    }

    #[tokio::test]
    async fn await_with_progress_waits_for_view_ready_before_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let host = HostChannel::default();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (connect_tx, connect_rx) = oneshot::channel::<Result<&'static str, String>>();
        let (_quit_tx, mut quit_rx) = watch::channel(false);

        connect_tx.send(Ok("connected")).unwrap();

        let handed_off = Arc::new(AtomicBool::new(false));
        let handed_off_task = Arc::clone(&handed_off);
        let root = dir.path().to_path_buf();
        let task = tokio::spawn(async move {
            let result =
                await_with_progress(root, started, host, ready_rx, connect_rx, &mut quit_rx).await;
            handed_off_task.store(true, Ordering::SeqCst);
            result
        });

        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(
            !handed_off.load(Ordering::SeqCst),
            "must not hand off before startup view reports ready"
        );

        ready_tx.send(()).unwrap();
        let result = task.await.unwrap();
        assert_eq!(result, Some(Ok("connected")));
    }

    #[tokio::test]
    async fn await_with_progress_unblocks_on_quit_while_waiting_for_view_ready() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let host = HostChannel::default();
        let (_ready_tx, ready_rx) = oneshot::channel();
        let (connect_tx, connect_rx) = oneshot::channel::<Result<&'static str, String>>();
        let (quit_tx, mut quit_rx) = watch::channel(false);

        connect_tx.send(Ok("connected")).unwrap();

        let root = dir.path().to_path_buf();
        let task = tokio::spawn(async move {
            await_with_progress(root, started, host, ready_rx, connect_rx, &mut quit_rx).await
        });

        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        quit_tx.send(true).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("quit must unblock await_with_progress")
            .unwrap();
        assert_eq!(result, None);
    }
}
