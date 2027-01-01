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

//! Built-in on-device open-weight local LLM runtime (Pure-Rust Candle).
//!
//! Manages Metal GPU / CPU device selection, short-open GGUF model loading with
//! per-model single-flight deduplication, idle-TTL memory eviction, and
//! epoch-guarded synchronous unload coordination before asset deletion or
//! reinstallation.

pub mod adapter;
pub mod qwen3_gguf;
pub mod tokenizer;

#[cfg(test)]
mod tests;

use candle_core::Device;
use qwen3_gguf::LoadedQwen3Model;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Notify;

pub const DEFAULT_LOCAL_MODEL_IDLE_TTL: Duration = Duration::from_secs(300);

/// Hardware acceleration backend used by built-in Candle local LLM models.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAccelerationMode {
    MetalGpu,
    Cpu,
}

impl LocalAccelerationMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MetalGpu => "metal_gpu",
            Self::Cpu => "cpu",
        }
    }
}

/// Detect the preferred Candle hardware acceleration mode on this machine.
///
/// Prefers Metal GPU on Apple Silicon macOS and transparently falls back to CPU
/// if Metal initialization fails or on other operating systems/architectures.
pub fn detect_acceleration_mode() -> LocalAccelerationMode {
    static DETECTED: OnceLock<LocalAccelerationMode> = OnceLock::new();
    *DETECTED.get_or_init(|| select_device().1)
}

/// Select the preferred Candle device (Metal GPU on Apple Silicon macOS, else CPU).
pub fn select_device() -> (Device, LocalAccelerationMode) {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        if std::env::var_os("MAKA_BUILTIN_LOCAL_FORCE_CPU").is_none()
            && let Ok(metal) = Device::new_metal(0)
        {
            return (metal, LocalAccelerationMode::MetalGpu);
        }
    }
    (Device::Cpu, LocalAccelerationMode::Cpu)
}

/// Resolve the default unified local models root directory from the single source of truth.
pub fn default_local_models_root_dir() -> Option<PathBuf> {
    maka_providers::builtin_local::default_local_models_root_dir()
}

/// Relative GGUF path inside the unified local asset root for a curated built-in LLM ID.
pub fn relative_gguf_path_for_model(model_id: &str) -> Option<&'static str> {
    maka_providers::builtin_local::relative_gguf_path_for_model(model_id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    fn from_path(path: &Path) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|err| {
            format!(
                "Built-in local model file '{}' is not installed or readable: {err}",
                path.display()
            )
        })?;
        if !meta.is_file() {
            return Err(format!(
                "Built-in local model path '{}' is not a regular file",
                path.display()
            ));
        }
        Ok(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

struct CachedModel {
    path: PathBuf,
    stamp: FileStamp,
    model: Arc<LoadedQwen3Model>,
    last_used: Instant,
}

struct InFlightLoad {
    path: PathBuf,
    stamp: FileStamp,
    epoch: u64,
    done: Notify,
    outcome: Mutex<Option<Result<Arc<LoadedQwen3Model>, String>>>,
}

impl InFlightLoad {
    fn new(path: PathBuf, stamp: FileStamp, epoch: u64) -> Self {
        Self {
            path,
            stamp,
            epoch,
            done: Notify::new(),
            outcome: Mutex::new(None),
        }
    }

    fn finish(&self, result: Result<Arc<LoadedQwen3Model>, String>) {
        let mut slot = self.outcome.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(result);
        }
        drop(slot);
        self.done.notify_waiters();
    }

    async fn wait(&self) -> Result<Arc<LoadedQwen3Model>, String> {
        loop {
            let notified = self.done.notified();
            {
                let slot = self.outcome.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(res) = slot.as_ref() {
                    return res.clone();
                }
            }
            notified.await;
        }
    }
}

/// Remove any other cached models that have no active inference leases and return
/// them so the caller can drop GB-scale Metal/CPU buffers strictly outside the
/// state mutex (and off async Tokio executor threads).
fn evict_other_inactive_models(state: &mut RuntimeState, keep_model_id: &str) -> Vec<CachedModel> {
    let RuntimeState {
        cached,
        active_inferences,
        ..
    } = state;
    let evict_keys: Vec<String> = cached
        .keys()
        .filter(|cached_id| {
            cached_id.as_str() != keep_model_id
                && active_inferences
                    .get(cached_id.as_str())
                    .copied()
                    .unwrap_or(0)
                    == 0
        })
        .cloned()
        .collect();
    let mut evicted = Vec::with_capacity(evict_keys.len());
    for key in evict_keys {
        if let Some(entry) = cached.remove(&key) {
            evicted.push(entry);
        }
    }
    evicted
}

/// Drop evicted model weights outside any mutex and off async Tokio worker threads
/// so freeing GB-scale Metal/CPU buffers never stalls the async runtime.
fn drop_evicted_models_off_executor(evicted: Vec<CachedModel>) {
    if evicted.is_empty() {
        return;
    }
    let release = move || {
        for entry in &evicted {
            entry.model.clear_prefix_cache();
        }
        drop(evicted);
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(release);
    } else {
        release();
    }
}

#[derive(Default)]
struct RuntimeState {
    cached: HashMap<String, CachedModel>,
    active_inferences: HashMap<String, usize>,
    in_flight_loads: HashMap<String, Arc<InFlightLoad>>,
    /// Reference-counted per-model unload barrier so concurrent unloads never
    /// prematurely clear the barrier while another unloader is still waiting.
    unloading: HashMap<String, usize>,
    /// Monotonic per-model epoch incremented on every unload to reject stale
    /// in-flight loads from repopulating `cached`.
    load_epochs: HashMap<String, u64>,
    reaper_started: bool,
}

/// Owned RAII guard holding a reference-counted per-model `unloading` barrier
/// across the full disk delete/replace commit window.
///
/// While held, the target model has already been evicted, all active inferences
/// and in-flight loads have drained, and concurrent `acquire(model_id)` calls
/// fail closed so weights cannot be opened mid-mutation.
pub struct ModelMutationGuard {
    runtime: Arc<LocalModelRuntime>,
    model_id: String,
}

impl Drop for ModelMutationGuard {
    fn drop(&mut self) {
        let mut state = self.runtime.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = state.unloading.get_mut(&self.model_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.unloading.remove(&self.model_id);
            }
        }
        drop(state);
        self.runtime.unload_notify.notify_waiters();
    }
}

/// RAII guard ensuring an in-flight single-flight load entry is cleaned up and
/// waiters + unloaders are always notified even if the leader future is dropped.
struct InFlightLeaderGuard {
    runtime: Arc<LocalModelRuntime>,
    model_id: String,
    flight: Arc<InFlightLoad>,
    settled: bool,
}

impl InFlightLeaderGuard {
    fn mark_settled(&mut self) {
        self.settled = true;
    }
}

impl Drop for InFlightLeaderGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.flight.finish(Err(format!(
                "Built-in local model '{}' load was cancelled",
                self.model_id
            )));
            let mut state = self.runtime.state.lock().unwrap_or_else(|e| e.into_inner());
            if state
                .in_flight_loads
                .get(&self.model_id)
                .is_some_and(|existing| Arc::ptr_eq(existing, &self.flight))
            {
                state.in_flight_loads.remove(&self.model_id);
            }
            drop(state);
            self.runtime.unload_notify.notify_waiters();
        }
    }
}

/// Guard holding a checked-out built-in local model for the duration of one inference.
/// Dropping the guard decrements the active counter and notifies any pending unloaders.
pub struct ActiveModelLease {
    runtime: Arc<LocalModelRuntime>,
    model_id: String,
    model: Arc<LoadedQwen3Model>,
}

impl ActiveModelLease {
    pub fn model(&self) -> &Arc<LoadedQwen3Model> {
        &self.model
    }
}

impl Drop for ActiveModelLease {
    fn drop(&mut self) {
        let mut state = self.runtime.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = state.active_inferences.get_mut(&self.model_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.active_inferences.remove(&self.model_id);
            }
        }
        if let Some(entry) = state.cached.get_mut(&self.model_id) {
            entry.last_used = Instant::now();
        }
        drop(state);
        self.runtime.unload_notify.notify_waiters();
    }
}

/// Process-wide or test-scoped runtime managing loaded Candle GGUF LLM weights,
/// per-model single-flight loading, idle-TTL unloading, and synchronous drain
/// before asset removal/reinstall.
pub struct LocalModelRuntime {
    root_dir: Option<PathBuf>,
    idle_ttl: Duration,
    force_cpu: bool,
    #[cfg(test)]
    load_delay: Duration,
    load_invocations: AtomicUsize,
    state: Mutex<RuntimeState>,
    unload_notify: Notify,
}

impl LocalModelRuntime {
    pub fn new_default() -> Arc<Self> {
        Arc::new(Self {
            root_dir: None,
            idle_ttl: DEFAULT_LOCAL_MODEL_IDLE_TTL,
            force_cpu: false,
            #[cfg(test)]
            load_delay: Duration::ZERO,
            load_invocations: AtomicUsize::new(0),
            state: Mutex::new(RuntimeState::default()),
            unload_notify: Notify::new(),
        })
    }

    /// Create an isolated runtime backed by a specific root directory and idle TTL.
    pub fn with_root_and_ttl(
        root_dir: impl Into<PathBuf>,
        idle_ttl: Duration,
        force_cpu: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            root_dir: Some(root_dir.into()),
            idle_ttl,
            force_cpu,
            #[cfg(test)]
            load_delay: Duration::ZERO,
            load_invocations: AtomicUsize::new(0),
            state: Mutex::new(RuntimeState::default()),
            unload_notify: Notify::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_root_ttl_and_delay(
        root_dir: impl Into<PathBuf>,
        idle_ttl: Duration,
        force_cpu: bool,
        load_delay: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            root_dir: Some(root_dir.into()),
            idle_ttl,
            force_cpu,
            load_delay,
            load_invocations: AtomicUsize::new(0),
            state: Mutex::new(RuntimeState::default()),
            unload_notify: Notify::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn load_count(&self) -> usize {
        self.load_invocations.load(Ordering::SeqCst)
    }

    pub fn resolve_model_path(&self, model_id: &str) -> Result<PathBuf, String> {
        let rel = relative_gguf_path_for_model(model_id)
            .ok_or_else(|| format!("Unknown built-in local model: {model_id}"))?;
        let root = self
            .root_dir
            .clone()
            .or_else(default_local_models_root_dir)
            .ok_or_else(|| "Unable to resolve Maka local models directory".to_owned())?;
        Ok(root.join(rel))
    }

    /// Acquire a loaded model (hot-hitting the cache or joining an in-flight
    /// single-flight load when unchanged on disk) and register an active
    /// inference lease so uninstall/reinstall waits cleanly.
    pub async fn acquire(self: &Arc<Self>, model_id: &str) -> Result<ActiveModelLease, String> {
        let path = self.resolve_model_path(model_id)?;
        let stat_path = path.clone();
        let stamp = tokio::task::spawn_blocking(move || FileStamp::from_path(&stat_path))
            .await
            .map_err(|err| format!("Built-in local model stat task failed: {err}"))??;

        enum AcquireAction {
            Hit {
                lease: ActiveModelLease,
                evicted: Vec<CachedModel>,
            },
            Wait(Arc<InFlightLoad>),
            Load {
                flight: Arc<InFlightLoad>,
                epoch: u64,
                pre_evicted: Vec<CachedModel>,
            },
        }

        loop {
            let action = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.unloading.get(model_id).copied().unwrap_or(0) > 0 {
                    return Err(format!(
                        "Built-in local model '{model_id}' is currently being unloaded"
                    ));
                }
                if let Some(entry) = state.cached.get_mut(model_id)
                    && entry.path == path
                    && entry.stamp == stamp
                {
                    entry.last_used = Instant::now();
                    let model = Arc::clone(&entry.model);
                    *state
                        .active_inferences
                        .entry(model_id.to_owned())
                        .or_insert(0) += 1;
                    let evicted = evict_other_inactive_models(&mut state, model_id);
                    AcquireAction::Hit {
                        lease: ActiveModelLease {
                            runtime: Arc::clone(self),
                            model_id: model_id.to_owned(),
                            model,
                        },
                        evicted,
                    }
                } else if let Some(existing) = state.in_flight_loads.get(model_id).cloned() {
                    AcquireAction::Wait(existing)
                } else {
                    let epoch = state.load_epochs.get(model_id).copied().unwrap_or(0);
                    let flight = Arc::new(InFlightLoad::new(path.clone(), stamp.clone(), epoch));
                    state
                        .in_flight_loads
                        .insert(model_id.to_owned(), Arc::clone(&flight));
                    // Extract inactive cached models BEFORE loading the new tier so their
                    // Metal/CPU weight buffers are freed prior to load_from_gguf allocation.
                    let pre_evicted = evict_other_inactive_models(&mut state, model_id);
                    AcquireAction::Load {
                        flight,
                        epoch,
                        pre_evicted,
                    }
                }
            };

            match action {
                AcquireAction::Hit { lease, evicted } => {
                    drop_evicted_models_off_executor(evicted);
                    return Ok(lease);
                }
                AcquireAction::Wait(flight) => {
                    let loaded = flight.wait().await?;
                    // After the leader finishes, re-verify epoch/unloading and acquire a lease.
                    let outcome = {
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if state.unloading.get(model_id).copied().unwrap_or(0) > 0
                            || state.load_epochs.get(model_id).copied().unwrap_or(0) != flight.epoch
                        {
                            Err(format!(
                                "Built-in local model '{model_id}' was unloaded during load"
                            ))
                        } else if flight.path == path && flight.stamp == stamp {
                            if let Some(entry) = state.cached.get_mut(model_id) {
                                entry.last_used = Instant::now();
                            }
                            *state
                                .active_inferences
                                .entry(model_id.to_owned())
                                .or_insert(0) += 1;
                            let evicted = evict_other_inactive_models(&mut state, model_id);
                            Ok(Some((
                                ActiveModelLease {
                                    runtime: Arc::clone(self),
                                    model_id: model_id.to_owned(),
                                    model: loaded,
                                },
                                evicted,
                            )))
                        } else {
                            Ok(None)
                        }
                    };
                    if let Some((lease, evicted)) = outcome? {
                        drop_evicted_models_off_executor(evicted);
                        return Ok(lease);
                    }
                    // Different stamp finished; loop to re-check cache or start fresh load.
                    continue;
                }
                AcquireAction::Load {
                    flight,
                    epoch,
                    pre_evicted,
                } => {
                    let mut leader_guard = InFlightLeaderGuard {
                        runtime: Arc::clone(self),
                        model_id: model_id.to_owned(),
                        flight: Arc::clone(&flight),
                        settled: false,
                    };

                    let load_path = path.clone();
                    let force_cpu = self.force_cpu;
                    #[cfg(test)]
                    let load_delay = self.load_delay;
                    self.load_invocations.fetch_add(1, Ordering::SeqCst);

                    let load_result = tokio::task::spawn_blocking(move || {
                        // Release evicted VRAM/RAM buffers (including warm prefix KV caches) on the
                        // blocking thread BEFORE allocating the new GGUF weights so peak memory
                        // never holds both tiers.
                        for entry in &pre_evicted {
                            entry.model.clear_prefix_cache();
                        }
                        drop(pre_evicted);
                        #[cfg(test)]
                        if !load_delay.is_zero() {
                            std::thread::sleep(load_delay);
                        }
                        let (device, accel) = if force_cpu {
                            (Device::Cpu, LocalAccelerationMode::Cpu)
                        } else {
                            select_device()
                        };
                        LoadedQwen3Model::load_from_gguf(&load_path, device, accel).map(Arc::new)
                    })
                    .await
                    .map_err(|err| format!("Built-in local model loader task failed: {err}"))
                    .and_then(|res| res);

                    let should_spawn_reaper;
                    let mut post_evicted = Vec::new();
                    let final_result = {
                        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if state
                            .in_flight_loads
                            .get(model_id)
                            .is_some_and(|existing| Arc::ptr_eq(existing, &flight))
                        {
                            state.in_flight_loads.remove(model_id);
                        }
                        let current_epoch = state.load_epochs.get(model_id).copied().unwrap_or(0);
                        let is_unloading = state.unloading.get(model_id).copied().unwrap_or(0) > 0;

                        if is_unloading || current_epoch != epoch {
                            should_spawn_reaper = false;
                            Err(format!(
                                "Built-in local model '{model_id}' was unloaded during load"
                            ))
                        } else {
                            match load_result {
                                Ok(loaded) => {
                                    // Sweep any other model whose active lease ended mid-load.
                                    post_evicted =
                                        evict_other_inactive_models(&mut state, model_id);
                                    if let Some(replaced) = state.cached.insert(
                                        model_id.to_owned(),
                                        CachedModel {
                                            path,
                                            stamp,
                                            model: Arc::clone(&loaded),
                                            last_used: Instant::now(),
                                        },
                                    ) {
                                        post_evicted.push(replaced);
                                    }
                                    *state
                                        .active_inferences
                                        .entry(model_id.to_owned())
                                        .or_insert(0) += 1;
                                    should_spawn_reaper = !state.reaper_started;
                                    if should_spawn_reaper {
                                        state.reaper_started = true;
                                    }
                                    Ok(loaded)
                                }
                                Err(err) => {
                                    should_spawn_reaper = false;
                                    Err(err)
                                }
                            }
                        }
                    };
                    drop_evicted_models_off_executor(post_evicted);

                    leader_guard.mark_settled();
                    flight.finish(final_result.clone());
                    self.unload_notify.notify_waiters();

                    if should_spawn_reaper {
                        self.spawn_idle_reaper();
                    }

                    let loaded = final_result?;
                    return Ok(ActiveModelLease {
                        runtime: Arc::clone(self),
                        model_id: model_id.to_owned(),
                        model: loaded,
                    });
                }
            }
        }
    }

    /// Evict cached models whose idle duration has exceeded `idle_ttl` and that have
    /// no active inferences. Returns the number of evicted models.
    pub fn evict_idle(&self) -> usize {
        let evicted = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let RuntimeState {
                cached,
                active_inferences,
                ..
            } = &mut *state;
            let idle_ttl = self.idle_ttl;
            let expired_keys: Vec<String> = cached
                .iter()
                .filter_map(|(model_id, entry)| {
                    let in_use = active_inferences.get(model_id).copied().unwrap_or(0) > 0;
                    if !in_use && entry.last_used.elapsed() >= idle_ttl {
                        Some(model_id.clone())
                    } else {
                        None
                    }
                })
                .collect();
            let mut out = Vec::with_capacity(expired_keys.len());
            for key in expired_keys {
                if let Some(entry) = cached.remove(&key) {
                    out.push(entry);
                }
            }
            out
        };
        let count = evicted.len();
        drop_evicted_models_off_executor(evicted);
        count
    }

    /// Return the number of currently cached models in memory.
    pub fn cached_model_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cached
            .len()
    }

    /// Synchronously evict `model_id` from the cache, advance its epoch so any
    /// in-flight cold load cannot repopulate the cache, wait until every active
    /// inference lease and in-flight load for `model_id` has finished, and return
    /// an RAII `ModelMutationGuard` that keeps the unload barrier held until the
    /// caller finishes deleting or replacing the weight file on disk.
    pub async fn lock_model_for_mutation(self: &Arc<Self>, model_id: &str) -> ModelMutationGuard {
        let removed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            *state.unloading.entry(model_id.to_owned()).or_insert(0) += 1;
            let epoch = state.load_epochs.entry(model_id.to_owned()).or_insert(0);
            *epoch = epoch.saturating_add(1);
            state.cached.remove(model_id)
        };
        if let Some(entry) = removed {
            drop_evicted_models_off_executor(vec![entry]);
        }
        let guard = ModelMutationGuard {
            runtime: Arc::clone(self),
            model_id: model_id.to_owned(),
        };

        loop {
            let notified = self.unload_notify.notified();
            let busy = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let active = state.active_inferences.get(model_id).copied().unwrap_or(0);
                let loading = state.in_flight_loads.contains_key(model_id);
                active > 0 || loading
            };
            if !busy {
                break;
            }
            notified.await;
        }
        guard
    }

    /// Synchronously evict `model_id` and wait until all active inferences and
    /// in-flight loads finish.
    pub async fn unload_model_and_wait(self: &Arc<Self>, model_id: &str) {
        let _guard = self.lock_model_for_mutation(model_id).await;
    }

    fn spawn_idle_reaper(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let weak = Arc::downgrade(self);
        let tick = (self.idle_ttl / 2).clamp(Duration::from_millis(20), Duration::from_secs(30));
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(runtime) = weak.upgrade() else {
                    break;
                };
                let evicted = runtime.evict_idle();
                if evicted > 0 {
                    tracing::debug!(
                        evicted,
                        "Evicted idle built-in local Candle models from memory"
                    );
                }
            }
        });
    }
}

/// Process-wide built-in local model runtime shared by `ModelExecutor` and Settings.
pub fn global_runtime() -> &'static Arc<LocalModelRuntime> {
    static GLOBAL: OnceLock<Arc<LocalModelRuntime>> = OnceLock::new();
    GLOBAL.get_or_init(LocalModelRuntime::new_default)
}

/// Evict a cached built-in local model, drain active inferences/loads, and hold
/// the per-model mutation barrier across disk delete/replace commits.
pub async fn lock_model_for_mutation(model_id: &str) -> ModelMutationGuard {
    global_runtime().lock_model_for_mutation(model_id).await
}
