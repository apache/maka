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
) -> (EngineConfig, HostChannel) {
    let config = maka_workbench::startup_configuration(runtime);
    if let JsonValue::Object(map) = progress_payload(root, started, None) {
        config.host.set_params(map);
    }
    config.host.handle("desktop.quit", move |_| {
        let _ = exit_tx.send(());
    });
    let channel = config.host.clone();
    (config, channel)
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
/// or `quit_rx` triggers. On connection error, pushes the error to the UI before returning.
pub(crate) async fn await_with_progress<T>(
    root: PathBuf,
    started: Instant,
    host: HostChannel,
    mut connect_rx: oneshot::Receiver<Result<T, String>>,
    quit_rx: &mut watch::Receiver<bool>,
) -> Option<Result<T, String>> {
    let mut tick = tokio::time::interval(PROGRESS_POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = quit_rx.changed() => return None,
            result = &mut connect_rx => {
                let outcome = match result {
                    Ok(value) => value,
                    Err(_) => Err("startup task cancelled before connecting".into()),
                };
                if let Err(error) = &outcome {
                    let _ = host.send(
                        "startup.progress",
                        progress_payload(&root, started, Some(error)),
                    );
                }
                return Some(outcome);
            }
            _ = tick.tick() => {
                let _ = host.send(
                    "startup.progress",
                    progress_payload(&root, started, None),
                );
            }
        }
    }
}
