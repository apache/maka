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
//! Manages Metal GPU / CPU device selection, short-open GGUF model loading,
//! idle-TTL memory eviction, and synchronous unload coordination before asset
//! deletion or reinstallation.

pub mod adapter;
pub mod qwen3_gguf;
pub mod tokenizer;

#[cfg(test)]
mod tests;

use candle_core::Device;
use qwen3_gguf::LoadedQwen3Model;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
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

/// Resolve the default unified local models root directory.
///
/// Shares `MAKA_VOICE_ASSETS_DIR` / Maka's application data `voice-assets`
/// root so ASR, VAD, ORT, and built-in LLM weights live under one managed tree.
pub fn default_local_models_root_dir() -> Option<PathBuf> {
    if let Some(override_dir) = std::env::var_os("MAKA_VOICE_ASSETS_DIR")
        && !override_dir.is_empty()
    {
        return Some(PathBuf::from(override_dir));
    }

    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Maka")
                .join("voice-assets")
        })
    }

    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(|dir| PathBuf::from(dir).join("Maka").join("voice-assets"))
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("maka").join("voice-assets"));
        }
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("maka")
                .join("voice-assets")
        })
    }
}

/// Relative GGUF path inside the unified local asset root for a curated built-in LLM ID.
pub fn relative_gguf_path_for_model(model_id: &str) -> Option<&'static str> {
    match model_id {
        maka_providers::builtin_local::QWEN3_0_6B_MODEL_ID => {
            Some("llm/qwen3-0.6b-q4km/Qwen3-0.6B-Q4_K_M.gguf")
        }
        maka_providers::builtin_local::QWEN3_1_7B_MODEL_ID => {
            Some("llm/qwen3-1.7b-q4km/Qwen3-1.7B-Q4_K_M.gguf")
        }
        _ => None,
    }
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

#[derive(Default)]
struct RuntimeState {
    cached: HashMap<String, CachedModel>,
    active_inferences: HashMap<String, usize>,
    unloading: HashSet<String>,
    reaper_started: bool,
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
/// idle-TTL unloading, and synchronous drain before asset removal/reinstall.
pub struct LocalModelRuntime {
    root_dir: Option<PathBuf>,
    idle_ttl: Duration,
    force_cpu: bool,
    state: Mutex<RuntimeState>,
    unload_notify: Notify,
}

impl LocalModelRuntime {
    pub fn new_default() -> Arc<Self> {
        Arc::new(Self {
            root_dir: None,
            idle_ttl: DEFAULT_LOCAL_MODEL_IDLE_TTL,
            force_cpu: false,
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
            state: Mutex::new(RuntimeState::default()),
            unload_notify: Notify::new(),
        })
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

    /// Acquire a loaded model (hot-hitting the cache when unchanged on disk) and
    /// register an active inference lease so uninstall/reinstall waits cleanly.
    pub async fn acquire(self: &Arc<Self>, model_id: &str) -> Result<ActiveModelLease, String> {
        let path = self.resolve_model_path(model_id)?;
        let stamp = FileStamp::from_path(&path)?;

        // Fast path: check cache and reject acquisition while an unload is in progress.
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.unloading.contains(model_id) {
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
                return Ok(ActiveModelLease {
                    runtime: Arc::clone(self),
                    model_id: model_id.to_owned(),
                    model,
                });
            }
        }

        // Slow path: load GGUF weights off the async executor.
        let load_path = path.clone();
        let force_cpu = self.force_cpu;
        let loaded = tokio::task::spawn_blocking(move || {
            let (device, accel) = if force_cpu {
                (Device::Cpu, LocalAccelerationMode::Cpu)
            } else {
                select_device()
            };
            LoadedQwen3Model::load_from_gguf(&load_path, device, accel).map(Arc::new)
        })
        .await
        .map_err(|err| format!("Built-in local model loader task failed: {err}"))??;

        let should_spawn_reaper;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.unloading.contains(model_id) {
                return Err(format!(
                    "Built-in local model '{model_id}' is currently being unloaded"
                ));
            }
            state.cached.insert(
                model_id.to_owned(),
                CachedModel {
                    path,
                    stamp,
                    model: Arc::clone(&loaded),
                    last_used: Instant::now(),
                },
            );
            *state
                .active_inferences
                .entry(model_id.to_owned())
                .or_insert(0) += 1;
            should_spawn_reaper = !state.reaper_started;
            if should_spawn_reaper {
                state.reaper_started = true;
            }
        }

        if should_spawn_reaper {
            self.spawn_idle_reaper();
        }

        Ok(ActiveModelLease {
            runtime: Arc::clone(self),
            model_id: model_id.to_owned(),
            model: loaded,
        })
    }

    /// Evict cached models whose idle duration has exceeded `idle_ttl` and that have
    /// no active inferences. Returns the number of evicted models.
    pub fn evict_idle(&self) -> usize {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let idle_ttl = self.idle_ttl;
        let before = state.cached.len();
        let active = state.active_inferences.clone();
        state.cached.retain(|model_id, entry| {
            let in_use = active.get(model_id).copied().unwrap_or(0) > 0;
            in_use || entry.last_used.elapsed() < idle_ttl
        });
        before.saturating_sub(state.cached.len())
    }

    /// Return the number of currently cached models in memory.
    pub fn cached_model_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cached
            .len()
    }

    /// Synchronously evict `model_id` from the cache and wait until every active
    /// inference lease for `model_id` has dropped.
    pub async fn unload_model_and_wait(&self, model_id: &str) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.unloading.insert(model_id.to_owned());
            state.cached.remove(model_id);
        }

        loop {
            let notified = self.unload_notify.notified();
            let active = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.active_inferences.get(model_id).copied().unwrap_or(0)
            };
            if active == 0 {
                break;
            }
            notified.await;
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.unloading.remove(model_id);
    }

    /// Evict every cached built-in local model and wait for all active inferences to finish.
    pub async fn unload_all_and_wait(&self) {
        let ids: Vec<String> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut all: HashSet<String> = state.cached.keys().cloned().collect();
            all.extend(state.active_inferences.keys().cloned());
            state.cached.clear();
            for id in &all {
                state.unloading.insert(id.clone());
            }
            all.into_iter().collect()
        };

        for id in &ids {
            loop {
                let notified = self.unload_notify.notified();
                let active = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.active_inferences.get(id).copied().unwrap_or(0)
                };
                if active == 0 {
                    break;
                }
                notified.await;
            }
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for id in &ids {
            state.unloading.remove(id);
        }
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

/// Synchronously unload a cached built-in local model before deleting or reinstalling it.
pub async fn unload_model_and_wait(model_id: &str) {
    global_runtime().unload_model_and_wait(model_id).await;
}

/// Synchronously unload all cached built-in local models.
pub async fn unload_all_and_wait() {
    global_runtime().unload_all_and_wait().await;
}

/// Evict any idle built-in local models from the global runtime cache.
pub fn evict_idle_models() -> usize {
    global_runtime().evict_idle()
}
