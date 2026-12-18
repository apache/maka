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

//! Co-located WSL Host transport management owned by `FleetClient`.

use crate::{Client, Result, RootConnectionState, RootInfo, RootKind};
use maka_remote_client::RootId;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type CloseFuture = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

const RECONNECT_BACKOFF: &[Duration] = &[
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslDistroEntry {
    pub name: String,
    pub wsl_version: u8,
    pub is_default: bool,
}

/// Per-distro WSL Root target and identity carried across local Host reconnects
/// so an active `--wsl-root` override and Root identity check survive rebuilding
/// `FleetClient`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslTargetSnapshot {
    pub distro: String,
    pub target_root: Option<String>,
    pub expected_root_id: Option<RootId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum WslProgress {
    Probing,
    Downloading { received: u64, total: Option<u64> },
    Installing,
    Bootstrapping,
    Connecting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WslEnvironmentState {
    Standby,
    Connecting(WslProgress),
    Connected,
    Reconnecting,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslEnvironment {
    pub distro: String,
    pub wsl_version: u8,
    pub is_default: bool,
    pub state: WslEnvironmentState,
    pub root_id: Option<RootId>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WslConnectOptions {
    /// Permit initializing an uninitialized State Root with static settings.
    /// True for explicit user activation; false for background auto-reconnect.
    pub allow_bootstrap: bool,
    /// Optional explicit Linux State Root path scoped to this activation target.
    pub override_root: Option<String>,
}

pub struct WslConnection {
    pub root_id: RootId,
    pub client: Client,
    pub admission: String,
    pub endpoints: Vec<String>,
    pub disconnected: oneshot::Receiver<()>,
    pub close: CloseFuture,
}

/// Platform-implemented WSL discovery and connection factory injected by the Windows shell.
pub trait WslProvider: Send + Sync + 'static {
    fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>>;

    fn connect(
        &self,
        distro: String,
        options: WslConnectOptions,
        on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
    ) -> BoxFuture<'_, Result<WslConnection>>;
}

struct ActiveWsl {
    client: Client,
    admission: String,
    endpoints: Vec<String>,
    stop: CancellationToken,
    close: Mutex<Option<CloseFuture>>,
}

struct InFlightActivation {
    intent_gen: u64,
    effective_root: Option<String>,
    rx: watch::Receiver<Option<std::result::Result<RootInfo, ActivateError>>>,
}

struct WslSlot {
    distro: String,
    wsl_version: u8,
    is_default: bool,
    state: WslEnvironmentState,
    root_id: Option<RootId>,
    target_root: Option<String>,
    last_error: Option<String>,
    active: Option<Arc<ActiveWsl>>,
    activation_lock: Arc<Mutex<()>>,
    intent_gen: u64,
    in_flight: Option<InFlightActivation>,
}

impl WslSlot {
    fn new(entry: WslDistroEntry) -> Self {
        Self {
            distro: entry.name,
            wsl_version: entry.wsl_version,
            is_default: entry.is_default,
            state: WslEnvironmentState::Standby,
            root_id: None,
            target_root: None,
            last_error: None,
            active: None,
            activation_lock: Arc::new(Mutex::new(())),
            intent_gen: 0,
            in_flight: None,
        }
    }

    fn environment(&self) -> WslEnvironment {
        WslEnvironment {
            distro: self.distro.clone(),
            wsl_version: self.wsl_version,
            is_default: self.is_default,
            state: self.state.clone(),
            root_id: self.root_id.clone(),
            last_error: self.last_error.clone(),
        }
    }

    fn root_info(&self) -> Option<RootInfo> {
        let root_id = self.root_id.clone()?;
        let (state, connected, connecting, admission, endpoints) = match (&self.active, &self.state)
        {
            (Some(active), _) => (
                RootConnectionState::Local,
                true,
                false,
                Some(active.admission.clone()),
                active.endpoints.clone(),
            ),
            (None, WslEnvironmentState::Connecting(_)) => (
                RootConnectionState::Connecting,
                false,
                true,
                None,
                Vec::new(),
            ),
            (None, WslEnvironmentState::Reconnecting) => (
                RootConnectionState::Reconnecting,
                false,
                true,
                None,
                Vec::new(),
            ),
            (
                None,
                WslEnvironmentState::Standby
                | WslEnvironmentState::Error
                | WslEnvironmentState::Connected,
            ) => (RootConnectionState::Offline, false, false, None, Vec::new()),
        };
        Some(RootInfo {
            root_id,
            name: self.distro.clone(),
            kind: RootKind::Wsl,
            wsl_distro: Some(self.distro.clone()),
            state,
            rtt_ms: None,
            last_error: self.last_error.clone(),
            server_connect_failure: None,
            connected,
            connecting,
            mirrored: false,
            update_supported: false,
            admission,
            endpoints,
        })
    }
}

/// Shared interior state. Lock order invariant: always acquire `slots` before `by_root`.
struct WslInner {
    provider: StdMutex<Option<Arc<dyn WslProvider>>>,
    slots: StdMutex<BTreeMap<String, WslSlot>>,
    by_root: StdMutex<BTreeMap<RootId, String>>,
    restored_targets: StdMutex<BTreeMap<String, WslTargetSnapshot>>,
    reconnect_tx: mpsc::Sender<()>,
    shutdown: CancellationToken,
    monitors: TaskTracker,
    reconnect_backoff: &'static [Duration],
}

pub(crate) struct WslManager {
    inner: Arc<WslInner>,
}

impl WslManager {
    pub(crate) fn new(reconnect_tx: mpsc::Sender<()>, shutdown: CancellationToken) -> Self {
        Self::with_backoff(reconnect_tx, shutdown, RECONNECT_BACKOFF)
    }

    fn with_backoff(
        reconnect_tx: mpsc::Sender<()>,
        shutdown: CancellationToken,
        reconnect_backoff: &'static [Duration],
    ) -> Self {
        Self {
            inner: Arc::new(WslInner {
                provider: StdMutex::new(None),
                slots: StdMutex::new(BTreeMap::new()),
                by_root: StdMutex::new(BTreeMap::new()),
                restored_targets: StdMutex::new(BTreeMap::new()),
                reconnect_tx,
                shutdown,
                monitors: TaskTracker::new(),
                reconnect_backoff,
            }),
        }
    }

    pub(crate) fn set_provider(&self, provider: Arc<dyn WslProvider>) {
        *self.inner.provider.lock().unwrap() = Some(provider);
    }

    pub(crate) async fn refresh(&self) -> Result<Vec<WslEnvironment>> {
        self.inner.refresh().await
    }

    pub(crate) fn environments(&self) -> Vec<WslEnvironment> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .values()
            .map(WslSlot::environment)
            .collect()
    }

    pub(crate) fn roots(&self) -> Vec<RootInfo> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .values()
            .filter_map(WslSlot::root_info)
            .collect()
    }

    pub(crate) fn has_reconnecting(&self) -> bool {
        self.inner
            .slots
            .lock()
            .unwrap()
            .values()
            .any(|slot| matches!(slot.state, WslEnvironmentState::Reconnecting))
    }

    pub(crate) fn client_for_root(&self, root_id: &RootId) -> Option<Client> {
        let slots = self.inner.slots.lock().unwrap();
        let by_root = self.inner.by_root.lock().unwrap();
        let distro = by_root.get(root_id)?;
        let slot = slots.get(distro)?;
        if slot.root_id.as_ref() != Some(root_id) {
            return None;
        }
        slot.active.as_ref().map(|active| active.client.clone())
    }

    pub(crate) fn distro_for_root(&self, root_id: &RootId) -> Option<String> {
        let slots = self.inner.slots.lock().unwrap();
        let by_root = self.inner.by_root.lock().unwrap();
        let distro = by_root.get(root_id)?;
        let slot = slots.get(distro)?;
        (slot.root_id.as_ref() == Some(root_id)).then(|| distro.clone())
    }

    pub(crate) fn snapshot_targets(&self) -> Vec<WslTargetSnapshot> {
        let mut by_distro = self.inner.restored_targets.lock().unwrap().clone();
        let slots = self.inner.slots.lock().unwrap();
        for slot in slots.values() {
            let target_root = slot.target_root.clone().or_else(|| {
                slot.in_flight
                    .as_ref()
                    .and_then(|f| f.effective_root.clone())
            });
            let expected_root_id = slot.root_id.clone();
            if target_root.is_some() || expected_root_id.is_some() {
                by_distro.insert(
                    slot.distro.clone(),
                    WslTargetSnapshot {
                        distro: slot.distro.clone(),
                        target_root,
                        expected_root_id,
                    },
                );
            }
        }
        by_distro.into_values().collect()
    }

    pub(crate) fn restore_targets(&self, targets: Vec<WslTargetSnapshot>) {
        let mut restored = self.inner.restored_targets.lock().unwrap();
        for target in targets {
            if target.target_root.is_some() || target.expected_root_id.is_some() {
                restored.insert(target.distro.clone(), target);
            }
        }
    }

    pub(crate) async fn activate(
        &self,
        distro: &str,
        override_root: Option<String>,
    ) -> Result<RootInfo> {
        let (effective_override, expected_root_id, from_restore) = if override_root.is_some() {
            // An explicit override (e.g. `maka desktop --root /work/C`) replaces any
            // restored reconnect target for this distro.
            self.inner.restored_targets.lock().unwrap().remove(distro);
            (override_root, None, false)
        } else if let Some(restored) = self
            .inner
            .restored_targets
            .lock()
            .unwrap()
            .get(distro)
            .cloned()
        {
            (restored.target_root, restored.expected_root_id, true)
        } else {
            (None, None, false)
        };
        let result = self
            .inner
            .activate(distro, effective_override, expected_root_id, false)
            .await;
        if from_restore {
            match &result {
                Ok(_) => {
                    self.inner.restored_targets.lock().unwrap().remove(distro);
                }
                Err(ActivateError::Terminal(err)) if err.contains("re-activate explicitly") => {
                    // Keep `target_root` so an explicit retry still targets the same override
                    // path, but clear `expected_root_id` so explicit re-activation can re-bind.
                    if let Some(entry) = self.inner.restored_targets.lock().unwrap().get_mut(distro)
                    {
                        entry.expected_root_id = None;
                    }
                }
                Err(_) => {}
            }
        }
        result.map_err(ActivateError::into_message)
    }

    pub(crate) async fn close_all(&self) {
        self.inner.shutdown.cancel();
        let actives: Vec<Arc<ActiveWsl>> = {
            let mut slots = self.inner.slots.lock().unwrap();
            let mut by_root = self.inner.by_root.lock().unwrap();
            by_root.clear();
            slots
                .values_mut()
                .filter_map(|slot| {
                    slot.state = WslEnvironmentState::Standby;
                    slot.active.take()
                })
                .collect()
        };
        for active in actives {
            active.stop.cancel();
            if let Some(close) = active.close.lock().await.take() {
                close().await;
            }
        }
        self.inner.monitors.close();
        self.inner.monitors.wait().await;
    }
}

#[derive(Clone, Debug)]
enum ActivateError {
    Retryable(String),
    Terminal(String),
}

enum AcquireAction {
    AlreadyConnected(RootInfo),
    JoinInFlight(watch::Receiver<Option<std::result::Result<RootInfo, ActivateError>>>),
    Run {
        activation_lock: Arc<Mutex<()>>,
        my_gen: u64,
        tx: Option<watch::Sender<Option<std::result::Result<RootInfo, ActivateError>>>>,
    },
}

struct InFlightGuard {
    inner: Arc<WslInner>,
    distro: String,
    intent_gen: u64,
    tx: Option<watch::Sender<Option<std::result::Result<RootInfo, ActivateError>>>>,
}

impl InFlightGuard {
    fn clear_slot(&self) {
        let mut slots = self.inner.slots.lock().unwrap();
        if let Some(slot) = slots.get_mut(&self.distro)
            && slot
                .in_flight
                .as_ref()
                .is_some_and(|f| f.intent_gen == self.intent_gen)
        {
            slot.in_flight = None;
        }
    }

    fn finish(mut self, result: &std::result::Result<RootInfo, ActivateError>) {
        self.clear_slot();
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result.clone()));
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.tx.is_some() {
            self.clear_slot();
        }
    }
}

fn plan_activation(
    slot: &mut WslSlot,
    override_root: &Option<String>,
    reconnecting: bool,
) -> std::result::Result<AcquireAction, ActivateError> {
    if slot.wsl_version == 1 {
        return Err(ActivateError::Terminal(format!(
            "WSL distribution '{}' uses WSL 1, which is not supported; upgrade it to WSL 2",
            slot.distro
        )));
    }
    if reconnecting {
        return Ok(AcquireAction::Run {
            activation_lock: slot.activation_lock.clone(),
            my_gen: slot.intent_gen,
            tx: None,
        });
    }
    let effective_target = override_root.clone().or_else(|| slot.target_root.clone());
    if let Some(in_flight) = &slot.in_flight
        && in_flight.effective_root == effective_target
    {
        return Ok(AcquireAction::JoinInFlight(in_flight.rx.clone()));
    }
    slot.intent_gen = slot.intent_gen.wrapping_add(1);
    let my_gen = slot.intent_gen;
    let root_matches = override_root.is_none() || slot.target_root == *override_root;
    if root_matches
        && let Some(info) = slot.root_info()
        && info.connected
    {
        slot.in_flight = None;
        return Ok(AcquireAction::AlreadyConnected(info));
    }
    let (tx, rx) = watch::channel(None);
    slot.in_flight = Some(InFlightActivation {
        intent_gen: my_gen,
        effective_root: effective_target,
        rx,
    });
    Ok(AcquireAction::Run {
        activation_lock: slot.activation_lock.clone(),
        my_gen,
        tx: Some(tx),
    })
}

impl ActivateError {
    fn into_message(self) -> String {
        match self {
            Self::Retryable(msg) | Self::Terminal(msg) => msg,
        }
    }
}

impl WslInner {
    fn provider(&self) -> Option<Arc<dyn WslProvider>> {
        self.provider.lock().unwrap().clone()
    }

    async fn refresh(&self) -> Result<Vec<WslEnvironment>> {
        let Some(provider) = self.provider() else {
            return Ok(Vec::new());
        };
        let discovered = provider.discover().await?;
        let mut slots = self.slots.lock().unwrap();
        let mut by_root = self.by_root.lock().unwrap();
        let seen: std::collections::HashSet<&str> =
            discovered.iter().map(|d| d.name.as_str()).collect();
        // Remove uninstalled distros that have no live connection and evict their RootId mapping.
        slots.retain(|name, slot| {
            let keep =
                seen.contains(name.as_str()) || slot.active.is_some() || slot.in_flight.is_some();
            if !keep && let Some(root_id) = &slot.root_id {
                by_root.remove(root_id);
            }
            keep
        });
        for entry in discovered {
            if let Some(existing) = slots.get_mut(&entry.name) {
                existing.wsl_version = entry.wsl_version;
                existing.is_default = entry.is_default;
            } else {
                slots.insert(entry.name.clone(), WslSlot::new(entry));
            }
        }
        Ok(slots.values().map(WslSlot::environment).collect())
    }

    fn activate<'a>(
        self: &'a Arc<Self>,
        distro: &'a str,
        override_root: Option<String>,
        expected_root_id: Option<RootId>,
        reconnecting: bool,
    ) -> BoxFuture<'a, std::result::Result<RootInfo, ActivateError>> {
        Box::pin(async move {
            if self.shutdown.is_cancelled() {
                return Err(ActivateError::Terminal("client fleet is closing".into()));
            }
            let provider = self.provider().ok_or_else(|| {
                ActivateError::Terminal("WSL integration is not available on this platform".into())
            })?;

            // Record activation intent before waiting on activation_lock: same-target concurrent
            // activations share the in-flight result, while a different target Root supersedes it
            // immediately (returning live Root A without blocking on an in-flight dial B).
            let existing_action = {
                let mut slots = self.slots.lock().unwrap();
                slots
                    .get_mut(distro)
                    .map(|slot| plan_activation(slot, &override_root, reconnecting))
            };
            let action = match existing_action {
                Some(res) => res?,
                None => {
                    let _ = self.refresh().await;
                    let mut slots = self.slots.lock().unwrap();
                    let slot = slots.entry(distro.to_owned()).or_insert_with(|| {
                        WslSlot::new(WslDistroEntry {
                            name: distro.to_owned(),
                            wsl_version: 2,
                            is_default: false,
                        })
                    });
                    plan_activation(slot, &override_root, reconnecting)?
                }
            };

            let (activation_lock, my_gen, in_flight_tx) = match action {
                AcquireAction::AlreadyConnected(info) => return Ok(info),
                AcquireAction::JoinInFlight(mut rx) => {
                    return match self
                        .shutdown
                        .run_until_cancelled(rx.wait_for(|v| v.is_some()))
                        .await
                    {
                        Some(Ok(val)) => val.clone().expect("in-flight activation result"),
                        Some(Err(_)) => {
                            Err(ActivateError::Terminal("WSL activation cancelled".into()))
                        }
                        None => Err(ActivateError::Terminal("client fleet is closing".into())),
                    };
                }
                AcquireAction::Run {
                    activation_lock,
                    my_gen,
                    tx,
                } => (activation_lock, my_gen, tx),
            };

            let in_flight_guard = in_flight_tx.map(|tx| InFlightGuard {
                inner: Arc::clone(self),
                distro: distro.to_owned(),
                intent_gen: my_gen,
                tx: Some(tx),
            });

            let result = self
                .run_activation(
                    provider,
                    activation_lock,
                    distro,
                    override_root,
                    expected_root_id,
                    my_gen,
                    reconnecting,
                )
                .await;
            if let Some(guard) = in_flight_guard {
                guard.finish(&result);
            }
            result
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_activation(
        self: &Arc<Self>,
        provider: Arc<dyn WslProvider>,
        activation_lock: Arc<Mutex<()>>,
        distro: &str,
        override_root: Option<String>,
        expected_root_id: Option<RootId>,
        my_gen: u64,
        reconnecting: bool,
    ) -> std::result::Result<RootInfo, ActivateError> {
        // Serialize replacement / reconnect attempts for the same distro.
        let _guard = activation_lock.lock().await;
        if self.shutdown.is_cancelled() {
            return Err(ActivateError::Terminal("client fleet is closing".into()));
        }
        // Keep any live connection A intact while dialing a replacement root B;
        // only displace A once B connects and commits so failed or superseded switches never break A.
        let (effective_root, had_live_active) = {
            let mut slots = self.slots.lock().unwrap();
            let mut effective = override_root.clone();
            let mut live = false;
            if let Some(slot) = slots.get_mut(distro) {
                if slot.intent_gen != my_gen {
                    return Err(ActivateError::Terminal("WSL activation superseded".into()));
                }
                let switching_root = override_root.is_some() && slot.target_root != override_root;
                if !switching_root
                    && let Some(info) = slot.root_info()
                    && info.connected
                {
                    return Ok(info);
                }
                live = slot.active.is_some();
                if effective.is_none() {
                    effective = slot.target_root.clone();
                }
                if !reconnecting && !live {
                    slot.state = WslEnvironmentState::Connecting(WslProgress::Probing);
                    slot.last_error = None;
                }
            }
            (effective, live)
        };

        let inner_for_progress = Arc::clone(self);
        let distro_for_progress = distro.to_owned();
        let on_progress: Arc<dyn Fn(WslProgress) + Send + Sync> = Arc::new(move |progress| {
            let mut slots = inner_for_progress.slots.lock().unwrap();
            if let Some(slot) = slots.get_mut(&distro_for_progress)
                && slot.intent_gen == my_gen
                && matches!(slot.state, WslEnvironmentState::Connecting(_))
            {
                slot.state = WslEnvironmentState::Connecting(progress);
            }
        });

        let connect_options = WslConnectOptions {
            allow_bootstrap: !reconnecting && expected_root_id.is_none(),
            override_root: effective_root.clone(),
        };
        let connected = match self
            .shutdown
            .run_until_cancelled(provider.connect(distro.to_owned(), connect_options, on_progress))
            .await
        {
            Some(Ok(conn)) => conn,
            Some(Err(err)) => {
                let is_terminal = (reconnecting || expected_root_id.is_some())
                    && err.contains("re-activate explicitly");
                let mut slots = self.slots.lock().unwrap();
                if let Some(slot) = slots.get_mut(distro)
                    && slot.intent_gen == my_gen
                {
                    if !reconnecting && !had_live_active && slot.active.is_none() {
                        slot.state = WslEnvironmentState::Error;
                    }
                    if !had_live_active {
                        slot.last_error = Some(err.clone());
                    }
                }
                return Err(if is_terminal {
                    ActivateError::Terminal(err)
                } else {
                    ActivateError::Retryable(err)
                });
            }
            None => {
                return Err(ActivateError::Terminal("client fleet is closing".into()));
            }
        };

        let WslConnection {
            root_id,
            client,
            admission,
            endpoints,
            disconnected,
            close,
        } = connected;

        // Auto-reconnect must never silently adopt a different Root identity.
        if let Some(expected) = expected_root_id.as_ref()
            && &root_id != expected
        {
            close().await;
            let err = format!(
                "WSL distribution '{distro}' Root identity changed during reconnect; re-activate explicitly"
            );
            let mut slots = self.slots.lock().unwrap();
            if let Some(slot) = slots.get_mut(distro)
                && slot.intent_gen == my_gen
            {
                if !reconnecting && !had_live_active && slot.active.is_none() {
                    slot.state = WslEnvironmentState::Error;
                }
                if !had_live_active {
                    slot.last_error = Some(err.clone());
                }
            }
            return Err(ActivateError::Terminal(err));
        }

        let stop = self.shutdown.child_token();
        let active = Arc::new(ActiveWsl {
            client,
            admission,
            endpoints,
            stop: stop.clone(),
            close: Mutex::new(Some(close)),
        });

        enum CommitOutcome {
            Committed(RootInfo, Option<Arc<ActiveWsl>>),
            Superseded,
            Shutdown,
        }

        // Re-check shutdown and intent_gen atomically under the slots lock so close_all()
        // or a newer selection cannot race past this commit and tear down a retained Root.
        let outcome = {
            let mut slots = self.slots.lock().unwrap();
            let mut by_root = self.by_root.lock().unwrap();
            if self.shutdown.is_cancelled() {
                CommitOutcome::Shutdown
            } else if slots
                .get(distro)
                .is_some_and(|slot| slot.intent_gen != my_gen)
            {
                CommitOutcome::Superseded
            } else {
                let slot = slots.entry(distro.to_owned()).or_insert_with(|| {
                    WslSlot::new(WslDistroEntry {
                        name: distro.to_owned(),
                        wsl_version: 2,
                        is_default: false,
                    })
                });
                // Evict any prior RootId previously associated with this distro so
                // stale RootIds never route to a recreated Root.
                if let Some(previous_root_id) = slot.root_id.as_ref()
                    && previous_root_id != &root_id
                {
                    by_root.remove(previous_root_id);
                }
                slot.root_id = Some(root_id.clone());
                slot.target_root = effective_root;
                slot.state = WslEnvironmentState::Connected;
                slot.last_error = None;
                let displaced = slot.active.replace(Arc::clone(&active));
                by_root.insert(root_id.clone(), distro.to_owned());
                CommitOutcome::Committed(
                    slot.root_info().expect("connected WSL slot has root_id"),
                    displaced,
                )
            }
        };

        let info = match outcome {
            CommitOutcome::Committed(info, displaced_active) => {
                if let Some(prev) = displaced_active {
                    prev.stop.cancel();
                    if let Some(close) = prev.close.lock().await.take() {
                        close().await;
                    }
                }
                info
            }
            CommitOutcome::Superseded => {
                active.stop.cancel();
                if let Some(close) = active.close.lock().await.take() {
                    close().await;
                }
                return Err(ActivateError::Terminal("WSL activation superseded".into()));
            }
            CommitOutcome::Shutdown => {
                active.stop.cancel();
                if let Some(close) = active.close.lock().await.take() {
                    close().await;
                }
                return Err(ActivateError::Terminal("client fleet is closing".into()));
            }
        };

        let inner_mon = Arc::clone(self);
        let distro_mon = distro.to_owned();
        let expected_root_mon = root_id;
        let active_mon = Arc::clone(&active);
        self.monitors.spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = disconnected => {
                    let detached = {
                        let mut slots = inner_mon.slots.lock().unwrap();
                        if let Some(slot) = slots.get_mut(&distro_mon)
                            && slot.active.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &active_mon))
                        {
                            slot.active = None;
                            slot.state = if inner_mon.shutdown.is_cancelled() {
                                WslEnvironmentState::Standby
                            } else {
                                WslEnvironmentState::Reconnecting
                            };
                            true
                        } else {
                            false
                        }
                    };
                    if let Some(close) = active_mon.close.lock().await.take() {
                        close().await;
                    }
                    if detached && !inner_mon.shutdown.is_cancelled() {
                        let _ = inner_mon.reconnect_tx.try_send(());
                        inner_mon
                            .reconnect_after_disconnect(distro_mon, expected_root_mon)
                            .await;
                    }
                }
            }
        });

        Ok(info)
    }

    async fn reconnect_after_disconnect(self: Arc<Self>, distro: String, expected_root_id: RootId) {
        let mut last_err = None;
        for &delay in self.reconnect_backoff {
            tokio::select! {
                _ = self.shutdown.cancelled() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            let still_reconnecting = {
                let slots = self.slots.lock().unwrap();
                slots
                    .get(&distro)
                    .is_some_and(|slot| matches!(slot.state, WslEnvironmentState::Reconnecting))
            };
            if !still_reconnecting || self.shutdown.is_cancelled() {
                return;
            }
            match self
                .activate(&distro, None, Some(expected_root_id.clone()), true)
                .await
            {
                Ok(_) => {
                    let _ = self.reconnect_tx.try_send(());
                    return;
                }
                Err(ActivateError::Terminal(err)) => {
                    last_err = Some(err);
                    break;
                }
                Err(ActivateError::Retryable(err)) => {
                    last_err = Some(err);
                }
            }
        }
        if !self.shutdown.is_cancelled() {
            let mut slots = self.slots.lock().unwrap();
            if let Some(slot) = slots.get_mut(&distro)
                && matches!(slot.state, WslEnvironmentState::Reconnecting)
            {
                slot.state = WslEnvironmentState::Error;
                slot.last_error = last_err;
            }
            let _ = self.reconnect_tx.try_send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockProvider {
        distros: Vec<WslDistroEntry>,
    }

    impl WslProvider for MockProvider {
        fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>> {
            let distros = self.distros.clone();
            Box::pin(async move { Ok(distros) })
        }

        fn connect(
            &self,
            distro: String,
            _options: WslConnectOptions,
            on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
        ) -> BoxFuture<'_, Result<WslConnection>> {
            Box::pin(async move {
                on_progress(WslProgress::Connecting);
                Err(format!("mock connect refused for {distro}"))
            })
        }
    }

    #[tokio::test]
    async fn refresh_lists_standby_distros_and_rejects_wsl1() {
        let (tx, _rx) = mpsc::channel(1);
        let manager = WslManager::new(tx, CancellationToken::new());
        manager.set_provider(Arc::new(MockProvider {
            distros: vec![
                WslDistroEntry {
                    name: "Ubuntu-24.04".into(),
                    wsl_version: 2,
                    is_default: true,
                },
                WslDistroEntry {
                    name: "Legacy".into(),
                    wsl_version: 1,
                    is_default: false,
                },
            ],
        }));

        let envs = manager.refresh().await.unwrap();
        assert_eq!(envs.len(), 2);
        assert!(envs.iter().all(|e| e.state == WslEnvironmentState::Standby));
        assert!(
            manager.roots().is_empty(),
            "standby distros must not mint fake RootIds"
        );

        let err = manager.activate("Legacy", None).await.unwrap_err();
        assert!(err.contains("WSL 1"));

        let err = manager.activate("Ubuntu-24.04", None).await.unwrap_err();
        assert!(err.contains("mock connect refused"));
        let after = manager.environments();
        let ubuntu = after.iter().find(|e| e.distro == "Ubuntu-24.04").unwrap();
        assert_eq!(ubuntu.state, WslEnvironmentState::Error);
        assert!(
            ubuntu
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("mock connect refused")
        );
    }

    #[tokio::test]
    async fn reconnect_exhaustion_transitions_from_reconnecting_to_error() {
        static FAST_BACKOFF: &[Duration] = &[Duration::from_millis(10), Duration::from_millis(10)];

        struct CountingFailProvider {
            attempts: Arc<AtomicUsize>,
        }
        impl WslProvider for CountingFailProvider {
            fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>> {
                Box::pin(async {
                    Ok(vec![WslDistroEntry {
                        name: "Ubuntu".into(),
                        wsl_version: 2,
                        is_default: true,
                    }])
                })
            }
            fn connect(
                &self,
                _distro: String,
                options: WslConnectOptions,
                _on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
            ) -> BoxFuture<'_, Result<WslConnection>> {
                assert!(
                    !options.allow_bootstrap,
                    "auto-reconnect must disable bootstrap"
                );
                let attempts = Arc::clone(&self.attempts);
                Box::pin(async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err("wsl unavailable".into())
                })
            }
        }

        let attempts = Arc::new(AtomicUsize::new(0));
        let (tx, mut rx) = mpsc::channel(8);
        let manager = WslManager::with_backoff(tx, CancellationToken::new(), FAST_BACKOFF);
        manager.set_provider(Arc::new(CountingFailProvider {
            attempts: Arc::clone(&attempts),
        }));
        manager.refresh().await.unwrap();

        // Simulate a slot that dropped into Reconnecting and invoke the reconnect loop directly.
        {
            let mut slots = manager.inner.slots.lock().unwrap();
            slots.get_mut("Ubuntu").unwrap().state = WslEnvironmentState::Reconnecting;
        }
        let expected: RootId = "a".repeat(64).parse().unwrap();
        Arc::clone(&manager.inner)
            .reconnect_after_disconnect("Ubuntu".into(), expected)
            .await;

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let envs = manager.environments();
        assert_eq!(envs[0].state, WslEnvironmentState::Error);
        assert_eq!(envs[0].last_error.as_deref(), Some("wsl unavailable"));
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn stale_root_id_is_rejected_when_slot_moves_to_new_root() {
        let (tx, _rx) = mpsc::channel(1);
        let manager = WslManager::new(tx, CancellationToken::new());
        let root_a: RootId = "a".repeat(64).parse().unwrap();
        let root_b: RootId = "b".repeat(64).parse().unwrap();
        {
            let mut slots = manager.inner.slots.lock().unwrap();
            let mut by_root = manager.inner.by_root.lock().unwrap();
            let mut slot = WslSlot::new(WslDistroEntry {
                name: "Ubuntu".into(),
                wsl_version: 2,
                is_default: true,
            });
            slot.root_id = Some(root_b.clone());
            slots.insert("Ubuntu".into(), slot);
            // Even if a stale entry existed in by_root, slot.root_id check rejects root_a.
            by_root.insert(root_a.clone(), "Ubuntu".into());
            by_root.insert(root_b.clone(), "Ubuntu".into());
        }
        assert_eq!(manager.distro_for_root(&root_a), None);
        assert_eq!(manager.distro_for_root(&root_b).as_deref(), Some("Ubuntu"));
    }

    #[tokio::test]
    async fn terminal_reconnect_error_stops_immediately_without_retrying() {
        static FAST_BACKOFF: &[Duration] = &[
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(10),
        ];
        struct UninitializedRootProvider {
            attempts: Arc<AtomicUsize>,
        }
        impl WslProvider for UninitializedRootProvider {
            fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>> {
                Box::pin(async {
                    Ok(vec![WslDistroEntry {
                        name: "Ubuntu".into(),
                        wsl_version: 2,
                        is_default: true,
                    }])
                })
            }
            fn connect(
                &self,
                _distro: String,
                _options: WslConnectOptions,
                _on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
            ) -> BoxFuture<'_, Result<WslConnection>> {
                let attempts = Arc::clone(&self.attempts);
                Box::pin(async move {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Err("WSL State Root is not initialized; re-activate explicitly".into())
                })
            }
        }

        let attempts = Arc::new(AtomicUsize::new(0));
        let (tx, _rx) = mpsc::channel(4);
        let manager = WslManager::with_backoff(tx, CancellationToken::new(), FAST_BACKOFF);
        manager.set_provider(Arc::new(UninitializedRootProvider {
            attempts: Arc::clone(&attempts),
        }));
        manager.refresh().await.unwrap();
        {
            let mut slots = manager.inner.slots.lock().unwrap();
            slots.get_mut("Ubuntu").unwrap().state = WslEnvironmentState::Reconnecting;
        }
        let expected: RootId = "a".repeat(64).parse().unwrap();
        Arc::clone(&manager.inner)
            .reconnect_after_disconnect("Ubuntu".into(), expected)
            .await;

        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(manager.environments()[0].state, WslEnvironmentState::Error);
    }

    async fn spawn_dummy_client(
        dir: &std::path::Path,
        label: &str,
        state_domain: &str,
    ) -> (Client, tokio::task::JoinHandle<()>) {
        use crate::Journal;
        use maka_host_runtime::{
            application::{
                host::{
                    Client as HostClient, VERSION,
                    protocol::{Connected, Opening, Request, Response},
                },
                transport::{Catalogue, wire},
            },
            ipc::LocalListener,
        };
        use maka_plugin_core::{
            composition::InstanceId, deployment::DeploymentRef, operation::receipt_reader_contract,
        };
        use serde_json::json;
        use uuid::Uuid;

        let socket = {
            #[cfg(windows)]
            {
                std::path::PathBuf::from(format!(
                    r"\\.\pipe\maka-wsl-test-{label}-{}",
                    Uuid::new_v4()
                ))
            }
            #[cfg(not(windows))]
            {
                dir.join(format!("{label}.sock"))
            }
        };
        let mut listener = LocalListener::bind(&socket).unwrap();
        let epoch = Uuid::new_v4();
        let session = Uuid::new_v4();
        let deployment = Uuid::new_v4();
        let provider: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let consumer: InstanceId = serde_json::from_value(json!([Uuid::new_v4()])).unwrap();
        let catalogue: Catalogue = serde_json::from_value(json!({
            "endpoints": {
                "receipts": {
                    "provider": provider,
                    "export": "Receipts",
                    "contract": receipt_reader_contract(),
                    "registration_epoch": Uuid::new_v4(),
                }
            }
        }))
        .unwrap();
        let connected = Connected {
            version: VERSION,
            update_supported: false,
            epoch,
            session,
            source: DeploymentRef {
                state_domain: state_domain.to_owned(),
                deployment,
                revision: 1,
            },
            consumers: BTreeMap::from([("receipts".into(), consumer)]),
            catalogue,
            ui: None,
        };
        let server = tokio::spawn(async move {
            let mut anchor = wire::Reader::new(listener.accept().await.unwrap());
            let opening: Opening = anchor.read().await.unwrap();
            assert!(matches!(opening.request, Request::Connect));
            wire::write(&mut anchor.inner, &Response::Connected(connected))
                .await
                .unwrap();
            // Keep the anchor open until aborted.
            std::future::pending::<()>().await;
        });
        let host_client = HostClient::connect(&socket, Some(epoch)).await.unwrap();
        let journal = Journal::open(&dir.join(format!("{label}.sqlite")))
            .await
            .unwrap();
        let client = Client::new(host_client, journal, "receipts".into()).unwrap();
        (client, server)
    }

    #[tokio::test]
    async fn reselecting_live_root_supersedes_inflight_override_dial() {
        use std::sync::atomic::AtomicBool;
        use tokio::sync::Notify;

        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let domain_a = "a".repeat(64);
        let domain_b = "b".repeat(64);
        let root_a: RootId = domain_a.parse().unwrap();
        let root_b: RootId = domain_b.parse().unwrap();

        let (client_a, server_a) = spawn_dummy_client(dir.path(), "a", &domain_a).await;
        let (client_b, server_b) = spawn_dummy_client(dir.path(), "b", &domain_b).await;

        let a_closed = Arc::new(AtomicBool::new(false));
        let b_closed = Arc::new(AtomicBool::new(false));
        let b_dial_started = Arc::new(Notify::new());
        let b_dial_release = Arc::new(Notify::new());

        struct StagedProvider {
            root_a: RootId,
            root_b: RootId,
            client_a: Mutex<Option<Client>>,
            client_b: Mutex<Option<Client>>,
            keep_alive: Mutex<Vec<oneshot::Sender<()>>>,
            a_closed: Arc<AtomicBool>,
            b_closed: Arc<AtomicBool>,
            b_dial_started: Arc<Notify>,
            b_dial_release: Arc<Notify>,
        }
        impl WslProvider for StagedProvider {
            fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>> {
                Box::pin(async {
                    Ok(vec![WslDistroEntry {
                        name: "Ubuntu".into(),
                        wsl_version: 2,
                        is_default: true,
                    }])
                })
            }
            fn connect(
                &self,
                _distro: String,
                options: WslConnectOptions,
                _on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
            ) -> BoxFuture<'_, Result<WslConnection>> {
                Box::pin(async move {
                    if options.override_root.as_deref() == Some("/work/B") {
                        self.b_dial_started.notify_one();
                        self.b_dial_release.notified().await;
                        let client = self.client_b.lock().await.take().unwrap();
                        let (tx, rx) = oneshot::channel();
                        self.keep_alive.lock().await.push(tx);
                        let b_closed = Arc::clone(&self.b_closed);
                        Ok(WslConnection {
                            root_id: self.root_b.clone(),
                            client,
                            admission: "adm-b".into(),
                            endpoints: vec!["receipts".into()],
                            disconnected: rx,
                            close: Box::new(move || {
                                Box::pin(async move {
                                    b_closed.store(true, Ordering::SeqCst);
                                })
                            }),
                        })
                    } else {
                        let client = self.client_a.lock().await.take().unwrap();
                        let (tx, rx) = oneshot::channel();
                        self.keep_alive.lock().await.push(tx);
                        let a_closed = Arc::clone(&self.a_closed);
                        Ok(WslConnection {
                            root_id: self.root_a.clone(),
                            client,
                            admission: "adm-a".into(),
                            endpoints: vec!["receipts".into()],
                            disconnected: rx,
                            close: Box::new(move || {
                                Box::pin(async move {
                                    a_closed.store(true, Ordering::SeqCst);
                                })
                            }),
                        })
                    }
                })
            }
        }

        let (tx, _rx) = mpsc::channel(4);
        let manager = Arc::new(WslManager::new(tx, CancellationToken::new()));
        manager.set_provider(Arc::new(StagedProvider {
            root_a: root_a.clone(),
            root_b: root_b.clone(),
            client_a: Mutex::new(Some(client_a)),
            client_b: Mutex::new(Some(client_b)),
            keep_alive: Mutex::new(Vec::new()),
            a_closed: Arc::clone(&a_closed),
            b_closed: Arc::clone(&b_closed),
            b_dial_started: Arc::clone(&b_dial_started),
            b_dial_release: Arc::clone(&b_dial_release),
        }));
        manager.refresh().await.unwrap();

        let info_a = manager.activate("Ubuntu", None).await.unwrap();
        assert_eq!(info_a.root_id, root_a);

        // Start switching Ubuntu from A to /work/B and pause mid-dial.
        let mgr_for_b = Arc::clone(&manager);
        let b_task =
            tokio::spawn(async move { mgr_for_b.activate("Ubuntu", Some("/work/B".into())).await });
        b_dial_started.notified().await;

        // Re-select Ubuntu (Root A) while B is still dialing: must return A immediately
        // without blocking on B's activation_lock and supersede B's pending commit.
        let retained =
            tokio::time::timeout(Duration::from_secs(2), manager.activate("Ubuntu", None))
                .await
                .expect("re-selecting live Root A must not block on in-flight B dial")
                .unwrap();
        assert_eq!(retained.root_id, root_a);

        // Release B's dial: B must detect supersession, close B, and leave A connected.
        b_dial_release.notify_one();
        let b_err = b_task.await.unwrap().unwrap_err();
        assert!(b_err.contains("superseded"), "unexpected error: {b_err}");
        assert!(
            b_closed.load(Ordering::SeqCst),
            "superseded B must be closed"
        );
        assert!(!a_closed.load(Ordering::SeqCst), "live A must remain open");
        assert_eq!(manager.distro_for_root(&root_a).as_deref(), Some("Ubuntu"));
        assert_eq!(manager.distro_for_root(&root_b), None);
        assert_eq!(
            manager.environments()[0].state,
            WslEnvironmentState::Connected
        );
        assert_eq!(manager.environments()[0].root_id.as_ref(), Some(&root_a));

        manager.close_all().await;
        server_a.abort();
        server_b.abort();
    }

    #[tokio::test]
    async fn concurrent_same_target_activations_share_single_connect() {
        use tokio::sync::Notify;

        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let domain = "c".repeat(64);
        let root_id: RootId = domain.parse().unwrap();
        let (client, server) = spawn_dummy_client(dir.path(), "same", &domain).await;

        let connect_calls = Arc::new(AtomicUsize::new(0));
        let dial_started = Arc::new(Notify::new());
        let dial_release = Arc::new(Notify::new());

        struct SingleConnectProvider {
            root_id: RootId,
            client: Mutex<Option<Client>>,
            keep_alive: Mutex<Vec<oneshot::Sender<()>>>,
            connect_calls: Arc<AtomicUsize>,
            dial_started: Arc<Notify>,
            dial_release: Arc<Notify>,
        }
        impl WslProvider for SingleConnectProvider {
            fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>> {
                Box::pin(async {
                    Ok(vec![WslDistroEntry {
                        name: "Ubuntu".into(),
                        wsl_version: 2,
                        is_default: true,
                    }])
                })
            }
            fn connect(
                &self,
                _distro: String,
                _options: WslConnectOptions,
                _on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
            ) -> BoxFuture<'_, Result<WslConnection>> {
                Box::pin(async move {
                    self.connect_calls.fetch_add(1, Ordering::SeqCst);
                    self.dial_started.notify_one();
                    self.dial_release.notified().await;
                    let client = self
                        .client
                        .lock()
                        .await
                        .take()
                        .expect("provider.connect should only be called once");
                    let (tx, rx) = oneshot::channel();
                    self.keep_alive.lock().await.push(tx);
                    Ok(WslConnection {
                        root_id: self.root_id.clone(),
                        client,
                        admission: "adm-same".into(),
                        endpoints: vec!["receipts".into()],
                        disconnected: rx,
                        close: Box::new(|| Box::pin(async {})),
                    })
                })
            }
        }

        let (tx, _rx) = mpsc::channel(4);
        let manager = Arc::new(WslManager::new(tx, CancellationToken::new()));
        manager.set_provider(Arc::new(SingleConnectProvider {
            root_id: root_id.clone(),
            client: Mutex::new(Some(client)),
            keep_alive: Mutex::new(Vec::new()),
            connect_calls: Arc::clone(&connect_calls),
            dial_started: Arc::clone(&dial_started),
            dial_release: Arc::clone(&dial_release),
        }));
        manager.refresh().await.unwrap();

        let mgr1 = Arc::clone(&manager);
        let first = tokio::spawn(async move { mgr1.activate("Ubuntu", None).await });
        dial_started.notified().await;

        let mgr2 = Arc::clone(&manager);
        let second = tokio::spawn(async move { mgr2.activate("Ubuntu", None).await });
        tokio::task::yield_now().await;

        dial_release.notify_one();
        let (res1, res2) = tokio::join!(first, second);
        let info1 = res1.unwrap().unwrap();
        let info2 = res2.unwrap().unwrap();
        assert_eq!(info1.root_id, root_id);
        assert_eq!(info2.root_id, root_id);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            manager.environments()[0].state,
            WslEnvironmentState::Connected
        );

        manager.close_all().await;
        server.abort();
    }

    #[tokio::test]
    async fn restored_targets_preserve_override_root_and_enforce_root_identity() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let domain_a = "a".repeat(64);
        let domain_b = "b".repeat(64);
        let domain_c = "c".repeat(64);
        let root_a: RootId = domain_a.parse().unwrap();
        let root_b: RootId = domain_b.parse().unwrap();
        let root_c: RootId = domain_c.parse().unwrap();

        struct RecordingProvider {
            responses: Mutex<Vec<(RootId, Client)>>,
            seen_options: StdMutex<Vec<WslConnectOptions>>,
            keep_alive: Mutex<Vec<oneshot::Sender<()>>>,
        }
        impl WslProvider for RecordingProvider {
            fn discover(&self) -> BoxFuture<'_, Result<Vec<WslDistroEntry>>> {
                Box::pin(async {
                    Ok(vec![WslDistroEntry {
                        name: "Ubuntu".into(),
                        wsl_version: 2,
                        is_default: true,
                    }])
                })
            }
            fn connect(
                &self,
                _distro: String,
                options: WslConnectOptions,
                _on_progress: Arc<dyn Fn(WslProgress) + Send + Sync>,
            ) -> BoxFuture<'_, Result<WslConnection>> {
                self.seen_options.lock().unwrap().push(options);
                Box::pin(async move {
                    let (root_id, client) = self.responses.lock().await.remove(0);
                    let (tx, rx) = oneshot::channel();
                    self.keep_alive.lock().await.push(tx);
                    Ok(WslConnection {
                        root_id,
                        client,
                        admission: "adm-test".into(),
                        endpoints: vec!["receipts".into()],
                        disconnected: rx,
                        close: Box::new(|| Box::pin(async {})),
                    })
                })
            }
        }

        // 1. Original Fleet activates Ubuntu with an explicit `--root /work/B` override.
        let (client_b1, srv_b1) = spawn_dummy_client(dir.path(), "b1", &domain_b).await;
        let (tx1, _rx1) = mpsc::channel(4);
        let old_mgr = WslManager::new(tx1, CancellationToken::new());
        old_mgr.set_provider(Arc::new(RecordingProvider {
            responses: Mutex::new(vec![(root_b.clone(), client_b1)]),
            seen_options: StdMutex::new(Vec::new()),
            keep_alive: Mutex::new(Vec::new()),
        }));
        old_mgr.refresh().await.unwrap();
        let info = old_mgr
            .activate("Ubuntu", Some("/work/B".into()))
            .await
            .unwrap();
        assert_eq!(info.root_id, root_b);

        let snapshot = old_mgr.snapshot_targets();
        assert_eq!(
            snapshot,
            vec![WslTargetSnapshot {
                distro: "Ubuntu".into(),
                target_root: Some("/work/B".into()),
                expected_root_id: Some(root_b.clone()),
            }]
        );
        old_mgr.close_all().await;

        // 2. Rebuilt Fleet after local Host restart: matching RootId preserves `/work/B` and
        //    disables implicit bootstrap during reconnect.
        let (client_b2, srv_b2) = spawn_dummy_client(dir.path(), "b2", &domain_b).await;
        let matching_provider = Arc::new(RecordingProvider {
            responses: Mutex::new(vec![(root_b.clone(), client_b2)]),
            seen_options: StdMutex::new(Vec::new()),
            keep_alive: Mutex::new(Vec::new()),
        });
        let (tx2, _rx2) = mpsc::channel(4);
        let restored_ok = WslManager::new(tx2, CancellationToken::new());
        restored_ok.set_provider(matching_provider.clone());
        restored_ok.restore_targets(snapshot.clone());
        restored_ok.refresh().await.unwrap();
        let reconnected = restored_ok.activate("Ubuntu", None).await.unwrap();
        assert_eq!(reconnected.root_id, root_b);
        let seen = matching_provider.seen_options.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].override_root.as_deref(), Some("/work/B"));
        assert!(!seen[0].allow_bootstrap);
        assert_eq!(restored_ok.snapshot_targets(), snapshot);
        restored_ok.close_all().await;

        // 3. Rebuilt Fleet where WSL returns a different RootId: reconnect rejects instead of
        //    silently adopting the wrong Root, then an explicit retry re-binds on `/work/B`.
        let (client_a1, srv_a1) = spawn_dummy_client(dir.path(), "a1", &domain_a).await;
        let (client_a2, srv_a2) = spawn_dummy_client(dir.path(), "a2", &domain_a).await;
        let (client_c1, srv_c1) = spawn_dummy_client(dir.path(), "c1", &domain_c).await;
        let mismatch_provider = Arc::new(RecordingProvider {
            responses: Mutex::new(vec![
                (root_a.clone(), client_a1),
                (root_a.clone(), client_a2),
                (root_c.clone(), client_c1),
            ]),
            seen_options: StdMutex::new(Vec::new()),
            keep_alive: Mutex::new(Vec::new()),
        });
        let (tx3, _rx3) = mpsc::channel(4);
        let restored_mismatch = WslManager::new(tx3, CancellationToken::new());
        restored_mismatch.set_provider(mismatch_provider.clone());
        restored_mismatch.restore_targets(snapshot);
        restored_mismatch.refresh().await.unwrap();

        let err = restored_mismatch
            .activate("Ubuntu", None)
            .await
            .unwrap_err();
        assert!(
            err.contains("Root identity changed during reconnect"),
            "unexpected error: {err}"
        );
        assert_eq!(
            restored_mismatch.environments()[0].state,
            WslEnvironmentState::Error
        );

        // Explicit retry still targets `/work/B` but now permits re-establishing identity.
        let retried = restored_mismatch.activate("Ubuntu", None).await.unwrap();
        assert_eq!(retried.root_id, root_a);

        // Explicit `--root /work/C` override supersedes any prior target.
        let switched = restored_mismatch
            .activate("Ubuntu", Some("/work/C".into()))
            .await
            .unwrap();
        assert_eq!(switched.root_id, root_c);

        let seen = mismatch_provider.seen_options.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].override_root.as_deref(), Some("/work/B"));
        assert!(!seen[0].allow_bootstrap);
        assert_eq!(seen[1].override_root.as_deref(), Some("/work/B"));
        assert!(seen[1].allow_bootstrap);
        assert_eq!(seen[2].override_root.as_deref(), Some("/work/C"));
        assert!(seen[2].allow_bootstrap);

        restored_mismatch.close_all().await;
        srv_b1.abort();
        srv_b2.abort();
        srv_a1.abort();
        srv_a2.abort();
        srv_c1.abort();
    }
}
